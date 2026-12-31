use agentd_adapters::{
    build_launch_plan, probe_all_agents_with_path, AdapterError, AgentCapabilities,
    AgentLaunchOptions, AgentLaunchRequest, AgentProbeOptions, AgentProbeReport, LaunchMode,
    McpStdioServerConfig, ProbeStatus, PromptDelivery, PromptDeliveryMode,
};
use agentd_domain::{
    AgentKind, ArtifactUpload, ArtifactUploadId, DeliveryStatus, MessageRole, ProjectId, RunId,
    TaskId, TaskStatus, WorktreeId, WorktreeStatus,
};
use agentd_execution::{
    OutputChunk, ProcessError, ProcessEvent, ProcessId, ProcessManager, ProcessStatus, TerminalSize,
};
use agentd_orchestration::{
    effective_merge_policy, evaluate_merge_policy, CoordinatorScheduler, MergeActorRole,
    MergeDecision, MergeEvaluationInput, MergePolicy, ProjectToolExecutor, ProjectToolRequest,
    ScheduleResult, ToolActorContext, ToolActorRole, ToolError,
};
use agentd_protocol::{
    AgentCapabilitiesDto, AgentProbeListResponse, AgentProbeReportDto, BotSummary, CommandRequest,
    CommandResponse, ConnectRequest, ConnectResponse, EventEnvelope, PairCreateRequest,
    PairCreateResponse, PairExchangeRequest, PairExchangeResponse, SecretEnvBinding,
    SnapshotResponse, WorktreeDiffResponse, PROTOCOL_VERSION,
};
use agentd_storage::{ArtifactInput, ArtifactUploadInput, AuthClient, Database, StorageError};
use agentd_worktrees::{GitWorktreeManager, WorktreeError};
use axum::{
    body::{Body, Bytes},
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        ConnectInfo, Path, Query, State,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chrono::{Duration as ChronoDuration, Utc};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    net::SocketAddr,
    path::{Component, Path as FsPath, PathBuf},
    sync::Arc,
    time::Duration,
};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufReader};
use uuid::Uuid;

mod artifacts;
mod auth_http;
mod bot_memory;
mod commands;
mod common;
mod error;
mod files;
mod resources;
mod router;
mod runs;
mod state;
mod task_events;
mod terminal;
mod tools_http;
mod web;
mod worktrees;

pub(crate) use artifacts::*;
pub(crate) use auth_http::*;
pub(crate) use bot_memory::*;
pub(crate) use commands::*;
pub(crate) use common::*;
pub use error::ApiError;
pub(crate) use files::*;
pub(crate) use resources::*;
pub use router::*;
pub(crate) use runs::*;
pub use state::*;
pub(crate) use task_events::*;
pub(crate) use terminal::*;
pub(crate) use tools_http::*;
pub(crate) use web::*;
pub(crate) use worktrees::*;

#[cfg(test)]
mod tests;
