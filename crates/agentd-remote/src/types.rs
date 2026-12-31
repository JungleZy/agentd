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
    InvalidCursor,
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
            Self::InvalidCursor => "invalid_cursor",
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
            Self::InvalidCursor => "invalid_cursor",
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
            Some("invalid_cursor") => Self::InvalidCursor,
            Some(reason) => Self::Unknown(reason.to_owned()),
            None => Self::Unknown("unknown".to_owned()),
        })
    }
}

impl EventReplayReason {
    pub fn is_snapshot_required(&self) -> bool {
        matches!(
            self,
            Self::SnapshotRequired | Self::CursorTooOld | Self::CursorAhead | Self::InvalidCursor
        )
    }

    pub fn is_cursor_ahead(&self) -> bool {
        matches!(self, Self::CursorAhead)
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

    /// Classify the supplied cursor against the bounds carried by this page.
    ///
    /// Hosts predating `snapshot_reason` only return `snapshot_required` and
    /// the event bounds.  Deriving the reason here keeps those responses
    /// distinguishable while preserving unknown reasons supplied by newer
    /// Hosts.
    pub fn reason_for_cursor(&self, after: i64) -> EventReplayReason {
        if after < 0 {
            return EventReplayReason::InvalidCursor;
        }
        if after > self.last_event_seq {
            return EventReplayReason::CursorAhead;
        }
        let floor = self.oldest_event_seq.checked_sub(1).unwrap_or_default();
        if self.oldest_event_seq > 0 && after < floor {
            return EventReplayReason::CursorTooOld;
        }
        if self.snapshot_required {
            match &self.reason {
                EventReplayReason::CursorTooOld
                | EventReplayReason::CursorAhead
                | EventReplayReason::InvalidCursor => self.reason.clone(),
                EventReplayReason::Unknown(_) => self.reason.clone(),
                _ => EventReplayReason::SnapshotRequired,
            }
        } else if self.events.is_empty() {
            EventReplayReason::Empty
        } else {
            match &self.reason {
                EventReplayReason::Unknown(_) => self.reason.clone(),
                _ => EventReplayReason::Available,
            }
        }
    }

    /// Update the derived reason for a cursor while leaving all wire fields
    /// and unknown fields untouched.
    pub fn classify_cursor(&mut self, after: i64) {
        self.reason = self.reason_for_cursor(after);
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

/// The lifecycle state of a memory proposal.
///
/// Hosts may add states in a later protocol revision.  Keeping an explicit
/// unknown variant lets an older client deserialize such a response without
/// exposing the wire value through diagnostics.
#[derive(Clone, PartialEq, Eq)]
pub enum MemoryProposalStateDto {
    Suggested,
    Accepted,
    Rejected,
    Superseded,
    Unknown(String),
}

impl MemoryProposalStateDto {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Suggested => "suggested",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
            Self::Superseded => "superseded",
            Self::Unknown(value) => value,
        }
    }
}

impl fmt::Debug for MemoryProposalStateDto {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Suggested => "suggested",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
            Self::Superseded => "superseded",
            Self::Unknown(_) => "unknown",
        };
        formatter
            .debug_tuple("MemoryProposalStateDto")
            .field(&label)
            .finish()
    }
}

impl fmt::Display for MemoryProposalStateDto {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Suggested => "suggested",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
            Self::Superseded => "superseded",
            Self::Unknown(_) => "unknown",
        })
    }
}

impl Serialize for MemoryProposalStateDto {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for MemoryProposalStateDto {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "suggested" => Self::Suggested,
            "accepted" => Self::Accepted,
            "rejected" => Self::Rejected,
            "superseded" => Self::Superseded,
            _ => Self::Unknown(value),
        })
    }
}

/// A memory proposal returned by a Host.
///
/// The content is available to callers when requested, but deliberately does
/// not appear in `Debug` or `Display` output.  This keeps accidental logs from
/// becoming a second memory store.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryProposalDto {
    pub id: Uuid,
    pub project_id: Uuid,
    #[serde(default)]
    pub task_id: Option<Uuid>,
    #[serde(default)]
    pub run_id: Option<Uuid>,
    pub bot_id: Uuid,
    pub summary: String,
    #[serde(default)]
    pub content: Option<String>,
    pub content_hash: String,
    #[serde(default)]
    pub source_start: Option<i64>,
    #[serde(default)]
    pub source_end: Option<i64>,
    #[serde(default)]
    pub source_marker: Option<String>,
    pub state: MemoryProposalStateDto,
    pub request_id: Uuid,
    pub version: i64,
    pub created_at: String,
    pub updated_at: String,
}

impl fmt::Debug for MemoryProposalDto {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MemoryProposalDto")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("task_id", &self.task_id)
            .field("run_id", &self.run_id)
            .field("bot_id", &self.bot_id)
            .field("state", &self.state)
            .field("request_id", &self.request_id)
            .field("version", &self.version)
            .field("created_at", &self.created_at)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

impl fmt::Display for MemoryProposalDto {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "memory proposal {} ({}, version {})",
            self.id, self.state, self.version
        )
    }
}

/// The response returned by create, get, and lifecycle transition endpoints.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryProposalResponseDto {
    pub protocol: u32,
    pub operation_id: Uuid,
    pub request_id: Uuid,
    pub proposal: MemoryProposalDto,
    #[serde(default)]
    pub actor_id: Option<Uuid>,
}

impl fmt::Debug for MemoryProposalResponseDto {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MemoryProposalResponseDto")
            .field("protocol", &self.protocol)
            .field("operation_id", &self.operation_id)
            .field("request_id", &self.request_id)
            .field("actor_id", &self.actor_id)
            .field("proposal", &self.proposal)
            .finish()
    }
}

impl fmt::Display for MemoryProposalResponseDto {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.proposal)
    }
}

/// The response returned by the project-scoped list endpoint.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryProposalListResponseDto {
    pub protocol: u32,
    pub project_id: Uuid,
    #[serde(default)]
    pub proposals: Vec<MemoryProposalDto>,
}

impl fmt::Debug for MemoryProposalListResponseDto {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MemoryProposalListResponseDto")
            .field("protocol", &self.protocol)
            .field("project_id", &self.project_id)
            .field("proposal_count", &self.proposals.len())
            .finish()
    }
}

impl fmt::Display for MemoryProposalListResponseDto {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "memory proposals for {} ({})",
            self.project_id,
            self.proposals.len()
        )
    }
}

/// Optional source metadata accepted by memory proposal creation.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct MemoryProposalCreateRequest {
    pub protocol: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    pub request_id: Uuid,
    pub bot_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<Uuid>,
    pub summary: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_start: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_end: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_marker: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor_id: Option<Uuid>,
}

impl Default for MemoryProposalCreateRequest {
    fn default() -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
            id: None,
            request_id: Uuid::nil(),
            bot_id: Uuid::nil(),
            task_id: None,
            run_id: None,
            summary: String::new(),
            content: String::new(),
            source_start: None,
            source_end: None,
            source_marker: None,
            actor_id: None,
        }
    }
}

impl fmt::Debug for MemoryProposalCreateRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MemoryProposalCreateRequest")
            .field("protocol", &self.protocol)
            .field("id", &self.id)
            .field("request_id", &self.request_id)
            .field("bot_id", &self.bot_id)
            .field("task_id", &self.task_id)
            .field("run_id", &self.run_id)
            .field("actor_id", &self.actor_id)
            .field("summary_present", &!self.summary.is_empty())
            .field("content_present", &!self.content.is_empty())
            .finish()
    }
}

impl fmt::Display for MemoryProposalCreateRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "memory proposal request {}", self.request_id)
    }
}

/// Wire request shared by accept, reject, and supersede.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub(crate) struct MemoryProposalTransitionRequest {
    pub(crate) protocol: u32,
    pub(crate) request_id: Uuid,
    pub(crate) expected_version: i64,
    pub(crate) actor_id: Uuid,
}

impl fmt::Debug for MemoryProposalTransitionRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MemoryProposalTransitionRequest")
            .field("protocol", &self.protocol)
            .field("request_id", &self.request_id)
            .field("expected_version", &self.expected_version)
            .field("actor_id", &self.actor_id)
            .finish()
    }
}

/// Alias retained for callers that prefer the status terminology used by the
/// HTTP query parameter.
pub type MemoryProposalStatusDto = MemoryProposalStateDto;
pub type MemoryProposal = MemoryProposalDto;
pub type MemoryProposalResponse = MemoryProposalResponseDto;
pub type MemoryProposalListResponse = MemoryProposalListResponseDto;
pub type CreateMemoryProposalRequest = MemoryProposalCreateRequest;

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
    #[serde(default)]
    pub operation_id: Option<Uuid>,
    #[serde(default)]
    pub causation_id: Option<Uuid>,
    #[serde(default)]
    pub correlation_id: Option<Uuid>,
    #[serde(default)]
    pub host_id: Option<Uuid>,
    #[serde(default)]
    pub accepted_at: Option<String>,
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
    #[serde(default)]
    pub operation_id: Option<Uuid>,
    #[serde(default)]
    pub causation_id: Option<Uuid>,
    #[serde(default)]
    pub correlation_id: Option<Uuid>,
    #[serde(default)]
    pub host_id: Option<Uuid>,
    #[serde(default)]
    pub accepted_at: Option<String>,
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
    #[error("remote reconnect attempt limit is invalid")]
    InvalidReconnectAttempts,
    #[error("remote event reconnect exceeded the page limit")]
    ReconnectPageLimit,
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
    #[error("memory proposal version is invalid")]
    InvalidMemoryProposalVersion,
    #[error("memory proposal source range is invalid")]
    InvalidMemoryProposalSourceRange,
}

impl RemoteError {
    /// Return the HTTP status without exposing a response body or request
    /// details in diagnostics.
    pub fn http_status(&self) -> Option<StatusCode> {
        match self {
            Self::HttpStatus(status) => Some(*status),
            _ => None,
        }
    }

    /// Authentication and authorization failures are terminal for a reconnect
    /// attempt.  Retrying with the same credential cannot repair either one.
    pub fn is_authentication_error(&self) -> bool {
        matches!(
            self.http_status(),
            Some(status) if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN
        )
    }

    /// Transport failures and explicitly transient HTTP statuses may be
    /// retried.  Auth, redirect, protocol, and validation failures are not.
    pub fn is_retryable_reconnect_error(&self) -> bool {
        match self {
            Self::Transport => true,
            Self::HttpStatus(status) => {
                status.is_server_error()
                    || matches!(
                        *status,
                        StatusCode::REQUEST_TIMEOUT
                            | StatusCode::TOO_EARLY
                            | StatusCode::TOO_MANY_REQUESTS
                    )
            }
            _ => false,
        }
    }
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
    pub snapshot_reason: Option<String>,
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
            .field("snapshot_reason", &self.snapshot_reason)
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
            snapshot_reason: None,
            extra: Map::new(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct CommandResponseDto {
    pub request_id: Uuid,
    pub command: String,
    pub accepted: bool,
    pub result: Value,
    pub operation_id: Option<Uuid>,
    pub causation_id: Option<Uuid>,
    pub correlation_id: Option<Uuid>,
    pub host_id: Option<Uuid>,
    pub accepted_at: Option<String>,
}
impl Default for CommandResponseDto {
    fn default() -> Self {
        Self {
            request_id: Uuid::nil(),
            command: String::new(),
            accepted: false,
            result: Value::Null,
            operation_id: None,
            causation_id: None,
            correlation_id: None,
            host_id: None,
            accepted_at: None,
        }
    }
}
#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct EventEnvelopeDto {
    pub r#type: String,
    pub protocol: u32,
    pub event: Value,
    pub operation_id: Option<Uuid>,
    pub causation_id: Option<Uuid>,
    pub correlation_id: Option<Uuid>,
    pub host_id: Option<Uuid>,
}
impl Default for EventEnvelopeDto {
    fn default() -> Self {
        Self {
            r#type: String::new(),
            protocol: PROTOCOL_VERSION,
            event: Value::Null,
            operation_id: None,
            causation_id: None,
            correlation_id: None,
            host_id: None,
        }
    }
}

impl fmt::Debug for CommandResponseDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandResponseDto")
            .field("request_id", &self.request_id)
            .field("command", &self.command)
            .field("accepted", &self.accepted)
            .field("operation_id", &self.operation_id)
            .field("causation_id", &self.causation_id)
            .field("correlation_id", &self.correlation_id)
            .field("host_id", &self.host_id)
            .field("accepted_at", &self.accepted_at)
            .finish()
    }
}
impl fmt::Debug for EventEnvelopeDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventEnvelopeDto")
            .field("type", &self.r#type)
            .field("protocol", &self.protocol)
            .field("operation_id", &self.operation_id)
            .field("causation_id", &self.causation_id)
            .field("correlation_id", &self.correlation_id)
            .field("host_id", &self.host_id)
            .finish()
    }
}

#[cfg(test)]
mod correlation_tests {
    use super::*;
    #[test]
    fn legacy_and_unknown_fields_decode() {
        let legacy: CommandResponseDto = serde_json::from_value(serde_json::json!({"request_id":"00000000-0000-0000-0000-000000000001","command":"run","accepted":true,"result":{"token":"secret"}})).unwrap();
        assert!(legacy.operation_id.is_none());
        let envelope: EventEnvelopeDto = serde_json::from_value(serde_json::json!({"type":"task.updated","protocol":1,"event":{"path":"private"},"future":"ignored"})).unwrap();
        assert_eq!(envelope.protocol, 1);
        for field in ["type", "protocol", "event"] {
            let mut value = serde_json::json!({"type":"task.updated","protocol":1,"event":{}});
            value.as_object_mut().unwrap().remove(field);
            assert!(
                serde_json::from_value::<EventEnvelopeDto>(value).is_err(),
                "missing {field}"
            );
        }
        let mut missing_request =
            serde_json::json!({"command":"run","accepted":true,"result":null});
        assert!(serde_json::from_value::<CommandResponseDto>(missing_request.take()).is_err());
    }
    #[test]
    fn debug_redacts_payload_values() {
        let response: CommandResponseDto = serde_json::from_value(serde_json::json!({"request_id":"00000000-0000-0000-0000-000000000001","command":"run","accepted":true,"result":{"token":"secret","prompt":"hidden"}})).unwrap();
        let debug = format!("{response:?}");
        assert!(!debug.contains("secret"));
        assert!(!debug.contains("hidden"));
    }
}
