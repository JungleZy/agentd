use super::*;

pub(crate) fn safe_command_name(command: &str) -> &'static str {
    match command {
        "ping" => "ping",
        "snapshot" => "snapshot",
        "events.replay" => "events.replay",
        "project.schedule" => "project.schedule",
        "task.add_dependency" => "task.add_dependency",
        "task.assign" => "task.assign",
        "run.input" => "run.input",
        "run.stop" => "run.stop",
        _ => "unknown",
    }
}

fn command_operation_intent(request: &CommandRequest) -> serde_json::Value {
    // Keep the persisted intent bounded and free of command payload secrets.
    // The digest still makes a reused request ID with a different payload a
    // stable conflict instead of silently returning the first command result.
    let payload = serde_json::to_vec(&request.payload).unwrap_or_default();
    json!({
        "command": safe_command_name(&request.command),
        "command_digest": Sha256::digest(request.command.as_bytes()).to_vec(),
        "payload_digest": Sha256::digest(payload).to_vec(),
    })
}

fn command_operation_intent_matches(
    operation: &agentd_storage::OperationRecord,
    intent: &serde_json::Value,
) -> bool {
    serde_json::from_str::<serde_json::Value>(&operation.intent_json).ok() == Some(intent.clone())
}

pub(crate) async fn commands(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CommandRequest>,
) -> Result<Json<CommandResponse>, ApiError> {
    let required_scope = match request.command.as_str() {
        "run.input" | "run.stop" => "run:control",
        "project.schedule" | "task.add_dependency" | "task.assign" => "task:write",
        _ => "project:read",
    };
    authenticate(&headers, &state, required_scope)?;
    let command_name = safe_command_name(&request.command);
    let command_intent = command_operation_intent(&request);
    if let Some(receipt) = state.database.get_command_receipt(request.request_id)? {
        let response: CommandResponse = serde_json::from_value(receipt)
            .map_err(|_| ApiError::BadRequest("invalid command receipt".to_string()))?;
        if response.command != request.command {
            return Err(ApiError::Conflict(
                "request ID is already used for another command".to_string(),
            ));
        }
        if let Some(operation) = state
            .database
            .get_operation_by_request_id(request.request_id)?
        {
            let expected_kind = format!("command.{command_name}");
            if operation.kind != expected_kind
                || !command_operation_intent_matches(&operation, &command_intent)
            {
                return Err(ApiError::Conflict(
                    "request ID is already used for another command scope".to_string(),
                ));
            }
        }
        return Ok(Json(response));
    }
    // Persist the command intent before any external side effect. Repeated request
    // IDs reuse the durable operation and never execute the side effect twice.
    let operation = state
        .database
        .create_or_get_operation(
            request.request_id,
            format!("command.{command_name}"),
            command_intent.clone(),
        )
        .map_err(public_storage_error)?;
    if !command_operation_intent_matches(&operation, &command_intent) {
        return Err(ApiError::Conflict(
            "request ID is already used for another command scope".to_string(),
        ));
    }

    match operation.status {
        agentd_storage::OperationStatus::Succeeded => {
            // A successful operation normally has a full command receipt.  If
            // the host crashed after settling the operation but before writing
            // that receipt, return a deterministic operation receipt and never
            // execute the side effect again.
            if let Some(receipt) = state.database.get_command_receipt(request.request_id)? {
                let response = serde_json::from_value(receipt)
                    .map_err(|_| ApiError::BadRequest("invalid command receipt".to_string()))?;
                return Ok(Json(response));
            }
            let response = CommandResponse {
                request_id: request.request_id,
                command: request.command.clone(),
                accepted: true,
                result: operation_status_response(&operation, true),
            };
            state.database.replace_command_receipt(
                request.request_id,
                &serde_json::to_value(&response).map_err(StorageError::from)?,
            )?;
            Ok(Json(response))
        }
        agentd_storage::OperationStatus::Failed => {
            // Failed is terminal for this request ID.  Retrying with the same
            // key must return the original operation result instead of running
            // a second external side effect.
            let response = CommandResponse {
                request_id: request.request_id,
                command: request.command.clone(),
                accepted: true,
                result: operation_status_response(&operation, true),
            };
            if state
                .database
                .get_command_receipt(request.request_id)?
                .is_none()
            {
                state.database.replace_command_receipt(
                    request.request_id,
                    &serde_json::to_value(&response).map_err(StorageError::from)?,
                )?;
            }
            Ok(Json(response))
        }
        agentd_storage::OperationStatus::Running
        | agentd_storage::OperationStatus::NeedsReconcile => Ok(Json(CommandResponse {
            request_id: request.request_id,
            command: request.command.clone(),
            accepted: true,
            result: operation_status_response(&operation, true),
        })),
        agentd_storage::OperationStatus::Pending => {
            let operation = match state
                .database
                .claim_operation(operation.id, operation.version)
            {
                Ok(operation) => operation,
                Err(StorageError::VersionConflict { .. })
                | Err(StorageError::InvalidOperationTransition) => {
                    // A concurrent claimant owns the intent.  Read the latest
                    // state and acknowledge it without invoking the command.
                    state
                        .database
                        .get_operation(operation.id)?
                        .unwrap_or(operation)
                }
                Err(error) => return Err(public_storage_error(error)),
            };
            if operation.status != agentd_storage::OperationStatus::Running {
                return Ok(Json(CommandResponse {
                    request_id: request.request_id,
                    command: request.command.clone(),
                    accepted: true,
                    result: operation_status_response(&operation, true),
                }));
            }
            // Close the crash window between claiming the intent and settling
            // the external side effect. A retry now sees the same durable
            // receipt and cannot claim/spawn/execute the command again.
            let in_flight = CommandResponse {
                request_id: request.request_id,
                command: request.command.clone(),
                accepted: true,
                result: operation_status_response(&operation, true),
            };
            state.database.replace_command_receipt(
                request.request_id,
                &serde_json::to_value(&in_flight).map_err(StorageError::from)?,
            )?;
            match execute_command(&state, &request).await {
                Ok(result) => {
                    let settled = match state
                        .database
                        .succeed_operation_without_ref(operation.id, operation.version)
                    {
                        Ok(operation) => operation,
                        Err(error) => {
                            let _ = state.database.needs_reconcile_operation(
                                operation.id,
                                operation.version,
                                "command_settle_failed",
                            );
                            return Err(public_storage_error(error));
                        }
                    };
                    let response = CommandResponse {
                        request_id: request.request_id,
                        command: request.command.clone(),
                        accepted: true,
                        result: command_result_with_operation(result, &settled),
                    };
                    state.database.replace_command_receipt(
                        request.request_id,
                        &serde_json::to_value(&response).map_err(StorageError::from)?,
                    )?;
                    Ok(Json(response))
                }
                Err(error) => {
                    let failed = state
                        .database
                        .fail_operation(operation.id, operation.version, "command_failed")
                        .map_err(public_storage_error)?;
                    let response = CommandResponse {
                        request_id: request.request_id,
                        command: request.command.clone(),
                        accepted: true,
                        result: operation_status_response(&failed, true),
                    };
                    state.database.replace_command_receipt(
                        request.request_id,
                        &serde_json::to_value(&response).map_err(StorageError::from)?,
                    )?;
                    // Keep the first request's public error stable and avoid
                    // leaking provider, path, or SQLite diagnostics.
                    Err(redact_command_error(error))
                }
            }
        }
    }
}

fn command_result_with_operation(
    result: serde_json::Value,
    operation: &agentd_storage::OperationRecord,
) -> serde_json::Value {
    match result {
        serde_json::Value::Object(mut object) => {
            object.insert("operation_id".to_string(), json!(operation.id));
            object.insert("operation_status".to_string(), json!(operation.status));
            serde_json::Value::Object(object)
        }
        result => json!({
            "value": result,
            "operation_id": operation.id,
            "operation_status": operation.status,
        }),
    }
}

fn redact_command_error(error: ApiError) -> ApiError {
    match error {
        ApiError::Storage(error) => public_storage_error(error),
        ApiError::Worktree(_) | ApiError::Process(_) | ApiError::Adapter(_) => {
            ApiError::BadRequest("command side effect failed".to_string())
        }
        ApiError::BadRequest(_)
        | ApiError::Conflict(_)
        | ApiError::Unauthorized
        | ApiError::Forbidden
        | ApiError::NotImplemented => error,
    }
}

pub(crate) async fn execute_command(
    state: &AppState,
    request: &CommandRequest,
) -> Result<serde_json::Value, ApiError> {
    match request.command.as_str() {
        "ping" => Ok(json!({ "pong": true })),
        "snapshot" => {
            let after = request
                .payload
                .get("after")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0);
            Ok(serde_json::to_value(build_snapshot(state, after, None)?)
                .map_err(StorageError::from)?)
        }
        "events.replay" => {
            let after = request
                .payload
                .get("after")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0);
            let page = state.database.event_page(after)?;
            Ok(json!({
                "events": page.events,
                "last_event_seq": page.last_event_seq,
                "oldest_event_seq": page.oldest_event_seq,
                "snapshot_required": page.snapshot_required,
                "snapshot_reason": page.snapshot_reason,
            }))
        }
        "project.schedule" => {
            let project_id = request
                .payload
                .get("project_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| ApiError::BadRequest("project_id is required".to_string()))?
                .parse::<ProjectId>()
                .map_err(|error| ApiError::BadRequest(format!("invalid project_id: {error}")))?;
            let coordinator_bot_id = request
                .payload
                .get("coordinator_bot_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| ApiError::BadRequest("coordinator_bot_id is required".to_string()))?
                .parse::<Uuid>()
                .map_err(|error| {
                    ApiError::BadRequest(format!("invalid coordinator_bot_id: {error}"))
                })?;
            let result = CoordinatorScheduler::new(state.database.clone())
                .schedule_project(project_id, coordinator_bot_id)
                .map_err(|error| match error {
                    agentd_orchestration::OrchestrationError::Storage(error) => {
                        public_storage_error(error)
                    }
                    agentd_orchestration::OrchestrationError::NotCoordinator => {
                        ApiError::BadRequest("bot is not a coordinator".to_string())
                    }
                    agentd_orchestration::OrchestrationError::CoordinatorProjectMismatch => {
                        ApiError::BadRequest(
                            "coordinator bot does not belong to project".to_string(),
                        )
                    }
                })?;
            Ok(serde_json::to_value(result).map_err(StorageError::from)?)
        }
        "task.add_dependency" => {
            let task_id = request
                .payload
                .get("task_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| ApiError::BadRequest("task_id is required".to_string()))?
                .parse::<TaskId>()
                .map_err(|error| ApiError::BadRequest(format!("invalid task_id: {error}")))?;
            let depends_on_task_id = request
                .payload
                .get("depends_on_task_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| ApiError::BadRequest("depends_on_task_id is required".to_string()))?
                .parse::<TaskId>()
                .map_err(|error| {
                    ApiError::BadRequest(format!("invalid depends_on_task_id: {error}"))
                })?;
            let dependency = state
                .database
                .add_task_dependency(task_id, depends_on_task_id)?;
            Ok(json!({ "dependency": dependency }))
        }
        "task.assign" => {
            let task_id = request
                .payload
                .get("task_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| ApiError::BadRequest("task_id is required".to_string()))?
                .parse::<TaskId>()
                .map_err(|error| ApiError::BadRequest(format!("invalid task_id: {error}")))?;
            let expected_version = request
                .payload
                .get("expected_version")
                .and_then(serde_json::Value::as_i64)
                .ok_or_else(|| ApiError::BadRequest("expected_version is required".to_string()))?;
            let assignee_bot_id = request
                .payload
                .get("assignee_bot_id")
                .and_then(serde_json::Value::as_str)
                .map(|value| {
                    value.parse::<Uuid>().map_err(|error| {
                        ApiError::BadRequest(format!("invalid assignee_bot_id: {error}"))
                    })
                })
                .transpose()?;
            let task = state
                .database
                .assign_task(task_id, expected_version, assignee_bot_id)
                .map_err(public_storage_error)?;
            Ok(json!({ "task": task }))
        }
        "run.input" => {
            let run_id = request
                .payload
                .get("run_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| ApiError::BadRequest("run_id is required".to_string()))?
                .parse::<RunId>()
                .map_err(|error| ApiError::BadRequest(format!("invalid run_id: {error}")))?;
            let input = request
                .payload
                .get("input")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| ApiError::BadRequest("input is required".to_string()))?;
            let run = state.database.get_run(run_id)?;
            let process_id = run
                .process_id
                .ok_or_else(|| ApiError::BadRequest("run has no process".to_string()))?;
            state.processes.send(process_id, input.as_bytes()).await?;
            Ok(json!({ "sent": true, "run_id": run_id }))
        }
        "run.stop" => {
            let run_id = request
                .payload
                .get("run_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| ApiError::BadRequest("run_id is required".to_string()))?
                .parse::<RunId>()
                .map_err(|error| ApiError::BadRequest(format!("invalid run_id: {error}")))?;
            Ok(json!({ "run": stop_run_inner(state, run_id).await? }))
        }
        _ => Err(ApiError::BadRequest(format!(
            "unsupported command {}",
            request.command
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_command_replaces_provisional_receipt() {
        let database = Database::open_in_memory().expect("database opens");
        let request_id = Uuid::new_v4();
        let provisional = json!({"status": "running", "operation_id": Uuid::new_v4()});
        database
            .replace_command_receipt(request_id, &provisional)
            .expect("provisional receipt writes");
        let terminal = json!({"status": "failed", "error_code": "command_failed"});
        database
            .replace_command_receipt(request_id, &terminal)
            .expect("terminal receipt replaces provisional");
        assert_eq!(
            database.get_command_receipt(request_id).unwrap(),
            Some(terminal)
        );
    }

    #[test]
    fn duplicate_command_result_keeps_operation_identity() {
        let database = Database::open_in_memory().expect("database opens");
        let operation = database
            .create_or_get_operation(Uuid::new_v4(), "command.ping", json!({"command": "ping"}))
            .expect("operation creates");
        let first = command_result_with_operation(json!({"pong": true}), &operation);
        let second = command_result_with_operation(json!({"pong": true}), &operation);
        assert_eq!(first, second);
        assert_eq!(first["operation_id"], operation.id.to_string());
    }
}
