use super::*;

#[derive(Clone)]
pub struct AppState {
    pub database: Arc<Database>,
    pub processes: ProcessManager,
    pub worktrees: GitWorktreeManager,
    pub artifact_root: PathBuf,
    pub artifact_upload_lock: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Debug, Serialize)]
pub(crate) struct HealthResponse {
    pub(crate) status: &'static str,
    pub(crate) service: &'static str,
}

#[derive(Debug, Serialize)]
pub(crate) struct HelloResponse {
    pub(crate) protocol: u32,
    pub(crate) agentd_version: &'static str,
    pub(crate) host: agentd_domain::Host,
    pub(crate) capabilities: Vec<&'static str>,
}

#[derive(Debug, Deserialize)]
pub struct CreateProjectRequest {
    pub name: String,
    pub root_path: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateBotRequest {
    pub name: String,
    pub role: String,
    #[serde(default)]
    pub agent_kind: AgentKind,
    #[serde(default)]
    pub system_prompt: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateTaskRequest {
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub assignee_bot_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct CreateMessageRequest {
    pub task_id: Option<Uuid>,
    pub sender_bot_id: Option<Uuid>,
    pub recipient_bot_id: Option<Uuid>,
    pub body: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateRunMessageRequest {
    #[serde(default = "default_protocol")]
    pub protocol: u32,
    pub body: String,
}

#[derive(Debug, Deserialize)]
pub struct RunMessagesQuery {
    pub before: Option<Uuid>,
    pub q: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct MarkRunMessagesReadRequest {
    pub message_id: Option<Uuid>,
}

fn default_protocol() -> u32 {
    PROTOCOL_VERSION
}

#[derive(Debug, Deserialize)]
pub struct MessagesQuery {
    pub task_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct ArtifactListQuery {
    pub task_id: Option<Uuid>,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct CreateRunRequest {
    pub task_id: Uuid,
    pub bot_id: Uuid,
    pub worktree_id: Option<Uuid>,
    pub worktree_path: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateWorktreeRequest {
    #[serde(default = "Uuid::new_v4")]
    pub request_id: Uuid,
    pub task_id: Option<Uuid>,
    pub path: Option<String>,
    pub branch: Option<String>,
    pub base_ref: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct WorktreeDiffQuery {
    pub max_bytes: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct EvaluateDeliveryRequest {
    pub expected_version: i64,
    #[serde(default)]
    pub project_policy: Option<MergePolicy>,
    #[serde(default)]
    pub task_policy_override: Option<Option<MergePolicy>>,
    #[serde(default)]
    pub tests_passed: bool,
    #[serde(default)]
    pub review_approved: bool,
    #[serde(default)]
    pub coordinator_recommends_approval: bool,
    pub actor_role: MergeActorRole,
    #[serde(default)]
    pub apply_if_approved: bool,
}

#[derive(Debug, Deserialize)]
pub struct UpdateProjectPolicyRequest {
    pub expected_version: i64,
    #[serde(alias = "policy")]
    pub merge_policy: MergePolicy,
}

#[derive(Debug, Deserialize)]
pub struct UpdateProjectWorktreeRootRequest {
    #[serde(default = "default_protocol")]
    pub protocol: u32,
    pub expected_version: i64,
    pub worktree_root: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateTaskPolicyRequest {
    pub expected_version: i64,
    #[serde(default)]
    #[serde(alias = "policy")]
    pub merge_policy_override: Option<MergePolicy>,
}

#[derive(Debug, Deserialize)]
pub struct ScheduleProvisionRequest {
    #[serde(default = "Uuid::new_v4")]
    pub request_id: Uuid,
    pub coordinator_bot_id: Uuid,
    pub base_branch: Option<String>,
    #[serde(default = "default_auto_create_worktree")]
    pub auto_create_worktree: bool,
}

fn default_auto_create_worktree() -> bool {
    true
}

#[derive(Debug, Deserialize, Default)]
pub struct ProjectToolsQuery {
    pub role: Option<ToolActorRole>,
    pub bot_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct ProjectToolCallRequest {
    pub actor_role: ToolActorRole,
    #[serde(default)]
    pub bot_id: Option<Uuid>,
    pub request: ProjectToolRequest,
}

#[derive(Debug, Deserialize)]
pub struct RemoveWorktreeRequest {
    #[serde(default = "Uuid::new_v4")]
    pub request_id: Uuid,
    pub expected_version: i64,
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Deserialize)]
pub struct MergeTaskRequest {
    #[serde(default = "Uuid::new_v4")]
    pub request_id: Uuid,
    pub expected_version: i64,
    pub worktree_id: Uuid,
    #[serde(default)]
    pub allow_protected_branch: bool,
}

#[derive(Debug, Deserialize)]
pub struct PushProjectRequest {
    #[serde(default = "Uuid::new_v4")]
    pub request_id: Uuid,
    pub remote: String,
    pub branch: Option<String>,
    #[serde(default)]
    pub retries: u8,
    #[serde(default)]
    pub allow_protected_branch: bool,
}

#[derive(Debug, Deserialize)]
pub struct StartRunRequest {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}

pub use agentd_protocol::StartAgentRunRequest;

#[derive(Debug, Deserialize)]
pub struct ResizeRunRequest {
    pub rows: u16,
    pub cols: u16,
    #[serde(default)]
    pub pixel_width: u16,
    #[serde(default)]
    pub pixel_height: u16,
}

#[derive(Debug, Deserialize)]
pub struct RunInputRequest {
    pub input: String,
}

#[derive(Debug, Deserialize)]
pub struct TransitionTaskRequest {
    pub expected_version: i64,
    pub status: TaskStatus,
}

#[derive(Debug, Deserialize)]
pub struct RetryTaskRequest {
    pub expected_version: i64,
}

#[derive(Debug, Deserialize)]
pub struct AssignTaskRequest {
    pub expected_version: i64,
    pub assignee_bot_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct TransitionDeliveryRequest {
    pub expected_version: i64,
    pub status: DeliveryStatus,
}

#[derive(Debug, Deserialize)]
pub struct CreateTaskDependencyRequest {
    pub depends_on_task_id: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct EventsQuery {
    pub after: Option<i64>,
    pub ticket: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct OutboxQuery {
    pub status: Option<agentd_domain::OutboxStatus>,
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct WebSocketTicketRequest {
    pub kind: String,
    pub run_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct FileListQuery {
    pub path: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct AgentProbeQuery {
    pub check_version: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct FileWriteRequest {
    pub content: String,
    pub expected_hash: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct FileDeleteRequest {
    pub expected_hash: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateDirectoryRequest {
    pub path: String,
}

#[derive(Debug, Deserialize)]
pub struct BatchDeleteFile {
    pub path: String,
    pub expected_hash: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BatchDeleteFilesRequest {
    pub files: Vec<BatchDeleteFile>,
}

#[derive(Debug, Deserialize)]
pub struct BatchTransferFile {
    pub source: String,
    pub destination: String,
    pub expected_hash: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BatchTransferFilesRequest {
    pub files: Vec<BatchTransferFile>,
}

#[derive(Debug, Serialize)]
pub struct FileResponse {
    pub path: String,
    pub content: String,
    pub sha256: String,
    pub size_bytes: usize,
}

#[derive(Debug, Serialize)]
pub struct FileEntryResponse {
    pub name: String,
    pub kind: &'static str,
    pub size_bytes: u64,
}

#[derive(Debug, Deserialize)]
pub struct ArtifactUploadQuery {
    pub task_id: Option<Uuid>,
    pub kind: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateArtifactUploadRequest {
    pub task_id: Option<Uuid>,
    pub kind: String,
    pub mime_type: Option<String>,
    pub size_bytes: u64,
    pub sha256: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ArtifactUploadResponse {
    pub(crate) upload_id: ArtifactUploadId,
    pub(crate) project_id: ProjectId,
    pub(crate) task_id: Option<TaskId>,
    pub(crate) kind: String,
    pub(crate) mime_type: Option<String>,
    pub(crate) size_bytes: i64,
    pub(crate) received_bytes: i64,
    pub(crate) sha256: Option<String>,
    pub(crate) status: &'static str,
}

#[derive(Debug, Deserialize)]
pub struct ArtifactImportRequest {
    pub relative_path: String,
    #[serde(default)]
    pub overwrite: bool,
}
