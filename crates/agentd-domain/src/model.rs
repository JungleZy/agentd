use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

pub type ProjectId = Uuid;
pub type BotId = Uuid;
pub type TaskId = Uuid;
pub type RunId = Uuid;
pub type EventId = Uuid;
pub type HostId = Uuid;
pub type WorktreeId = Uuid;
pub type ArtifactId = Uuid;
pub type ArtifactUploadId = Uuid;
pub type MessageId = Uuid;
pub type OutboxEffectId = Uuid;

/// Lifecycle state for a durable effect that is executed after its enclosing
/// state transaction commits.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OutboxStatus {
    #[default]
    Pending,
    Processing,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OutboxEffect {
    pub id: OutboxEffectId,
    pub kind: String,
    pub entity_kind: String,
    pub entity_id: String,
    pub payload_json: String,
    pub status: OutboxStatus,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The policy used when deciding whether a proposed delivery may be approved.
///
/// This type lives in the domain crate so persisted projects, tasks, protocol
/// adapters, and orchestration all share the same wire-compatible values.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MergePolicy {
    /// A human with the delivery approval scope must approve the delivery.
    #[default]
    Manual,
    /// Approval can happen after the required tests have passed.
    AutoAfterTests,
    /// Approval can happen after review has been approved.
    AutoAfterReview,
    /// The coordinator must explicitly recommend approval.
    CoordinatorDecides,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    Codex,
    Claude,
    OpenCode,
    Agy,
    #[default]
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub root_path: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub version: i64,
    #[serde(default)]
    pub merge_policy: MergePolicy,
    #[serde(default)]
    pub worktree_root: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Host {
    pub id: HostId,
    pub name: String,
    pub platform: String,
    pub hostname: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub version: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Bot {
    pub id: BotId,
    pub project_id: ProjectId,
    pub name: String,
    pub role: String,
    pub agent_kind: AgentKind,
    pub system_prompt: String,
    #[serde(default)]
    pub soul_markdown: String,
    #[serde(default)]
    pub memory_markdown: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub version: i64,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    #[default]
    Backlog,
    Ready,
    Dispatching,
    Running,
    WaitingUser,
    Review,
    CancelRequested,
    Cancelled,
    Failed,
    Completed,
    Archived,
}

impl TaskStatus {
    pub fn can_transition_to(self, next: Self) -> bool {
        use TaskStatus::*;
        matches!(
            (self, next),
            (Backlog, Ready)
                | (Ready, Dispatching)
                | (Dispatching, Running)
                | (Dispatching, Failed)
                | (Running, WaitingUser)
                | (Running, Review)
                | (Running, CancelRequested)
                | (Running, Failed)
                | (WaitingUser, Running)
                | (WaitingUser, Cancelled)
                | (CancelRequested, Cancelled)
                | (CancelRequested, Failed)
                | (Review, Running)
                | (Review, Failed)
                | (Review, Completed)
                | (Failed, Ready)
                | (Failed, Archived)
                | (Completed, Archived)
                | (Cancelled, Archived)
        )
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    #[default]
    None,
    Proposed,
    Approved,
    Merging,
    Merged,
    Rejected,
    MergeFailed,
}

impl DeliveryStatus {
    pub fn can_transition_to(self, next: Self) -> bool {
        use DeliveryStatus::*;
        matches!(
            (self, next),
            (None, Proposed)
                | (Proposed, Approved | Rejected)
                | (Approved, Merging)
                | (Merging, Merged | MergeFailed)
                | (MergeFailed, Merging | Rejected)
        )
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    #[default]
    Queued,
    Starting,
    Running,
    WaitingUser,
    Completed,
    Failed,
    CancelRequested,
    Cancelled,
}

impl RunStatus {
    pub fn can_transition_to(self, next: Self) -> bool {
        use RunStatus::*;
        matches!(
            (self, next),
            (Queued, Starting | Running | CancelRequested | Cancelled)
                | (Starting, Running | Failed | CancelRequested | Cancelled)
                | (
                    Running,
                    WaitingUser | Completed | Failed | CancelRequested | Cancelled
                )
                | (WaitingUser, Running | CancelRequested | Cancelled)
                | (CancelRequested, Cancelled | Failed)
        )
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeStatus {
    #[default]
    Provisioning,
    Ready,
    Active,
    Review,
    Retained,
    Removing,
    Removed,
    RetainedWithError,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Task {
    pub id: TaskId,
    pub project_id: ProjectId,
    pub title: String,
    pub description: String,
    pub status: TaskStatus,
    pub delivery_status: DeliveryStatus,
    pub assignee_bot_id: Option<BotId>,
    #[serde(default)]
    pub merge_policy_override: Option<MergePolicy>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub version: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskDependency {
    pub task_id: TaskId,
    pub depends_on_task_id: TaskId,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BotRun {
    pub id: RunId,
    pub project_id: ProjectId,
    pub task_id: TaskId,
    pub bot_id: BotId,
    pub agent_kind: AgentKind,
    pub worktree_path: Option<String>,
    pub process_id: Option<Uuid>,
    pub status: RunStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub version: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Worktree {
    pub id: WorktreeId,
    pub project_id: ProjectId,
    pub task_id: Option<TaskId>,
    pub path: String,
    pub branch: String,
    pub status: WorktreeStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub version: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Artifact {
    pub id: ArtifactId,
    pub project_id: ProjectId,
    pub task_id: Option<TaskId>,
    pub kind: String,
    pub path: String,
    pub sha256: Option<String>,
    pub mime_type: Option<String>,
    pub size_bytes: i64,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtifactUpload {
    pub id: ArtifactUploadId,
    pub project_id: ProjectId,
    pub task_id: Option<TaskId>,
    pub kind: String,
    pub mime_type: Option<String>,
    pub expected_size_bytes: i64,
    pub expected_sha256: Option<String>,
    pub path: String,
    pub received_bytes: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    #[default]
    User,
    Agent,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Message {
    pub id: MessageId,
    pub project_id: ProjectId,
    pub task_id: Option<TaskId>,
    pub run_id: Option<RunId>,
    pub sender_bot_id: Option<BotId>,
    pub recipient_bot_id: Option<BotId>,
    #[serde(default)]
    pub role: MessageRole,
    pub source_sequence: Option<u64>,
    pub body: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DomainEvent {
    pub id: EventId,
    pub sequence: i64,
    pub name: String,
    pub entity_kind: String,
    pub entity_id: String,
    pub payload: serde_json::Value,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Debug, Error)]
pub enum DomainError {
    #[error("invalid task transition from {from:?} to {to:?}")]
    InvalidTaskTransition { from: TaskStatus, to: TaskStatus },
    #[error("invalid delivery transition from {from:?} to {to:?}")]
    InvalidDeliveryTransition {
        from: DeliveryStatus,
        to: DeliveryStatus,
    },
    #[error("task version conflict, expected {expected}, actual {actual}")]
    VersionConflict { expected: i64, actual: i64 },
}

pub fn transition_task_status(
    current: TaskStatus,
    next: TaskStatus,
) -> Result<TaskStatus, DomainError> {
    if current.can_transition_to(next) {
        Ok(next)
    } else {
        Err(DomainError::InvalidTaskTransition {
            from: current,
            to: next,
        })
    }
}
pub fn transition_delivery_status(
    current: DeliveryStatus,
    next: DeliveryStatus,
) -> Result<DeliveryStatus, DomainError> {
    if current.can_transition_to(next) {
        Ok(next)
    } else {
        Err(DomainError::InvalidDeliveryTransition {
            from: current,
            to: next,
        })
    }
}
