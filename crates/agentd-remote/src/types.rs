use reqwest::{Client, StatusCode};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use std::fmt;
use thiserror::Error;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use url::Url;
use uuid::Uuid;

pub(crate) const PROTOCOL_VERSION: u32 = 1;
pub(crate) const API_PREFIX: &str = "/api/v1";
pub(crate) const MAX_ARTIFACT_BYTES: usize = 32 * 1024 * 1024;

pub type RemoteWebSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

/// A reason describing why an event replay page has the shape it does.
///
/// The HTTP endpoint did not originally include a `reason` field.  When it is
/// absent, [`EventReplayPage`] derives this value from `snapshot_required` and
/// the event count.  Unknown strings remain representable so a newer Host can
/// add a reason without making an older client reject the response.
#[derive(Clone, PartialEq, Eq)]
pub enum EventReplayReason {
    Available,
    Empty,
    SnapshotRequired,
    CursorTooOld,
    CursorAhead,
    Unknown(String),
}

impl EventReplayReason {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Available => "available",
            Self::Empty => "empty",
            Self::SnapshotRequired => "snapshot_required",
            Self::CursorTooOld => "cursor_too_old",
            Self::CursorAhead => "cursor_ahead",
            Self::Unknown(reason) => reason,
        }
    }
}

impl fmt::Debug for EventReplayReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Available => "available",
            Self::Empty => "empty",
            Self::SnapshotRequired => "snapshot_required",
            Self::CursorTooOld => "cursor_too_old",
            Self::CursorAhead => "cursor_ahead",
            Self::Unknown(_) => "unknown",
        };
        formatter
            .debug_tuple("EventReplayReason")
            .field(&label)
            .finish()
    }
}

impl Serialize for EventReplayReason {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for EventReplayReason {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Ok(match value.as_str() {
            Some("available") => Self::Available,
            Some("empty") => Self::Empty,
            Some("snapshot_required") => Self::SnapshotRequired,
            Some("cursor_too_old") => Self::CursorTooOld,
            Some("cursor_ahead") => Self::CursorAhead,
            Some(reason) => Self::Unknown(reason.to_owned()),
            None => Self::Unknown("unknown".to_owned()),
        })
    }
}

/// A typed, forward-compatible response from `GET /events?after=<sequence>`.
///
/// Event payloads intentionally remain JSON values because Hosts may add
/// domain event fields independently of this crate.  Unknown top-level fields
/// are retained in `extra` and are not discarded during a reconnect.
#[derive(Clone, PartialEq)]
pub struct EventReplayPage {
    pub events: Vec<Value>,
    pub snapshot_required: bool,
    pub oldest_event_seq: i64,
    pub last_event_seq: i64,
    pub reason: EventReplayReason,
    pub extra: Map<String, Value>,
}

#[derive(Deserialize)]
struct EventReplayPageWire {
    events: Vec<Value>,
    snapshot_required: bool,
    oldest_event_seq: i64,
    last_event_seq: i64,
    #[serde(default, alias = "snapshot_reason")]
    reason: Option<EventReplayReason>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl<'de> Deserialize<'de> for EventReplayPage {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = EventReplayPageWire::deserialize(deserializer)?;
        let derived_reason = if wire.snapshot_required {
            EventReplayReason::SnapshotRequired
        } else if wire.events.is_empty() {
            EventReplayReason::Empty
        } else {
            EventReplayReason::Available
        };
        let reason = wire.reason.unwrap_or(derived_reason);
        Ok(Self {
            events: wire.events,
            snapshot_required: wire.snapshot_required,
            oldest_event_seq: wire.oldest_event_seq,
            last_event_seq: wire.last_event_seq,
            reason,
            extra: wire.extra,
        })
    }
}

impl Serialize for EventReplayPage {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut object = self.extra.clone();
        object.insert(
            "events".to_owned(),
            serde_json::to_value(&self.events).map_err(serde::ser::Error::custom)?,
        );
        object.insert(
            "snapshot_required".to_owned(),
            Value::Bool(self.snapshot_required),
        );
        object.insert(
            "oldest_event_seq".to_owned(),
            Value::Number(self.oldest_event_seq.into()),
        );
        object.insert(
            "last_event_seq".to_owned(),
            Value::Number(self.last_event_seq.into()),
        );
        object.insert(
            "reason".to_owned(),
            serde_json::to_value(&self.reason).map_err(serde::ser::Error::custom)?,
        );
        object.serialize(serializer)
    }
}

impl fmt::Debug for EventReplayPage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EventReplayPage")
            .field("event_count", &self.events.len())
            .field("snapshot_required", &self.snapshot_required)
            .field("oldest_event_seq", &self.oldest_event_seq)
            .field("last_event_seq", &self.last_event_seq)
            .field("reason", &self.reason)
            .field("extra_field_count", &self.extra.len())
            .finish()
    }
}

impl EventReplayPage {
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn has_events(&self) -> bool {
        !self.events.is_empty()
    }

    pub fn oldest_sequence(&self) -> i64 {
        self.oldest_event_seq
    }

    pub fn last_sequence(&self) -> i64 {
        self.last_event_seq
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ArtifactUploadOptions<'a> {
    pub task_id: Option<Uuid>,
    pub kind: &'a str,
    pub mime_type: Option<&'a str>,
    pub size_bytes: u64,
    pub sha256: Option<&'a str>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileTransfer {
    pub source: String,
    pub destination: String,
    pub expected_hash: Option<String>,
}

/// A Host-local secret reference accepted by `start-agent`.  This type carries
/// only the lookup name and is safe to serialize over the remote API.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SecretEnvBinding {
    pub env_key: String,
    pub secret_name: String,
}

/// Launch options shared by the remote start-agent and restart helpers.
///
/// The fields mirror the additive wire request.  `auto_attach_mcp` defaults to
/// false so older callers never attach project MCP servers implicitly.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StartAgentRequest {
    #[serde(default = "default_protocol")]
    pub protocol: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_override: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_secret_refs: Vec<SecretEnvBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_attach_mcp: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn default_protocol() -> u32 {
    PROTOCOL_VERSION
}

impl Default for StartAgentRequest {
    fn default() -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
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

/// Alias retained for code that names the payload after the adapter options.
pub type AgentLaunchRequest = StartAgentRequest;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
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
    pub project_id: Uuid,
    pub message_id: Uuid,
    pub bot_id: Option<Uuid>,
    pub task_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub status: MessageDeliveryStatusDto,
    pub attempt: i64,
    pub request_id: Uuid,
    pub version: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MessageDeliveryResponseDto {
    pub protocol: u32,
    pub delivery: MessageDeliveryDto,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MessageDeliveriesResponseDto {
    pub protocol: u32,
    pub project_id: Uuid,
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
    pub project_id: Uuid,
    pub question: String,
    pub options: Vec<String>,
    pub default_option: Option<String>,
    pub status: HumanDecisionStatusDto,
    pub answer: Option<String>,
    pub request_id: Uuid,
    pub version: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HumanDecisionResponseDto {
    pub protocol: u32,
    pub decision: HumanDecisionDto,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HumanDecisionsResponseDto {
    pub protocol: u32,
    pub project_id: Uuid,
    pub decisions: Vec<HumanDecisionDto>,
}

#[derive(Debug, Error)]
pub enum RemoteError {
    #[error("invitation URL is invalid")]
    InvalidInvitation,
    #[error("remote URL is not allowed")]
    UnsafeUrl,
    #[error("remote URL scheme is unsupported")]
    UnsupportedScheme,
    #[error("client name is required")]
    EmptyClientName,
    #[error("event sequence must be non-negative")]
    InvalidEventSequence,
    #[error("remote response was not valid JSON")]
    InvalidResponse,
    #[error("remote response has an invalid protocol")]
    ProtocolMismatch,
    #[error("remote response status was {0}")]
    HttpStatus(StatusCode),
    #[error("remote request failed")]
    Transport,
    #[error("remote WebSocket request failed")]
    WebSocket,
    #[error("redirects are disabled for remote requests")]
    RedirectBlocked,
    #[error("artifact exceeds the 32 MiB limit")]
    ArtifactTooLarge,
    #[error("artifact chunk size must be positive")]
    InvalidChunkSize,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteClientMetadata {
    pub protocol: u32,
    pub base_url: String,
    pub client_id: Uuid,
    pub host_id: Uuid,
}

impl fmt::Debug for RemoteClientMetadata {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RemoteClientMetadata")
            .field("protocol", &self.protocol)
            .field("base_url", &self.base_url)
            .field("client_id", &self.client_id)
            .field("host_id", &self.host_id)
            .finish()
    }
}

#[derive(Clone)]
pub struct RemoteClient {
    pub(crate) base_url: Url,
    pub(crate) client: Client,
    pub(crate) client_id: Uuid,
    pub(crate) host_id: Uuid,
    pub(crate) refresh_token: String,
}

impl fmt::Debug for RemoteClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RemoteClient")
            .field("base_url", &self.base_url)
            .field("client_id", &self.client_id)
            .field("host_id", &self.host_id)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct PairRequest<'a> {
    pub(crate) protocol: u32,
    pub(crate) bootstrap_token: &'a str,
    pub(crate) client_name: &'a str,
    pub(crate) requested_scopes: &'a [String],
}

#[derive(Debug, Deserialize)]
pub(crate) struct PairResponse {
    pub(crate) protocol: u32,
    pub(crate) client_id: Uuid,
    pub(crate) host_id: Uuid,
    pub(crate) refresh_token: String,
    pub(crate) granted_scopes: Vec<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ConnectRequest {
    pub(crate) protocol: u32,
    pub(crate) client_id: Uuid,
    pub(crate) last_event_seq: i64,
    pub(crate) requested_scopes: &'static [&'static str],
}

#[derive(Debug, Serialize)]
pub(crate) struct FileWriteRequest<'a> {
    pub(crate) content: &'a str,
    pub(crate) expected_hash: Option<&'a str>,
}

#[derive(Debug, Serialize)]
pub(crate) struct CreateMessageRequest {
    pub(crate) task_id: Option<Uuid>,
    pub(crate) sender_bot_id: Option<Uuid>,
    pub(crate) recipient_bot_id: Option<Uuid>,
    pub(crate) body: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct CreateMessageDeliveryRequest {
    pub(crate) request_id: Uuid,
    pub(crate) message_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bot_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) task_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub(crate) struct TransitionMessageDeliveryRequest {
    pub(crate) request_id: Uuid,
    pub(crate) expected_version: i64,
    pub(crate) status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) run_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub(crate) struct BindMessageDeliveryRunRequest {
    pub(crate) request_id: Uuid,
    pub(crate) expected_version: i64,
    pub(crate) run_id: Uuid,
}

#[derive(Debug, Serialize)]
pub(crate) struct IncrementMessageDeliveryAttemptRequest {
    pub(crate) request_id: Uuid,
    pub(crate) expected_version: i64,
}

#[derive(Debug, Serialize)]
pub(crate) struct CreateHumanDecisionRequest<'a> {
    pub(crate) request_id: Uuid,
    pub(crate) question: &'a str,
    pub(crate) options: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) default_option: Option<&'a str>,
}

#[derive(Debug, Serialize)]
pub(crate) struct AnswerHumanDecisionRequest<'a> {
    pub(crate) request_id: Uuid,
    pub(crate) expected_version: i64,
    pub(crate) answer: &'a str,
    pub(crate) actor_id: Uuid,
}

#[derive(Debug, Serialize)]
pub(crate) struct TransitionHumanDecisionRequest {
    pub(crate) request_id: Uuid,
    pub(crate) expected_version: i64,
    pub(crate) actor_id: Uuid,
}

#[derive(Debug, Serialize)]
pub(crate) struct CreateRunMessageRequest {
    pub(crate) protocol: u32,
    pub(crate) body: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct ArtifactImportRequest<'a> {
    pub(crate) relative_path: &'a str,
    pub(crate) overwrite: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct CreateArtifactUploadRequest<'a> {
    pub(crate) task_id: Option<Uuid>,
    pub(crate) kind: &'a str,
    pub(crate) mime_type: Option<&'a str>,
    pub(crate) size_bytes: u64,
    pub(crate) sha256: Option<&'a str>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ConnectResponseDto {
    pub protocol: u32,
    pub accepted: bool,
    pub host_id: Uuid,
    pub last_event_seq: i64,
    pub oldest_event_seq: Option<i64>,
    pub event_floor: Option<i64>,
    pub capabilities: Vec<String>,
    pub capability_details: Option<Vec<HostCapabilityDto>>,
    pub granted_scopes: Vec<String>,
    pub event_replay: String,
    pub projection_flags: Option<Vec<String>>,
}
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct HostCapabilityDto {
    pub host_id: Uuid,
    pub capabilities: Vec<String>,
}
impl Default for ConnectResponseDto {
    fn default() -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
            accepted: false,
            host_id: Uuid::nil(),
            last_event_seq: 0,
            oldest_event_seq: None,
            event_floor: None,
            capabilities: Vec::new(),
            capability_details: None,
            granted_scopes: Vec::new(),
            event_replay: String::new(),
            projection_flags: None,
        }
    }
}
#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct SnapshotResponseDto {
    pub protocol: u32,
    pub snapshot_version: Option<u32>,
    pub snapshot_seq: Option<i64>,
    pub last_event_seq: i64,
    pub oldest_event_seq: Option<i64>,
    pub event_floor: Option<i64>,
    pub event_ceiling: Option<i64>,
    pub projection_flags: Option<Vec<String>>,
    pub snapshot_required: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}
impl fmt::Debug for SnapshotResponseDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotResponseDto")
            .field("protocol", &self.protocol)
            .field("snapshot_version", &self.snapshot_version)
            .field("snapshot_seq", &self.snapshot_seq)
            .field("last_event_seq", &self.last_event_seq)
            .field("oldest_event_seq", &self.oldest_event_seq)
            .field("event_floor", &self.event_floor)
            .field("event_ceiling", &self.event_ceiling)
            .field("projection_flags", &self.projection_flags)
            .field("snapshot_required", &self.snapshot_required)
            .field("extra_field_count", &self.extra.len())
            .finish()
    }
}

impl Default for SnapshotResponseDto {
    fn default() -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
            snapshot_version: None,
            snapshot_seq: None,
            last_event_seq: 0,
            oldest_event_seq: None,
            event_floor: None,
            event_ceiling: None,
            projection_flags: None,
            snapshot_required: false,
            extra: Map::new(),
        }
    }
}
