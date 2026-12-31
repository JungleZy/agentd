use super::*;
use agentd_domain::{HostId, ProjectId, RunId, TaskId};
use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;
use uuid::Uuid;

/// Maximum serialized size of an operation intent.
///
/// Intents are persisted before an external side effect is started. Keeping a
/// bounded document prevents a command from turning the operation journal into
/// an unbounded request body store.
pub const MAX_OPERATION_INTENT_BYTES: usize = 64 * 1024;

/// Stable identifier for a persisted operation intent.
pub type OperationId = Uuid;

/// Lifecycle state for a persisted operation intent.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OperationStatus {
    #[default]
    Pending,
    Running,
    Succeeded,
    Failed,
    NeedsReconcile,
}

/// The durable intent and its execution state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OperationRecord {
    pub id: OperationId,
    pub request_id: Uuid,
    pub host_id: HostId,
    pub project_id: Option<ProjectId>,
    pub task_id: Option<TaskId>,
    pub run_id: Option<RunId>,
    pub kind: String,
    pub phase: String,
    pub intent_json: String,
    pub external_ref: Option<String>,
    pub attempt: i64,
    pub status: OperationStatus,
    pub error_code: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_heartbeat: Option<DateTime<Utc>>,
    pub version: i64,
}

/// Values accepted by the status methods for an optional external reference.
///
/// The implementations make the small storage API convenient for callers that
/// have either an owned reference, a borrowed string, or no reference.
pub trait IntoOperationExternalRef {
    fn into_operation_external_ref(self) -> Option<String>;
}

impl IntoOperationExternalRef for String {
    fn into_operation_external_ref(self) -> Option<String> {
        Some(self)
    }
}

impl IntoOperationExternalRef for &str {
    fn into_operation_external_ref(self) -> Option<String> {
        Some(self.to_string())
    }
}

impl IntoOperationExternalRef for Option<String> {
    fn into_operation_external_ref(self) -> Option<String> {
        self
    }
}

impl IntoOperationExternalRef for Option<&str> {
    fn into_operation_external_ref(self) -> Option<String> {
        self.map(str::to_string)
    }
}

impl IntoOperationExternalRef for () {
    fn into_operation_external_ref(self) -> Option<String> {
        None
    }
}

/// Values accepted by `fail_operation` and `needs_reconcile_operation`.
pub trait IntoOperationErrorCode {
    fn into_operation_error_code(self) -> Option<String>;
}

impl IntoOperationErrorCode for String {
    fn into_operation_error_code(self) -> Option<String> {
        Some(self)
    }
}

impl IntoOperationErrorCode for &str {
    fn into_operation_error_code(self) -> Option<String> {
        Some(self.to_string())
    }
}

impl IntoOperationErrorCode for Option<String> {
    fn into_operation_error_code(self) -> Option<String> {
        self
    }
}

impl IntoOperationErrorCode for Option<&str> {
    fn into_operation_error_code(self) -> Option<String> {
        self.map(str::to_string)
    }
}

impl IntoOperationErrorCode for () {
    fn into_operation_error_code(self) -> Option<String> {
        None
    }
}

impl Database {
    /// Persist an operation intent, or return the original row for a repeated
    /// request ID. Reuse is idempotent only when the operation kind and scope
    /// match the original request.
    pub fn create_or_get_operation<T: Serialize>(
        &self,
        request_id: Uuid,
        kind: impl Into<String>,
        intent: T,
    ) -> Result<OperationRecord, StorageError> {
        self.create_or_get_operation_scoped(request_id, kind, intent, None, None, None)
    }

    /// Explicit alias for code that names the persisted object before the
    /// create-or-get operation.
    pub fn operation_create_or_get<T: Serialize>(
        &self,
        request_id: Uuid,
        kind: impl Into<String>,
        intent: T,
    ) -> Result<OperationRecord, StorageError> {
        self.create_or_get_operation(request_id, kind, intent)
    }

    /// Variant of [`Database::create_or_get_operation`] that records the
    /// optional project, task, and run scope on the operation.
    pub fn create_or_get_operation_scoped<T: Serialize>(
        &self,
        request_id: Uuid,
        kind: impl Into<String>,
        intent: T,
        project_id: Option<ProjectId>,
        task_id: Option<TaskId>,
        run_id: Option<RunId>,
    ) -> Result<OperationRecord, StorageError> {
        let kind = kind.into();
        let mut connection = self.lock();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = transaction
            .query_row(
                operation_select_sql("request_id"),
                [request_id.to_string()],
                map_operation,
            )
            .optional()?
        {
            if existing.kind != kind
                || existing.project_id != project_id
                || existing.task_id != task_id
                || existing.run_id != run_id
            {
                return Err(StorageError::OperationRequestConflict { request_id });
            }
            transaction.commit()?;
            drop(connection);
            return Ok(existing);
        }

        validate_operation_kind(&kind)?;
        let intent_json = serialize_operation_intent(intent)?;
        let host_id = transaction
            .query_row("SELECT id FROM host_meta LIMIT 1", [], |row| {
                parse_operation_uuid(row.get::<_, String>(0)?)
            })
            .map_err(StorageError::from)?;
        let now = Utc::now();
        let operation_id = Uuid::new_v4();
        let inserted = transaction.execute(
            "INSERT INTO operations
                (id, request_id, host_id, project_id, task_id, run_id, kind, phase,
                 intent_json, external_ref, attempt, status, error_code, created_at,
                 updated_at, last_heartbeat, version)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                     ?14, ?15, ?16, ?17)
             ON CONFLICT(request_id) DO NOTHING",
            params![
                operation_id.to_string(),
                request_id.to_string(),
                host_id.to_string(),
                project_id.map(|id| id.to_string()),
                task_id.map(|id| id.to_string()),
                run_id.map(|id| id.to_string()),
                &kind,
                "intent",
                &intent_json,
                Option::<String>::None,
                0_i64,
                encode_operation_status(OperationStatus::Pending),
                Option::<String>::None,
                now.to_rfc3339(),
                now.to_rfc3339(),
                Option::<String>::None,
                1_i64,
            ],
        )?;
        let operation = transaction
            .query_row(
                operation_select_sql("request_id"),
                [request_id.to_string()],
                map_operation,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound {
                kind: "operation",
                id: request_id.to_string(),
            })?;

        if inserted == 1 {
            append_operation_event(&transaction, "operation.created", &operation, now)?;
        }
        transaction.commit()?;
        drop(connection);
        if inserted == 1 {
            self.notify_events();
        }
        Ok(operation)
    }

    /// Accept a JSON document represented as text. This is useful at protocol
    /// boundaries where decoding into `serde_json::Value` has not happened yet.
    pub fn create_or_get_operation_json(
        &self,
        request_id: Uuid,
        kind: impl Into<String>,
        intent_json: &str,
    ) -> Result<OperationRecord, StorageError> {
        let intent = serde_json::from_str::<Value>(intent_json)
            .map_err(|_| StorageError::InvalidOperationIntent)?;
        self.create_or_get_operation(request_id, kind, intent)
    }

    /// Return an operation by its stable operation ID.
    pub fn get_operation(
        &self,
        operation_id: OperationId,
    ) -> Result<Option<OperationRecord>, StorageError> {
        let connection = self.lock();
        connection
            .query_row(
                operation_select_sql("id"),
                [operation_id.to_string()],
                map_operation,
            )
            .optional()
            .map_err(StorageError::from)
    }

    /// Return an operation by the request ID supplied by the caller.
    pub fn get_operation_by_request_id(
        &self,
        request_id: Uuid,
    ) -> Result<Option<OperationRecord>, StorageError> {
        let connection = self.lock();
        connection
            .query_row(
                operation_select_sql("request_id"),
                [request_id.to_string()],
                map_operation,
            )
            .optional()
            .map_err(StorageError::from)
    }

    /// Alias kept explicit for callers that use query terminology.
    pub fn find_operation_by_request_id(
        &self,
        request_id: Uuid,
    ) -> Result<Option<OperationRecord>, StorageError> {
        self.get_operation_by_request_id(request_id)
    }

    pub fn operation_by_request_id(
        &self,
        request_id: Uuid,
    ) -> Result<Option<OperationRecord>, StorageError> {
        self.get_operation_by_request_id(request_id)
    }

    /// Claim a pending or retryable operation for execution.
    pub fn claim_operation(
        &self,
        operation_id: OperationId,
        expected_version: i64,
    ) -> Result<OperationRecord, StorageError> {
        let now = Utc::now();
        let mut connection = self.lock();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = transaction.execute(
            "UPDATE operations
             SET status = ?1, phase = ?2, attempt = attempt + 1,
                 error_code = NULL, updated_at = ?3, last_heartbeat = ?3,
                 version = version + 1
             WHERE id = ?4 AND version = ?5
               AND status IN ('pending', 'failed', 'needs_reconcile')",
            params![
                encode_operation_status(OperationStatus::Running),
                "execute",
                now.to_rfc3339(),
                operation_id.to_string(),
                expected_version,
            ],
        )?;
        let operation = operation_after_conditional_update(
            &transaction,
            operation_id,
            expected_version,
            changed,
        )?;
        if changed == 1 {
            append_operation_event(&transaction, "operation.claimed", &operation, now)?;
        }
        transaction.commit()?;
        drop(connection);
        if changed == 1 {
            self.notify_events();
        }
        Ok(operation)
    }

    pub fn claim(
        &self,
        operation_id: OperationId,
        expected_version: i64,
    ) -> Result<OperationRecord, StorageError> {
        self.claim_operation(operation_id, expected_version)
    }

    /// Mark a running operation successful using an optimistic version check.
    pub fn succeed_operation<R: IntoOperationExternalRef>(
        &self,
        operation_id: OperationId,
        expected_version: i64,
        external_ref: R,
    ) -> Result<OperationRecord, StorageError> {
        let external_ref = external_ref.into_operation_external_ref();
        self.update_operation_terminal(
            operation_id,
            expected_version,
            OperationStatus::Succeeded,
            external_ref,
            None,
        )
    }

    /// Convenience form for a successful operation with no external reference.
    pub fn succeed_operation_without_ref(
        &self,
        operation_id: OperationId,
        expected_version: i64,
    ) -> Result<OperationRecord, StorageError> {
        self.succeed_operation(operation_id, expected_version, ())
    }

    pub fn succeed<R: IntoOperationExternalRef>(
        &self,
        operation_id: OperationId,
        expected_version: i64,
        external_ref: R,
    ) -> Result<OperationRecord, StorageError> {
        self.succeed_operation(operation_id, expected_version, external_ref)
    }

    /// Mark a running operation failed. Error codes are normalized to a short,
    /// machine-readable value so path-like diagnostics and tokens do not become
    /// part of the operation event stream.
    pub fn fail_operation<E: IntoOperationErrorCode>(
        &self,
        operation_id: OperationId,
        expected_version: i64,
        error_code: E,
    ) -> Result<OperationRecord, StorageError> {
        let error_code = normalize_operation_code(error_code.into_operation_error_code());
        self.update_operation_terminal(
            operation_id,
            expected_version,
            OperationStatus::Failed,
            None,
            error_code,
        )
    }

    pub fn fail<E: IntoOperationErrorCode>(
        &self,
        operation_id: OperationId,
        expected_version: i64,
        error_code: E,
    ) -> Result<OperationRecord, StorageError> {
        self.fail_operation(operation_id, expected_version, error_code)
    }

    /// Move a running operation to reconciliation-required state.
    pub fn needs_reconcile_operation<E: IntoOperationErrorCode>(
        &self,
        operation_id: OperationId,
        expected_version: i64,
        error_code: E,
    ) -> Result<OperationRecord, StorageError> {
        let error_code = normalize_operation_code(error_code.into_operation_error_code());
        self.update_operation_terminal(
            operation_id,
            expected_version,
            OperationStatus::NeedsReconcile,
            None,
            error_code,
        )
    }

    pub fn fail_without_code(
        &self,
        operation_id: OperationId,
        expected_version: i64,
    ) -> Result<OperationRecord, StorageError> {
        self.fail_operation(operation_id, expected_version, ())
    }

    pub fn needs_reconcile_without_code(
        &self,
        operation_id: OperationId,
        expected_version: i64,
    ) -> Result<OperationRecord, StorageError> {
        self.needs_reconcile_operation(operation_id, expected_version, ())
    }

    pub fn needs_reconcile<E: IntoOperationErrorCode>(
        &self,
        operation_id: OperationId,
        expected_version: i64,
        error_code: E,
    ) -> Result<OperationRecord, StorageError> {
        self.needs_reconcile_operation(operation_id, expected_version, error_code)
    }

    /// Name matching the state transition language used by callers.
    pub fn mark_operation_needs_reconcile<E: IntoOperationErrorCode>(
        &self,
        operation_id: OperationId,
        expected_version: i64,
        error_code: E,
    ) -> Result<OperationRecord, StorageError> {
        self.needs_reconcile_operation(operation_id, expected_version, error_code)
    }

    /// Claim by request ID after reading the current version atomically enough
    /// for the optimistic update to reject a concurrent claimant.
    pub fn claim_operation_by_request_id(
        &self,
        request_id: Uuid,
        expected_version: i64,
    ) -> Result<OperationRecord, StorageError> {
        let operation = self
            .get_operation_by_request_id(request_id)?
            .ok_or_else(|| StorageError::NotFound {
                kind: "operation",
                id: request_id.to_string(),
            })?;
        self.claim_operation(operation.id, expected_version)
    }

    pub fn succeed_operation_by_request_id<R: IntoOperationExternalRef>(
        &self,
        request_id: Uuid,
        expected_version: i64,
        external_ref: R,
    ) -> Result<OperationRecord, StorageError> {
        let operation = self
            .get_operation_by_request_id(request_id)?
            .ok_or_else(|| StorageError::NotFound {
                kind: "operation",
                id: request_id.to_string(),
            })?;
        self.succeed_operation(operation.id, expected_version, external_ref)
    }

    pub fn fail_operation_by_request_id<E: IntoOperationErrorCode>(
        &self,
        request_id: Uuid,
        expected_version: i64,
        error_code: E,
    ) -> Result<OperationRecord, StorageError> {
        let operation = self
            .get_operation_by_request_id(request_id)?
            .ok_or_else(|| StorageError::NotFound {
                kind: "operation",
                id: request_id.to_string(),
            })?;
        self.fail_operation(operation.id, expected_version, error_code)
    }

    pub fn needs_reconcile_operation_by_request_id<E: IntoOperationErrorCode>(
        &self,
        request_id: Uuid,
        expected_version: i64,
        error_code: E,
    ) -> Result<OperationRecord, StorageError> {
        let operation = self
            .get_operation_by_request_id(request_id)?
            .ok_or_else(|| StorageError::NotFound {
                kind: "operation",
                id: request_id.to_string(),
            })?;
        self.needs_reconcile_operation(operation.id, expected_version, error_code)
    }

    fn update_operation_terminal(
        &self,
        operation_id: OperationId,
        expected_version: i64,
        status: OperationStatus,
        external_ref: Option<String>,
        error_code: Option<String>,
    ) -> Result<OperationRecord, StorageError> {
        let now = Utc::now();
        let mut connection = self.lock();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = transaction.execute(
            "UPDATE operations
             SET status = ?1, phase = ?2, external_ref = ?3, error_code = ?4,
                 updated_at = ?5, last_heartbeat = NULL, version = version + 1
             WHERE id = ?6 AND version = ?7 AND status = 'running'",
            params![
                encode_operation_status(status),
                match status {
                    OperationStatus::Succeeded => "completed",
                    OperationStatus::Failed => "failed",
                    OperationStatus::NeedsReconcile => "reconcile",
                    _ => "execute",
                },
                external_ref,
                error_code,
                now.to_rfc3339(),
                operation_id.to_string(),
                expected_version,
            ],
        )?;
        let operation = operation_after_conditional_update(
            &transaction,
            operation_id,
            expected_version,
            changed,
        )?;
        if changed == 1 {
            let event_name = match status {
                OperationStatus::Succeeded => "operation.succeeded",
                OperationStatus::Failed => "operation.failed",
                OperationStatus::NeedsReconcile => "operation.needs_reconcile",
                _ => "operation.updated",
            };
            append_operation_event(&transaction, event_name, &operation, now)?;
        }
        transaction.commit()?;
        drop(connection);
        if changed == 1 {
            self.notify_events();
        }
        Ok(operation)
    }
}

fn serialize_operation_intent<T: Serialize>(intent: T) -> Result<String, StorageError> {
    let value = serde_json::to_value(intent).map_err(|_| StorageError::InvalidOperationIntent)?;
    // Accept both a decoded JSON value and a raw JSON string from protocol
    // adapters. A normal JSON string remains a string when it is not itself a
    // valid document.
    let value = match value {
        Value::String(raw) => serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw)),
        value => value,
    };
    validate_operation_intent_value(&value)?;
    let intent_json =
        serde_json::to_string(&value).map_err(|_| StorageError::InvalidOperationIntent)?;
    if intent_json.len() > MAX_OPERATION_INTENT_BYTES {
        return Err(StorageError::OperationIntentTooLarge {
            max_bytes: MAX_OPERATION_INTENT_BYTES,
        });
    }
    Ok(intent_json)
}

fn validate_operation_intent_value(value: &Value) -> Result<(), StorageError> {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
        Value::String(value) => {
            if value.chars().any(char::is_control) {
                Err(StorageError::InvalidOperationIntent)
            } else {
                Ok(())
            }
        }
        Value::Array(values) => values.iter().try_for_each(validate_operation_intent_value),
        Value::Object(values) => {
            for (key, value) in values {
                if key.chars().any(char::is_control) || is_secret_like_key(key) {
                    return Err(StorageError::InvalidOperationIntent);
                }
                validate_operation_intent_value(value)?;
            }
            Ok(())
        }
    }
}

fn validate_operation_kind(kind: &str) -> Result<(), StorageError> {
    if kind.is_empty()
        || kind.len() > 128
        || !kind
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-/".contains(&byte))
    {
        return Err(StorageError::InvalidOperationIntent);
    }
    Ok(())
}

fn is_secret_like_key(key: &str) -> bool {
    let normalized = key.to_ascii_lowercase().replace(['-', ' '], "_");
    [
        "token",
        "secret",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "access_key",
        "private_key",
        "client_secret",
        "authorization",
        "credential",
        "cookie",
        "bearer",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

fn normalize_operation_code(code: Option<String>) -> Option<String> {
    let code = code?;
    if code.is_empty()
        || code.len() > 128
        || !code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    {
        return Some("operation_failed".to_string());
    }
    Some(code)
}

fn operation_select_sql(column: &str) -> &'static str {
    match column {
        "id" => {
            "SELECT id, request_id, host_id, project_id, task_id, run_id, kind, phase,
                    intent_json, external_ref, attempt, status, error_code, created_at,
                    updated_at, last_heartbeat, version FROM operations WHERE id = ?1"
        }
        "request_id" => {
            "SELECT id, request_id, host_id, project_id, task_id, run_id, kind, phase,
                    intent_json, external_ref, attempt, status, error_code, created_at,
                    updated_at, last_heartbeat, version FROM operations WHERE request_id = ?1"
        }
        _ => unreachable!("operation select column is fixed by callers"),
    }
}

fn operation_after_conditional_update(
    transaction: &Transaction<'_>,
    operation_id: OperationId,
    expected_version: i64,
    changed: usize,
) -> Result<OperationRecord, StorageError> {
    let operation = transaction
        .query_row(
            operation_select_sql("id"),
            [operation_id.to_string()],
            map_operation,
        )
        .optional()?
        .ok_or_else(|| StorageError::NotFound {
            kind: "operation",
            id: operation_id.to_string(),
        })?;
    if changed == 0 {
        if operation.version != expected_version {
            return Err(StorageError::VersionConflict {
                kind: "operation",
                id: operation_id.to_string(),
                expected: expected_version,
                actual: operation.version,
            });
        }
        return Err(StorageError::InvalidOperationTransition);
    }
    Ok(operation)
}

fn append_operation_event(
    transaction: &Transaction<'_>,
    name: &str,
    operation: &OperationRecord,
    occurred_at: DateTime<Utc>,
) -> Result<(), StorageError> {
    // Keep intent, external references, and diagnostics out of the event. They
    // may contain a path or provider credential, while this projection only
    // needs safe metadata to rebuild an operation status view.
    append_event_tx(
        transaction,
        name,
        "operation",
        operation.id.to_string(),
        serde_json::json!({
            "operation_id": operation.id,
            "request_id": operation.request_id,
            "status": encode_operation_status(operation.status),
            "attempt": operation.attempt,
            "version": operation.version,
        }),
        occurred_at,
    )
}

fn map_operation(row: &rusqlite::Row<'_>) -> rusqlite::Result<OperationRecord> {
    Ok(OperationRecord {
        id: parse_operation_uuid(row.get::<_, String>(0)?)?,
        request_id: parse_operation_uuid(row.get::<_, String>(1)?)?,
        host_id: parse_operation_uuid(row.get::<_, String>(2)?)?,
        project_id: row
            .get::<_, Option<String>>(3)?
            .map(parse_operation_uuid)
            .transpose()?,
        task_id: row
            .get::<_, Option<String>>(4)?
            .map(parse_operation_uuid)
            .transpose()?,
        run_id: row
            .get::<_, Option<String>>(5)?
            .map(parse_operation_uuid)
            .transpose()?,
        kind: row.get(6)?,
        phase: row.get(7)?,
        intent_json: row.get(8)?,
        external_ref: row.get(9)?,
        attempt: row.get(10)?,
        status: decode_operation_status(row.get::<_, String>(11)?)?,
        error_code: row.get(12)?,
        created_at: parse_operation_time(row.get::<_, String>(13)?)?,
        updated_at: parse_operation_time(row.get::<_, String>(14)?)?,
        last_heartbeat: row
            .get::<_, Option<String>>(15)?
            .map(parse_operation_time)
            .transpose()?,
        version: row.get(16)?,
    })
}

fn parse_operation_uuid(value: String) -> rusqlite::Result<Uuid> {
    Uuid::parse_str(&value).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            value.len(),
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

fn parse_operation_time(value: String) -> rusqlite::Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(&value)
        .map(|value| value.with_timezone(&Utc))
        .map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                value.len(),
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })
}

fn encode_operation_status(status: OperationStatus) -> &'static str {
    match status {
        OperationStatus::Pending => "pending",
        OperationStatus::Running => "running",
        OperationStatus::Succeeded => "succeeded",
        OperationStatus::Failed => "failed",
        OperationStatus::NeedsReconcile => "needs_reconcile",
    }
}

fn decode_operation_status(value: String) -> rusqlite::Result<OperationStatus> {
    match value.as_str() {
        "pending" => Ok(OperationStatus::Pending),
        "running" => Ok(OperationStatus::Running),
        "succeeded" => Ok(OperationStatus::Succeeded),
        "failed" => Ok(OperationStatus::Failed),
        "needs_reconcile" => Ok(OperationStatus::NeedsReconcile),
        _ => Err(rusqlite::Error::FromSqlConversionFailure(
            value.len(),
            rusqlite::types::Type::Text,
            fmt::Error.into(),
        )),
    }
}
