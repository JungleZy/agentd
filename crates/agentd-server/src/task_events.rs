use super::*;

pub(crate) async fn transition_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<TaskId>,
    Json(request): Json<TransitionTaskRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "task:write")?;
    let task = state
        .database
        .transition_task(task_id, request.expected_version, request.status)
        .map_err(public_storage_error)?;
    Ok(Json(json!({ "task": task })))
}

pub(crate) async fn retry_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<TaskId>,
    Json(request): Json<RetryTaskRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "task:write")?;
    let task = state.database.get_task(task_id)?;
    if task.status != TaskStatus::Failed {
        return Err(ApiError::BadRequest(
            "only failed tasks can be retried; cancelled tasks cannot transition directly to ready"
                .to_string(),
        ));
    }
    let task = state
        .database
        .transition_task(task_id, request.expected_version, TaskStatus::Ready)
        .map_err(public_storage_error)?;
    Ok(Json(json!({ "task": task })))
}

pub(crate) async fn transition_delivery(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<TaskId>,
    Json(request): Json<TransitionDeliveryRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "task:write")?;
    let task = state
        .database
        .transition_delivery(task_id, request.expected_version, request.status)
        .map_err(public_storage_error)?;
    Ok(Json(json!({ "task": task })))
}

pub(crate) async fn assign_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<TaskId>,
    Json(request): Json<AssignTaskRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "task:write")?;
    let task = state
        .database
        .assign_task(task_id, request.expected_version, request.assignee_bot_id)
        .map_err(public_storage_error)?;
    Ok(Json(json!({ "task": task })))
}

pub(crate) async fn update_project_policy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<UpdateProjectPolicyRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:write")?;
    let project = state.database.update_project_merge_policy(
        project_id,
        request.expected_version,
        request.merge_policy,
    )?;
    Ok(Json(json!({ "project": project })))
}

pub(crate) async fn update_task_policy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<TaskId>,
    Json(request): Json<UpdateTaskPolicyRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "task:write")?;
    let task = state.database.update_task_merge_policy(
        task_id,
        request.expected_version,
        request.merge_policy_override,
    )?;
    Ok(Json(json!({ "task": task })))
}

pub(crate) async fn list_task_dependencies(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<TaskId>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    Ok(Json(json!({
        "dependencies": state.database.list_task_dependencies(task_id)?
    })))
}

pub(crate) async fn add_task_dependency(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<TaskId>,
    Json(request): Json<CreateTaskDependencyRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "task:write")?;
    let dependency = state
        .database
        .add_task_dependency(task_id, request.depends_on_task_id)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "dependency": dependency })),
    ))
}

pub(crate) async fn list_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<EventsQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    let page = state.database.event_page(query.after.unwrap_or(0))?;
    Ok(Json(json!({
        "events": page.events,
        "snapshot_required": page.snapshot_required,
        "oldest_event_seq": page.oldest_event_seq,
        "last_event_seq": page.last_event_seq,
    })))
}

pub(crate) async fn event_socket(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<EventsQuery>,
    websocket: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    authenticate_websocket(
        &headers,
        &state,
        query.ticket.as_deref(),
        "events",
        None,
        "project:read",
    )?;
    let after = query.after.unwrap_or(0);
    Ok(websocket
        .on_upgrade(move |socket| stream_events(socket, state, after))
        .into_response())
}

pub(crate) async fn stream_events(mut socket: WebSocket, state: AppState, mut cursor: i64) {
    let ready = json!({
        "type": "events.ready",
        "protocol": PROTOCOL_VERSION,
        "after": cursor,
        "capabilities": protocol_capabilities()
    });
    if !send_socket_json(&mut socket, &ready).await {
        return;
    }
    let mut updates = state.database.subscribe_events();
    loop {
        match state.database.event_page(cursor) {
            Ok(page) if page.snapshot_required => {
                let _ = send_socket_json(
                    &mut socket,
                    &json!({
                        "type": "events.snapshot_required",
                        "protocol": PROTOCOL_VERSION,
                        "after": cursor,
                        "oldest_event_seq": page.oldest_event_seq,
                        "last_event_seq": page.last_event_seq,
                    }),
                )
                .await;
                return;
            }
            Ok(page) if !page.events.is_empty() => {
                for event in page.events {
                    cursor = event.sequence;
                    let envelope = EventEnvelope {
                        r#type: "event",
                        protocol: PROTOCOL_VERSION,
                        event,
                    };
                    if !send_socket_json(&mut socket, &envelope).await {
                        return;
                    }
                }
            }
            Ok(_) => {
                tokio::select! {
                    message = socket.recv() => match message {
                        Some(Ok(Message::Close(_))) | None => return,
                        Some(Ok(_)) => {},
                        Some(Err(_)) => return,
                    },
                    changed = updates.changed() => if changed.is_err() { return; },
                }
            }
            Err(_error) => {
                let _ = send_socket_json(
                    &mut socket,
                    &json!({ "type": "error", "error": "event stream unavailable" }),
                )
                .await;
                return;
            }
        }
    }
}
