use super::*;

/// Return the caller supplied idempotency key.  Run and terminal endpoints are
/// intentionally backward compatible with clients that predate request IDs,
/// so the key may be sent either in the JSON body or in an HTTP header.  The
/// fallback is deterministic for a run, which keeps recovery idempotent even
/// when an older client retries after a host restart.
pub(crate) fn request_id_from_headers(
    headers: &HeaderMap,
    supplied: Option<Uuid>,
    fallback: Uuid,
) -> Result<Uuid, ApiError> {
    if let Some(supplied) = supplied {
        return Ok(supplied);
    }
    for name in ["x-request-id", "idempotency-key"] {
        let Some(value) = headers.get(name) else {
            continue;
        };
        let value = value
            .to_str()
            .map_err(|_| ApiError::BadRequest("invalid request id".to_string()))?;
        return Uuid::parse_str(value)
            .map_err(|_| ApiError::BadRequest("invalid request id".to_string()));
    }
    Ok(fallback)
}

/// Derive a stable request ID for an operation owned by a run.  UUID v4 is the
/// only UUID feature enabled by the workspace, therefore this small derivation
/// avoids adding a dependency feature while still keeping recovery retries
/// stable across processes.
pub(crate) fn derived_request_id(seed: Uuid, purpose: &str) -> Uuid {
    let mut bytes = *seed.as_bytes();
    for (index, value) in purpose.as_bytes().iter().enumerate() {
        let slot = index % bytes.len();
        bytes[slot] ^= value.wrapping_add((index as u8).wrapping_mul(17));
    }
    bytes[0] ^= 0xa5;
    Uuid::from_bytes(bytes)
}

pub(crate) fn create_run_operation(
    database: &Database,
    request_id: Uuid,
    kind: &str,
    run: &agentd_domain::BotRun,
    intent: serde_json::Value,
) -> Result<agentd_storage::OperationRecord, ApiError> {
    database
        .create_or_get_operation_scoped(
            request_id,
            kind,
            intent,
            Some(run.project_id),
            Some(run.task_id),
            Some(run.id),
        )
        .map_err(ApiError::Storage)
}

pub(crate) fn operation_receipt(operation: &agentd_storage::OperationRecord) -> serde_json::Value {
    json!({
        "operation_id": operation.id,
        "request_id": operation.request_id,
        "status": operation.status,
        "attempt": operation.attempt,
        "version": operation.version,
    })
}

/// Process errors can contain operating-system paths or provider diagnostics.
/// API responses and operation events use this stable message instead.
pub(crate) fn run_process_failure() -> ApiError {
    ApiError::BadRequest("run process operation failed".to_string())
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct RunOutputResponse {
    pub(crate) process_id: ProcessId,
    pub(crate) status: ProcessStatus,
    pub(crate) chunks: Vec<OutputChunk>,
}

pub(crate) async fn send_socket_json<T: Serialize>(socket: &mut WebSocket, value: &T) -> bool {
    let Ok(text) = serde_json::to_string(value) else {
        return false;
    };
    socket.send(Message::Text(text.into())).await.is_ok()
}
