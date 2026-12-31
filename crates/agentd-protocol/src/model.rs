use agentd_domain::{
    AgentKind, Artifact, BotId, BotMemoryNote, BotMemorySearchHit, BotRun, DomainEvent, Host,
    Message, OutboxEffect, Project, ProjectId, Task, TaskDependency, TaskId, Worktree, WorktreeId,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostCapabilityDto {
    pub host_id: Uuid,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectResponseDto {
    pub protocol: u32,
    pub accepted: bool,
    pub agentd_version: String,
    pub host_id: Uuid,
    pub host: Option<Host>,
    pub capabilities: Vec<String>,
    pub granted_scopes: Vec<String>,
    pub event_replay: String,
    pub last_event_seq: i64,
    pub capability_details: Option<Vec<HostCapabilityDto>>,
    pub projection_flags: Option<Vec<String>>,
}
impl Default for ConnectResponseDto {
    fn default() -> Self {
        Self {
            protocol: crate::PROTOCOL_VERSION,
            accepted: false,
            agentd_version: String::new(),
            host_id: Uuid::nil(),
            host: None,
            capabilities: Vec::new(),
            granted_scopes: Vec::new(),
            event_replay: String::new(),
            last_event_seq: 0,
            capability_details: None,
            projection_flags: None,
        }
    }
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

/// The persisted lifecycle state of one message delivery.  This mirrors the
/// storage enum while keeping the public protocol independent of SQLite.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MessageDeliveryStatusDto {
    Pending,
    Accepted,
    Ignored,
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MessageDeliveryDto {
    pub id: Uuid,
    pub project_id: ProjectId,
    pub message_id: Uuid,
    pub bot_id: Option<BotId>,
    pub task_id: Option<TaskId>,
    pub run_id: Option<Uuid>,
    pub status: MessageDeliveryStatusDto,
    pub attempt: i64,
    pub request_id: Uuid,
    pub version: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MessageDeliveryResponseDto {
    pub protocol: u32,
    pub delivery: MessageDeliveryDto,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MessageDeliveriesResponseDto {
    pub protocol: u32,
    pub project_id: ProjectId,
    pub deliveries: Vec<MessageDeliveryDto>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HumanDecisionStatusDto {
    Pending,
    Answered,
    Expired,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HumanDecisionDto {
    pub id: Uuid,
    pub project_id: ProjectId,
    pub question: String,
    pub options: Vec<String>,
    pub default_option: Option<String>,
    pub status: HumanDecisionStatusDto,
    pub answer: Option<String>,
    pub request_id: Uuid,
    pub version: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HumanDecisionResponseDto {
    pub protocol: u32,
    pub decision: HumanDecisionDto,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HumanDecisionsResponseDto {
    pub protocol: u32,
    pub project_id: ProjectId,
    pub decisions: Vec<HumanDecisionDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreateMessageDeliveryRequestDto {
    pub request_id: Uuid,
    pub message_id: Uuid,
    #[serde(default)]
    pub bot_id: Option<BotId>,
    #[serde(default)]
    pub task_id: Option<TaskId>,
    #[serde(default)]
    pub actor_role: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TransitionMessageDeliveryRequestDto {
    pub request_id: Uuid,
    pub expected_version: i64,
    pub status: MessageDeliveryStatusDto,
    #[serde(default)]
    pub run_id: Option<Uuid>,
    #[serde(default)]
    pub actor_role: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BindMessageDeliveryRunRequestDto {
    pub request_id: Uuid,
    pub expected_version: i64,
    pub run_id: Uuid,
    #[serde(default)]
    pub actor_role: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IncrementMessageDeliveryAttemptRequestDto {
    pub request_id: Uuid,
    pub expected_version: i64,
    #[serde(default)]
    pub actor_role: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreateHumanDecisionRequestDto {
    pub request_id: Uuid,
    pub question: String,
    pub options: Vec<String>,
    #[serde(default)]
    pub default_option: Option<String>,
    #[serde(default)]
    pub actor_role: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AnswerHumanDecisionRequestDto {
    pub request_id: Uuid,
    pub expected_version: i64,
    pub answer: String,
    pub actor_id: Uuid,
    #[serde(default)]
    pub actor_role: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TransitionHumanDecisionRequestDto {
    pub request_id: Uuid,
    pub expected_version: i64,
    pub actor_id: Uuid,
    #[serde(default)]
    pub actor_role: Option<String>,
}

fn default_protocol() -> u32 {
    crate::PROTOCOL_VERSION
}

fn is_false(value: &bool) -> bool {
    !*value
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

/// Additive options accepted by the `start-agent` and `restart` endpoints.
///
/// `model` is deliberately a launch-time field.  Project configuration may
/// describe MCP servers, but it cannot select a model or otherwise alter the
/// adapter launch command.  The secret bindings contain references only and
/// never carry the resolved secret value.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct StartAgentRunRequest {
    #[serde(default = "default_protocol")]
    pub protocol: u32,
    /// Optional idempotency identity for a launch intent.  Older clients may
    /// omit it and retain the original launch semantics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<Uuid>,
    pub command_override: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    pub task_prompt: Option<String>,
    #[serde(default)]
    pub env_secret_refs: Vec<SecretEnvBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Project MCP servers are attached only when the caller opts in.
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_attach_mcp: bool,
}

impl Default for StartAgentRunRequest {
    fn default() -> Self {
        Self {
            protocol: crate::PROTOCOL_VERSION,
            request_id: None,
            command_override: None,
            args: Vec::new(),
            task_prompt: None,
            env_secret_refs: Vec::new(),
            model: None,
            auto_attach_mcp: false,
        }
    }
}

/// Compatibility alias used by clients that call the endpoint a start-agent
/// request instead of a run request.
pub type StartAgentRequest = StartAgentRunRequest;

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
    /// Version of the snapshot projection shape. This is independent of the
    /// protocol version so clients can evolve their projection decoder
    /// additively while retaining protocol v1 compatibility.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_version: Option<u32>,
    /// Event sequence captured as the snapshot baseline.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_seq: Option<i64>,
    pub host: Host,
    pub projects: Vec<Project>,
    pub bots: Vec<BotSummary>,
    pub tasks: Vec<Task>,
    pub dependencies: Vec<TaskDependency>,
    pub runs: Vec<BotRun>,
    pub worktrees: Vec<Worktree>,
    pub messages: Vec<Message>,
    pub artifacts: Vec<Artifact>,
    pub events: Vec<DomainEvent>,
    /// The replay cursor immediately before the oldest retained event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_floor: Option<i64>,
    /// The oldest event sequence retained by storage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oldest_event_seq: Option<i64>,
    /// Alias for the highest event sequence observed for this snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_ceiling: Option<i64>,
    /// Whether the requested cursor fell outside the replay window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_required: Option<bool>,
    /// Stable classification for a cursor that requires rebuilding the snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_reason: Option<String>,
    pub last_event_seq: i64,
    pub unread_counts: BTreeMap<Uuid, usize>,
    /// Names of the projections included in this response. Values are stable
    /// capability names and never contain data from the projected records.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projection_flags: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EventEnvelope {
    pub r#type: &'static str,
    pub protocol: u32,
    pub event: DomainEvent,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_agent_request_keeps_new_launch_fields_additive() {
        let request: StartAgentRunRequest = serde_json::from_value(serde_json::json!({
            "command_override": "agent",
            "args": ["run"],
            "task_prompt": "test",
            "model": "o4-mini",
            "auto_attach_mcp": true,
            "env_secret_refs": [{
                "env_key": "OPENAI_API_KEY",
                "secret_name": "openai.api-key"
            }]
        }))
        .expect("request deserializes");
        assert_eq!(request.protocol, crate::PROTOCOL_VERSION);
        assert!(request.request_id.is_none());
        assert_eq!(request.model.as_deref(), Some("o4-mini"));
        assert!(request.auto_attach_mcp);
        assert_eq!(request.env_secret_refs.len(), 1);

        let serialized = serde_json::to_value(request).expect("request serializes");
        assert_eq!(serialized["model"], "o4-mini");
        assert_eq!(serialized["auto_attach_mcp"], true);
        assert_eq!(
            serialized["env_secret_refs"][0]["secret_name"],
            "openai.api-key"
        );
        assert!(!serialized.to_string().contains("OPENAI_API_KEY_VALUE"));

        let request_id = Uuid::new_v4();
        let request: StartAgentRunRequest = serde_json::from_value(serde_json::json!({
            "request_id": request_id,
        }))
        .expect("request id deserializes");
        assert_eq!(request.request_id, Some(request_id));
        assert_eq!(
            serde_json::to_value(request).expect("request id serializes")["request_id"],
            request_id.to_string()
        );
    }

    #[test]
    fn start_agent_request_defaults_without_new_fields() {
        let request: StartAgentRunRequest = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(request.protocol, crate::PROTOCOL_VERSION);
        assert!(request.request_id.is_none());
        assert!(request.model.is_none());
        assert!(!request.auto_attach_mcp);
        let serialized = serde_json::to_value(request).unwrap();
        assert!(!serialized.as_object().unwrap().contains_key("model"));
        assert!(!serialized
            .as_object()
            .unwrap()
            .contains_key("auto_attach_mcp"));
    }
}
