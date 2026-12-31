use agentd_domain::{
    AgentKind, Artifact, BotId, BotMemoryNote, BotMemorySearchHit, BotRun, DomainEvent, Host,
    Message, OutboxEffect, Project, ProjectId, Task, Worktree, WorktreeId,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Debug, Clone, Deserialize)]
pub struct ConnectRequest {
    pub protocol: u32,
    pub client_id: String,
    pub last_event_seq: Option<i64>,
    #[serde(default)]
    pub requested_scopes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConnectResponse {
    pub protocol: u32,
    pub accepted: bool,
    pub agentd_version: String,
    pub host_id: Uuid,
    pub host: Host,
    pub capabilities: Vec<String>,
    pub granted_scopes: Vec<String>,
    pub event_replay: String,
    pub last_event_seq: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentCapabilitiesDto {
    pub kind: AgentKind,
    pub display_name: String,
    pub default_program: Option<String>,
    pub requires_command_override: bool,
    pub supports_pty: bool,
    pub prefers_pty: bool,
    pub supports_resize: bool,
    pub supports_stdin_prompt: bool,
    pub supports_cli_prompt: bool,
    pub interactive_prompt_mode: String,
    pub non_interactive_prompt_mode: Option<String>,
    pub supports_structured_protocol: bool,
    pub version_args: Vec<String>,
    pub recommended_env: BTreeMap<String, String>,
    pub install_hint: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentProbeReportDto {
    pub kind: AgentKind,
    pub display_name: String,
    pub status: String,
    pub requested_program: Option<String>,
    pub resolved_path: Option<String>,
    pub version: Option<String>,
    pub capabilities: AgentCapabilitiesDto,
    pub diagnostic: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentProbeListResponse {
    pub protocol: u32,
    pub agents: Vec<AgentProbeReportDto>,
}

/// Portable stdio MCP launch parameters for one Run.
///
/// The response deliberately contains no host state path or credential. The
/// caller can pass `args` directly to the `agentd` executable on the host that
/// owns the Run.
#[derive(Debug, Clone, Serialize)]
pub struct RunMcpConfigResponse {
    pub protocol: u32,
    pub run_id: uuid::Uuid,
    pub project_id: ProjectId,
    pub bot_id: BotId,
    pub role: String,
    pub command: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorktreeDiffResponse {
    pub protocol: u32,
    pub worktree_id: WorktreeId,
    pub project_id: ProjectId,
    pub task_id: Option<Uuid>,
    pub branch: String,
    pub dirty: bool,
    pub files: Vec<WorktreeDiffFileDto>,
    pub patch: String,
    pub bytes: usize,
    pub max_bytes: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateProjectWorktreeRootRequest {
    pub protocol: u32,
    pub expected_version: i64,
    pub worktree_root: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OutboxListResponse {
    pub protocol: u32,
    pub effects: Vec<OutboxEffect>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorktreeDiffFileDto {
    pub path: String,
    pub status: String,
    pub insertions: u64,
    pub deletions: u64,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MergePolicyDto {
    #[default]
    Manual,
    AutoAfterTests,
    AutoAfterReview,
    CoordinatorDecides,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MergeActorRoleDto {
    Worker,
    Coordinator,
    AuthorizedUser,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MergeDecisionDto {
    Approve,
    WaitForManualApproval,
    WaitForTests,
    WaitForReview,
    WaitForCoordinator,
    Deny { reason: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EvaluateTaskDeliveryRequestDto {
    pub expected_version: i64,
    #[serde(default)]
    pub project_policy: Option<MergePolicyDto>,
    #[serde(default)]
    pub task_policy_override: Option<Option<MergePolicyDto>>,
    pub tests_passed: bool,
    pub review_approved: bool,
    pub coordinator_recommends_approval: bool,
    pub actor_role: MergeActorRoleDto,
    #[serde(default)]
    pub apply_if_approved: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvaluateTaskDeliveryResponseDto {
    pub protocol: u32,
    pub effective_policy: MergePolicyDto,
    pub decision: MergeDecisionDto,
    pub applied: bool,
    pub task: Task,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectToolDescriptorDto {
    pub name: String,
    pub required_scopes: Vec<String>,
    pub requires_coordinator_or_user: bool,
    pub high_privilege: bool,
    pub description: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectToolsResponseDto {
    pub protocol: u32,
    pub project_id: ProjectId,
    pub actor_role: String,
    pub bot_id: Option<BotId>,
    pub tools: Vec<ProjectToolDescriptorDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectToolCallResponseDto {
    pub protocol: u32,
    pub project_id: ProjectId,
    pub result: Value,
}

fn default_protocol() -> u32 {
    crate::PROTOCOL_VERSION
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateBotSoulRequestDto {
    #[serde(default = "default_protocol")]
    pub protocol: u32,
    pub expected_version: i64,
    pub soul_markdown: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BotSoulResponseDto {
    pub protocol: u32,
    pub bot_id: BotId,
    pub soul_markdown: String,
    pub version: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateBotMemoryRequestDto {
    #[serde(default = "default_protocol")]
    pub protocol: u32,
    pub expected_version: i64,
    pub memory_markdown: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BotMemoryResponseDto {
    pub protocol: u32,
    pub bot_id: BotId,
    pub memory_markdown: String,
    pub version: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AppendBotMemoryFactRequestDto {
    #[serde(default = "default_protocol")]
    pub protocol: u32,
    pub expected_version: i64,
    pub fact: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BotMemoryNotesResponseDto {
    pub protocol: u32,
    pub bot_id: BotId,
    pub notes: Vec<BotMemoryNote>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BotMemorySearchResponseDto {
    pub protocol: u32,
    pub bot_id: BotId,
    pub query: String,
    pub limit: usize,
    pub hits: Vec<BotMemorySearchHit>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BotMemoryNoteResponseDto {
    pub protocol: u32,
    pub note: BotMemoryNote,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpsertBotMemoryNoteRequestDto {
    #[serde(default = "default_protocol")]
    pub protocol: u32,
    pub expected_version: Option<i64>,
    pub content: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeleteBotMemoryNoteRequestDto {
    #[serde(default = "default_protocol")]
    pub protocol: u32,
    pub expected_version: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PairCreateRequest {
    pub client_name: String,
    #[serde(default)]
    pub requested_scopes: Vec<String>,
    pub expires_in_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PairCreateResponse {
    pub protocol: u32,
    pub invitation: String,
    pub expires_at: String,
    pub requested_scopes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PairExchangeRequest {
    pub protocol: u32,
    pub bootstrap_token: String,
    pub client_name: String,
    #[serde(default)]
    pub requested_scopes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PairExchangeResponse {
    pub protocol: u32,
    pub client_id: Uuid,
    pub host_id: Uuid,
    pub refresh_token: String,
    pub granted_scopes: Vec<String>,
}

/// A reference to a Host-local secret that is injected into an Agent process
/// environment for one launch. The secret value is never serialized.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct SecretEnvBinding {
    pub env_key: String,
    pub secret_name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CommandRequest {
    pub request_id: Uuid,
    pub command: String,
    #[serde(default)]
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandResponse {
    pub request_id: Uuid,
    pub command: String,
    pub accepted: bool,
    pub result: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct BotSummary {
    pub id: BotId,
    pub project_id: ProjectId,
    pub name: String,
    pub role: String,
    pub agent_kind: AgentKind,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub version: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SnapshotResponse {
    pub protocol: u32,
    pub host: Host,
    pub projects: Vec<Project>,
    pub bots: Vec<BotSummary>,
    pub tasks: Vec<Task>,
    pub runs: Vec<BotRun>,
    pub worktrees: Vec<Worktree>,
    pub messages: Vec<Message>,
    pub artifacts: Vec<Artifact>,
    pub events: Vec<DomainEvent>,
    pub last_event_seq: i64,
    pub unread_counts: BTreeMap<Uuid, usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EventEnvelope {
    pub r#type: &'static str,
    pub protocol: u32,
    pub event: DomainEvent,
}
