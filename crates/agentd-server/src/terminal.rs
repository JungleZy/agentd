use super::*;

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
    let after = query.after.unwrap_or(0);
    Ok(websocket
        .on_upgrade(move |socket| terminal_session(socket, state, run_id, process_id, after))
        .into_response())
}

#[derive(Debug, Deserialize)]
pub(crate) struct TerminalQuery {
    after: Option<u64>,
    ticket: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TerminalClientMessage {
    r#type: String,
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
) {
    let attachment = match state.processes.attach_since(process_id, after).await {
        Ok(attachment) => attachment,
        Err(error) => {
            let _ = send_socket_json(
                &mut socket,
                &json!({ "type": "error", "error": error.to_string() }),
            )
            .await;
            return;
        }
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
            "after": after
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
                            "ping" => Ok(json!({ "type": "pong" })),
                            _ => Err(ProcessError::Pty(format!("unsupported terminal message {}", message.r#type))),
                        };
                        match result {
                            Ok(response) => { if !send_socket_json(&mut socket, &response).await { return; } }
                            Err(error) => { if !send_socket_json(&mut socket, &json!({ "type": "error", "error": error.to_string() })).await { return; } }
                        }
                    }
                    Some(Ok(Message::Binary(data))) => {
                        if let Err(error) = state.processes.send(process_id, &data).await {
                            if !send_socket_json(&mut socket, &json!({ "type": "error", "error": error.to_string() })).await { return; }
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
