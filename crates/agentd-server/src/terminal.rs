use super::*;

fn terminal_attach_is_in_flight(status: agentd_storage::OperationStatus) -> bool {
    matches!(
        status,
        agentd_storage::OperationStatus::Running
            | agentd_storage::OperationStatus::Failed
            | agentd_storage::OperationStatus::NeedsReconcile
    )
}

pub(crate) async fn terminal_socket(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
    Query(query): Query<TerminalQuery>,
    websocket: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    authenticate_websocket(
        &headers,
        &state,
        query.ticket.as_deref(),
        "terminal",
        Some(run_id),
        "terminal:operate",
    )?;
    let run = state.database.get_run(run_id)?;
    let process_id = run
        .process_id
        .ok_or_else(|| ApiError::BadRequest("run has no process".to_string()))?;
    let request_id = request_id_from_headers(
        &headers,
        query.request_id,
        derived_request_id(run_id, "terminal.attach"),
    )?;
    let terminal_intent = json!({
        "run_id": run_id,
        "process_id": process_id,
        "after": query.after.unwrap_or(0),
        "operation": "attach",
    });
    let operation =
        create_terminal_operation(&state.database, request_id, &run, terminal_intent.clone())?;
    if serde_json::from_str::<serde_json::Value>(&operation.intent_json).ok()
        != Some(terminal_intent)
    {
        return Err(ApiError::Conflict(
            "request ID is already used for another terminal attachment".to_string(),
        ));
    }
    if terminal_attach_is_in_flight(operation.status) {
        return Err(ApiError::Conflict(
            "terminal attachment is already being reconciled".to_string(),
        ));
    }
    let after = query.after.unwrap_or(0);
    Ok(websocket
        .on_upgrade(move |socket| {
            terminal_session(socket, state, run_id, process_id, after, operation)
        })
        .into_response())
}

#[derive(Debug, Deserialize)]
pub(crate) struct TerminalQuery {
    after: Option<u64>,
    ticket: Option<String>,
    request_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
struct TerminalClientMessage {
    r#type: String,
    request_id: Option<Uuid>,
    input: Option<String>,
    rows: Option<u16>,
    cols: Option<u16>,
    pixel_width: Option<u16>,
    pixel_height: Option<u16>,
}

pub(crate) async fn terminal_session(
    mut socket: WebSocket,
    state: AppState,
    run_id: RunId,
    process_id: ProcessId,
    after: u64,
    operation: agentd_storage::OperationRecord,
) {
    // Claim only after the WebSocket upgrade has completed. A failed upgrade or
    // disconnected client therefore cannot strand an attach operation in Running.
    let operation_claimed = if matches!(
        operation.status,
        agentd_storage::OperationStatus::Pending
            | agentd_storage::OperationStatus::Failed
            | agentd_storage::OperationStatus::NeedsReconcile
    ) {
        match state
            .database
            .claim_operation(operation.id, operation.version)
        {
            Ok(operation) => Some(operation),
            Err(_) => {
                let _ = send_socket_json(
                    &mut socket,
                    &json!({ "type": "error", "error": "terminal attachment is already being reconciled" }),
                )
                .await;
                return;
            }
        }
    } else {
        None
    };
    let attachment = match state.processes.attach_since(process_id, after).await {
        Ok(attachment) => attachment,
        Err(_error) => {
            mark_process_needs_reconcile(
                &state.database,
                run_id,
                process_id,
                "terminal_attach_unknown",
            );
            if let Some(operation) = operation_claimed.as_ref() {
                let _ = state.database.needs_reconcile_operation(
                    operation.id,
                    operation.version,
                    "terminal_attach_unknown",
                );
            }
            let _ = send_socket_json(
                &mut socket,
                &json!({ "type": "error", "error": "terminal attachment unavailable" }),
            )
            .await;
            tracing::warn!(
                run_id = %run_id,
                error_code = "terminal_attach_unknown",
                "terminal attachment failed"
            );
            return;
        }
    };
    let operation = match operation_claimed {
        Some(operation) => match state.database.succeed_operation(
            operation.id,
            operation.version,
            process_id.to_string(),
        ) {
            Ok(operation) => operation,
            Err(_) => {
                let current = state
                    .database
                    .get_operation(operation.id)
                    .ok()
                    .flatten()
                    .unwrap_or(operation.clone());
                if current.status == agentd_storage::OperationStatus::Running {
                    let _ = state.database.needs_reconcile_operation(
                        current.id,
                        current.version,
                        "terminal_attach_settle_failed",
                    );
                }
                let _ = send_socket_json(
                    &mut socket,
                    &json!({ "type": "error", "error": "terminal attachment unavailable" }),
                )
                .await;
                return;
            }
        },
        None => operation,
    };
    let agentd_execution::TerminalAttachment {
        chunks,
        status,
        events,
    } = attachment;
    let mut events = events;
    if !send_socket_json(
        &mut socket,
        &json!({
            "type": "terminal.ready",
            "protocol": PROTOCOL_VERSION,
            "run_id": run_id,
            "process_id": process_id,
            "after": after,
            "operation_id": operation.id,
            "operation_status": operation.status,
        }),
    )
    .await
    {
        return;
    }
    for chunk in chunks {
        if !send_socket_json(
            &mut socket,
            &json!({ "type": "process_event", "event": agentd_execution::ProcessEvent::Output(chunk) }),
        )
        .await
        {
            return;
        }
    }
    let mut process_exited = matches!(
        status,
        ProcessStatus::Exited(_) | ProcessStatus::Failed | ProcessStatus::Stopped
    );
    loop {
        tokio::select! {
            event = events.recv() => {
                match event {
                    Ok(event) => {
                        let exited = matches!(event, agentd_execution::ProcessEvent::Exited { .. });
                        if !send_socket_json(&mut socket, &json!({ "type": "process_event", "event": event })).await {
                            return;
                        }
                        if exited {
                            process_exited = true;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(count)) => {
                        if !send_socket_json(&mut socket, &json!({ "type": "error", "error": format!("terminal event stream lagged by {count} events") })).await {
                            return;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
            message = socket.recv() => {
                match message {
                    Some(Ok(Message::Text(text))) => {
                        let message = match serde_json::from_str::<TerminalClientMessage>(&text) {
                            Ok(message) => message,
                            Err(error) => {
                                if !send_socket_json(&mut socket, &json!({ "type": "error", "error": format!("invalid terminal message: {error}") })).await { return; }
                                continue;
                            }
                        };
                        let result = match message.r#type.as_str() {
                            "input" => {
                                let input = message.input.unwrap_or_default();
                                state.processes.send(process_id, input.as_bytes()).await.map(|_| json!({ "type": "input.accepted" }))
                            }
                            "resize" => {
                                state.processes.resize(process_id, TerminalSize {
                                    rows: message.rows.unwrap_or(24),
                                    cols: message.cols.unwrap_or(80),
                                    pixel_width: message.pixel_width.unwrap_or(0),
                                    pixel_height: message.pixel_height.unwrap_or(0),
                                }).await.map(|_| json!({ "type": "resize.accepted" }))
                            }
                            "stop" => {
                                let request_id = message.request_id.unwrap_or_else(|| {
                                    derived_request_id(run_id, "terminal.stop")
                                });
                                stop_run_with_request_id(&state, run_id, request_id)
                                    .await
                                    .map_err(|_| {
                                        ProcessError::Pty("terminal operation failed".to_string())
                                    })
                                    .map(|(run, operation)| {
                                        json!({
                                            "type": "stop.accepted",
                                            "run": run,
                                            "operation": operation_receipt(&operation),
                                        })
                                    })
                            }
                            "ping" => Ok(json!({ "type": "pong" })),
                            _ => Err(ProcessError::Pty("unsupported terminal message".to_string())),
                        };
                        match result {
                            Ok(response) => { if !send_socket_json(&mut socket, &response).await { return; } }
                            Err(_error) => {
                                let _ = send_socket_json(&mut socket, &json!({ "type": "error", "error": "terminal operation failed" })).await;
                                tracing::warn!(run_id = %run_id, error_code = "terminal_operation_failed", "terminal operation failed");
                                if matches!(message.r#type.as_str(), "stop") { return; }
                            }
                        }
                    }
                    Some(Ok(Message::Binary(data))) => {
                        if state.processes.send(process_id, &data).await.is_err()
                            && !send_socket_json(
                                &mut socket,
                                &json!({ "type": "error", "error": "terminal input failed" }),
                            )
                            .await
                        {
                            return;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => return,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => return,
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(250)), if process_exited => {
                let _ = socket.send(Message::Close(None)).await;
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_upgrade_failure_leaves_pending_operation_retryable() {
        assert!(!terminal_attach_is_in_flight(
            agentd_storage::OperationStatus::Pending
        ));
        assert!(terminal_attach_is_in_flight(
            agentd_storage::OperationStatus::Running
        ));
        assert!(terminal_attach_is_in_flight(
            agentd_storage::OperationStatus::NeedsReconcile
        ));
    }
}
