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
    if let Some(receipt) = state.database.get_command_receipt(request.request_id)? {
        let response = serde_json::from_value(receipt)
            .map_err(|error| ApiError::BadRequest(format!("invalid command receipt: {error}")))?;
        return Ok(Json(response));
    }
    // Persist the command intent before any external side effect. Repeated request
    // IDs reuse the durable operation and never execute the side effect twice.
    let command_name = safe_command_name(&request.command);
    let operation = state.database.create_or_get_operation(
        request.request_id,
        format!("command.{command_name}"),
        serde_json::json!({"command": command_name}),
    )?;
    if !matches!(operation.status, agentd_storage::OperationStatus::Succeeded) {
        if matches!(
            operation.status,
            agentd_storage::OperationStatus::Pending
                | agentd_storage::OperationStatus::Failed
                | agentd_storage::OperationStatus::NeedsReconcile
        ) {
            let operation = state
                .database
                .claim_operation(operation.id, operation.version)?;
            match execute_command(&state, &request).await {
                Ok(result) => {
                    state
                        .database
                        .succeed_operation_without_ref(operation.id, operation.version)?;
                    let response = CommandResponse {
                        request_id: request.request_id,
                        command: request.command.clone(),
                        accepted: true,
                        result,
                    };
                    state.database.save_command_receipt(
                        request.request_id,
                        &serde_json::to_value(&response).map_err(StorageError::from)?,
                    )?;
                    return Ok(Json(response));
                }
                Err(error) => {
                    let _ = state.database.fail_operation(
                        operation.id,
                        operation.version,
                        "command_failed",
                    );
                    return Err(error);
                }
            }
        }
        let response = CommandResponse {
            request_id: request.request_id,
            command: request.command.clone(),
            accepted: true,
            result: json!({"operation_id": operation.id, "status": operation.status}),
        };
        return Ok(Json(response));
    }
    if let Some(receipt) = state.database.get_command_receipt(request.request_id)? {
        let response = serde_json::from_value(receipt)
            .map_err(|error| ApiError::BadRequest(format!("invalid command receipt: {error}")))?;
        return Ok(Json(response));
    }
    let response = CommandResponse {
        request_id: request.request_id,
        command: request.command.clone(),
        accepted: true,
        result: json!({"operation_id": operation.id, "status": operation.status}),
    };
    Ok(Json(response))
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
            Ok(json!({
                "events": state.database.list_events_after(after)?,
                "last_event_seq": state.database.latest_event_sequence()?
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
                        ApiError::Storage(error)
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
                .assign_task(task_id, expected_version, assignee_bot_id)?;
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
