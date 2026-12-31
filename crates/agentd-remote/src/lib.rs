use url::Url;
use uuid::Uuid;

mod client;
mod helpers;
mod types;

pub(crate) use helpers::{
    api_url, bot_memory_note_url, build_http_client, checked_response, parse_invitation,
    project_file_url, sha256_hex, validate_after, validate_artifact_kind, validate_base_url,
    validate_relative_path, websocket_url,
};
pub use types::{
    AgentLaunchRequest, ArtifactUploadOptions, ConnectResponseDto, CreateMemoryProposalRequest,
    EventReplayPage, EventReplayReason, FileTransfer, HostCapabilityDto, HumanDecisionDto,
    HumanDecisionResponseDto, HumanDecisionStatusDto, HumanDecisionsResponseDto, MemoryProposal,
    MemoryProposalCreateRequest, MemoryProposalDto, MemoryProposalListResponse,
    MemoryProposalListResponseDto, MemoryProposalResponse, MemoryProposalResponseDto,
    MemoryProposalStateDto, MemoryProposalStatusDto, MessageDeliveriesResponseDto,
    MessageDeliveryDto, MessageDeliveryResponseDto, MessageDeliveryStatusDto, RemoteClient,
    RemoteClientMetadata, RemoteError, RemoteWebSocket, SecretEnvBinding, SnapshotResponseDto,
    StartAgentRequest,
};
pub(crate) use types::{
    ArtifactImportRequest, ConnectRequest, CreateArtifactUploadRequest, CreateMessageRequest,
    CreateRunMessageRequest, FileWriteRequest, PairRequest, PairResponse, API_PREFIX,
    MAX_ARTIFACT_BYTES, PROTOCOL_VERSION,
};

#[cfg(test)]
mod tests;
