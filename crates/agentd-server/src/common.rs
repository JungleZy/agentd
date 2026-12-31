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

pub(crate) fn create_terminal_operation(
    database: &Database,
    request_id: Uuid,
    run: &agentd_domain::BotRun,
    intent: serde_json::Value,
) -> Result<agentd_storage::OperationRecord, ApiError> {
    database
        .create_or_get_operation_scoped(
            request_id,
            "terminal.attach",
            intent,
            Some(run.project_id),
            Some(run.task_id),
            Some(run.id),
        )
        .map_err(public_storage_error)
}

pub(crate) fn operation_receipt(operation: &agentd_storage::OperationRecord) -> serde_json::Value {
    json!({
        "operation_id": operation.id,
        "request_id": operation.request_id,
        "status": operation.status,
        "attempt": operation.attempt,
        "version": operation.version,
        "error_code": operation.error_code,
    })
}

/// Keep operation-backed endpoints from accidentally exposing SQLite details,
/// host paths, or request identifiers when an optimistic transition loses a
/// race.  The storage error itself remains available to server logs, while the
/// HTTP contract stays stable across database and platform implementations.
pub(crate) fn public_storage_error(error: StorageError) -> ApiError {
    match error {
        StorageError::VersionConflict { .. } => {
            ApiError::Conflict("resource version changed".to_string())
        }
        StorageError::OperationRequestConflict { .. } => {
            ApiError::Conflict("request ID is already used for another operation scope".to_string())
        }
        StorageError::InvalidOperationTransition => {
            ApiError::Conflict("operation state changed; retry with a new request ID".to_string())
        }
        StorageError::InvalidOperationIntent | StorageError::OperationIntentTooLarge { .. } => {
            ApiError::BadRequest("invalid operation intent".to_string())
        }
        other => ApiError::Storage(other),
    }
}

/// Return a bounded, redacted operation response.  External references are
/// intentionally omitted because they may contain an absolute path or a
/// provider-specific value.  The normalized error code is safe to expose.
pub(crate) fn operation_status_response(
    operation: &agentd_storage::OperationRecord,
    accepted: bool,
) -> serde_json::Value {
    json!({
        "operation": operation_receipt(operation),
        "operation_id": operation.id,
        "request_id": operation.request_id,
        "status": operation.status,
        "accepted": accepted,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_receipt_redacts_external_reference() {
        let database = Database::open_in_memory().expect("database opens");
        let operation = database
            .create_or_get_operation(
                Uuid::new_v4(),
                "worktree.create",
                json!({"path": "/private/worktree"}),
            )
            .expect("operation creates");
        let claimed = database
            .claim_operation(operation.id, operation.version)
            .expect("operation claims");
        let settled = database
            .succeed_operation(claimed.id, claimed.version, "/private/worktree")
            .expect("operation settles");
        let receipt = operation_receipt(&settled);
        assert!(receipt.get("external_ref").is_none());
        assert_eq!(receipt["status"], "succeeded");
    }

    #[test]
    fn storage_conflicts_have_stable_redacted_diagnostics() {
        let error = public_storage_error(StorageError::VersionConflict {
            kind: "worktree",
            id: "/private/worktree".to_string(),
            expected: 3,
            actual: 4,
        });
        assert_eq!(error.to_string(), "conflict: resource version changed");
        assert!(!error.to_string().contains("/private/worktree"));
    }
}
