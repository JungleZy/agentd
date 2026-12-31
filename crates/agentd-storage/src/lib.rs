use agentd_domain::{
    transition_delivery_status, transition_task_status, AgentKind, Artifact, ArtifactId,
    ArtifactUpload, ArtifactUploadId, Bot, BotId, BotMemoryNote, BotMemorySearchHit,
    BotMemorySearchSource, BotRun, DeliveryStatus, DomainEvent, EventId, Host, HostId, Message,
    MessageId, MessageRole, OutboxEffect, OutboxStatus, Project, ProjectId, RunId, RunStatus, Task,
    TaskDependency, TaskId, TaskStatus,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::Serialize;
use serde_json::Value;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use thiserror::Error;
use tokio::sync::watch;
use uuid::Uuid;

mod artifacts;
mod auth;
mod bot_memory;
mod bot_memory_proposals;
mod bots;
mod database;
mod decisions;
mod deliveries;
mod events;
mod events_store;
mod helpers;
mod messages;
mod operations;
mod outbox;
mod projects;
mod runs;
mod tasks;
mod worktrees;
pub use bot_memory_proposals::{MemoryProposal, MemoryProposalInput, MemoryProposalState};
pub use decisions::{HumanDecision, HumanDecisionStatus};
pub use deliveries::{MessageDelivery, MessageDeliveryStatus};

#[derive(Debug, Clone, Default)]
pub struct RunJournalQuery {
    pub project_id: Option<ProjectId>,
    pub task_id: Option<TaskId>,
    pub run_id: Option<RunId>,
    pub bot_id: Option<BotId>,
    pub host_id: Option<HostId>,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunJournalEntry {
    pub run_id: RunId,
    pub topic: String,
    pub timestamp: DateTime<Utc>,
    pub status: String,
    pub result: Option<String>,
    pub source_sequence: Option<u64>,
    pub failure: Option<String>,
    pub needs_reconcile: bool,
}

pub use auth::{AuthClient, PairingGrant};
pub use events::{EventPage, Snapshot, SnapshotBot, EVENT_PAGE_SIZE, EVENT_REPLAY_WINDOW};
pub(crate) use helpers::*;
pub use operations::{
    IntoOperationErrorCode, IntoOperationExternalRef, OperationId, OperationRecord,
    OperationStatus, MAX_OPERATION_INTENT_BYTES,
};
pub(crate) use outbox::enqueue_outbox_effect_tx;

pub type SharedDatabase = Arc<Database>;

#[derive(Debug, Clone)]
pub struct MessagePage {
    pub messages: Vec<Message>,
    pub next_cursor: Option<MessageId>,
}

#[derive(Debug, Clone)]
pub struct ArtifactInput {
    pub project_id: ProjectId,
    pub task_id: Option<TaskId>,
    pub kind: String,
    pub path: String,
    pub sha256: Option<String>,
    pub mime_type: Option<String>,
    pub size_bytes: i64,
}

#[derive(Debug, Clone)]
pub struct ArtifactUploadInput {
    pub id: ArtifactUploadId,
    pub project_id: ProjectId,
    pub task_id: Option<TaskId>,
    pub kind: String,
    pub mime_type: Option<String>,
    pub expected_size_bytes: i64,
    pub expected_sha256: Option<String>,
    pub path: String,
}

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("invalid identifier: {0}")]
    InvalidIdentifier(String),
    #[error("record not found: {kind} {id}")]
    NotFound { kind: &'static str, id: String },
    #[error("record already exists: {kind} {id}")]
    AlreadyExists { kind: &'static str, id: String },
    #[error("version conflict for {kind} {id}, expected {expected}, actual {actual}")]
    VersionConflict {
        kind: &'static str,
        id: String,
        expected: i64,
        actual: i64,
    },
    #[error("invalid task transition from {from:?} to {to:?}")]
    InvalidTaskTransition { from: TaskStatus, to: TaskStatus },
    #[error("invalid delivery transition from {from:?} to {to:?}")]
    InvalidDeliveryTransition {
        from: DeliveryStatus,
        to: DeliveryStatus,
    },
    #[error("invalid run transition from {from:?} to {to:?}")]
    InvalidRunTransition {
        from: agentd_domain::RunStatus,
        to: agentd_domain::RunStatus,
    },
    #[error("task dependencies are not complete")]
    DependenciesNotComplete,
    #[error("task is not ready for dispatch, current status {status:?}")]
    TaskNotReady { status: TaskStatus },
    #[error("task already has an active run")]
    TaskHasActiveRun { task_id: TaskId },
    #[error("task dependency would create a cycle")]
    DependencyCycle,
    #[error("invalid bot memory {kind}: {reason}")]
    InvalidBotMemory {
        kind: &'static str,
        reason: &'static str,
    },
    #[error("bot memory {kind} exceeds the {max_bytes} byte limit (got {size_bytes})")]
    BotMemoryTooLarge {
        kind: &'static str,
        size_bytes: i64,
        max_bytes: i64,
    },
    #[error("operation intent is invalid")]
    InvalidOperationIntent,
    #[error("operation request ID conflicts with an existing operation")]
    OperationRequestConflict { request_id: uuid::Uuid },
    #[error("memory proposal request ID conflicts with existing scope")]
    MemoryProposalRequestConflict { request_id: String },
    #[error("operation intent exceeds the {max_bytes} byte limit")]
    OperationIntentTooLarge { max_bytes: usize },
    #[error("operation transition is not allowed")]
    InvalidOperationTransition,
}

pub struct Database {
    connection: Mutex<Connection>,
    event_updates: watch::Sender<i64>,
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod operations_tests;
