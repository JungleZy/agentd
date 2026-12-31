use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use url::Url;
use uuid::Uuid;

pub(crate) const PROTOCOL_VERSION: u32 = 1;
pub(crate) const API_PREFIX: &str = "/api/v1";
pub(crate) const MAX_ARTIFACT_BYTES: usize = 32 * 1024 * 1024;

pub type RemoteWebSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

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
