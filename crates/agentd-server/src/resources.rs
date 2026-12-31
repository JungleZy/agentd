use super::*;

pub(crate) async fn list_projects(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    Ok(Json(json!({ "projects": state.database.list_projects()? })))
}

pub(crate) async fn list_outbox_effects(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<OutboxQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "host:admin")?;
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    Ok(Json(json!({
        "protocol": PROTOCOL_VERSION,
        "effects": state.database.list_outbox_effects(query.status, limit)?
    })))
}

pub(crate) async fn create_project(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CreateProjectRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "project:write")?;
    if request.name.trim().is_empty() || request.root_path.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "project name and root_path are required".to_string(),
        ));
    }
    let project = state
        .database
        .create_project(request.name, request.root_path)?;
    Ok((StatusCode::CREATED, Json(json!({ "project": project }))))
}

pub(crate) async fn list_bots(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    Ok(Json(
        json!({ "bots": state.database.list_bots(project_id)? }),
    ))
}

pub(crate) async fn create_bot(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<CreateBotRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "project:write")?;
    if request.name.trim().is_empty() || request.role.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "bot name and role are required".to_string(),
        ));
    }
    let bot = state.database.create_bot(
        project_id,
        request.name,
        request.role,
        request.agent_kind,
        request.system_prompt,
    )?;
    Ok((StatusCode::CREATED, Json(json!({ "bot": bot }))))
}

pub(crate) async fn list_tasks(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    Ok(Json(
        json!({ "tasks": state.database.list_tasks(project_id)? }),
    ))
}

pub(crate) async fn create_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<CreateTaskRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "task:write")?;
    if request.title.trim().is_empty() {
        return Err(ApiError::BadRequest("task title is required".to_string()));
    }
    let task = state.database.create_task(
        project_id,
        request.title,
        request.description,
        request.assignee_bot_id,
    )?;
    Ok((StatusCode::CREATED, Json(json!({ "task": task }))))
}

pub(crate) async fn list_messages(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Query(query): Query<MessagesQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    state.database.get_project(project_id)?;
    Ok(Json(json!({
        "messages": state.database.list_messages(project_id, query.task_id)?
    })))
}

pub(crate) async fn create_message(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<CreateMessageRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "task:write")?;
    if request.body.trim().is_empty() {
        return Err(ApiError::BadRequest("message body is required".to_string()));
    }
    let message = state.database.create_message(
        project_id,
        request.task_id,
        request.sender_bot_id,
        request.recipient_bot_id,
        request.body,
    )?;
    Ok((StatusCode::CREATED, Json(json!({ "message": message }))))
}

pub(crate) async fn list_run_messages(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
    Query(query): Query<RunMessagesQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let client = authenticate(&headers, &state, "project:read")?;
    let run = state.database.get_run(run_id)?;
    let search = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if search.is_some_and(|value| value.chars().count() > 256) {
        return Err(ApiError::BadRequest(
            "message search is too long".to_string(),
        ));
    }
    let page = state.database.list_run_messages_page(
        run.id,
        query.before,
        search,
        query.limit.unwrap_or(50).min(100),
    )?;
    Ok(Json(json!({
        "protocol": PROTOCOL_VERSION,
        "run_id": run_id,
        "messages": page.messages,
        "next_cursor": page.next_cursor,
        "unread_count": state.database.unread_run_message_count(client.id, run.id)?
    })))
}

pub(crate) async fn create_run_message(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
    Json(request): Json<CreateRunMessageRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "terminal:operate")?;
    if request.protocol != PROTOCOL_VERSION {
        return Err(ApiError::BadRequest(
            "unsupported message protocol".to_string(),
        ));
    }
    if request.body.trim().is_empty() {
        return Err(ApiError::BadRequest("message body is required".to_string()));
    }
    let message = state.database.create_run_message(
        run_id,
        agentd_domain::MessageRole::User,
        request.body,
        None,
    )?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "protocol": PROTOCOL_VERSION, "message": message })),
    ))
}

pub(crate) async fn mark_run_messages_read(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
    Json(request): Json<MarkRunMessagesReadRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let client = authenticate(&headers, &state, "project:read")?;
    state.database.get_run(run_id)?;
    state
        .database
        .mark_run_messages_read(client.id, run_id, request.message_id)?;
    Ok(Json(json!({
        "protocol": PROTOCOL_VERSION,
        "run_id": run_id,
        "unread_count": state.database.unread_run_message_count(client.id, run_id)?
    })))
}

pub(crate) async fn list_runs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    Ok(Json(json!({
        "runs": state.database.list_runs(project_id)?
    })))
}

pub(crate) async fn create_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<CreateRunRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "run:control")?;
    let run = state.database.create_run(
        project_id,
        request.task_id,
        request.bot_id,
        match request.worktree_id {
            Some(worktree_id) => {
                let worktree = state.database.get_worktree(worktree_id)?;
                if worktree.project_id != project_id {
                    return Err(ApiError::BadRequest(
                        "worktree must belong to the project".to_string(),
                    ));
                }
                if matches!(
                    worktree.status,
                    WorktreeStatus::Provisioning
                        | WorktreeStatus::Removing
                        | WorktreeStatus::Removed
                        | WorktreeStatus::RetainedWithError
                ) {
                    return Err(ApiError::BadRequest(
                        "worktree is not available for a run".to_string(),
                    ));
                }
                Some(worktree.path)
            }
            None => request.worktree_path,
        },
    )?;
    Ok((StatusCode::CREATED, Json(json!({ "run": run }))))
}
