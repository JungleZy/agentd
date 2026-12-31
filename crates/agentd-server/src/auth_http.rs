use super::*;

pub(crate) async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        service: "agentd",
    })
}

pub(crate) async fn hello(State(state): State<AppState>) -> Result<Json<HelloResponse>, ApiError> {
    Ok(Json(HelloResponse {
        protocol: 1,
        agentd_version: env!("CARGO_PKG_VERSION"),
        host: state.database.host()?,
        capabilities: vec![
            "projects",
            "bots",
            "tasks",
            "runs",
            "worktrees",
            "processes",
            "pty",
            "agent_adapters",
            "events",
            "file_api",
            "artifact_api",
            "resumable_artifact_uploads",
            "run_chat_messages",
            "merge_policy",
            "project_tools",
            "bot_memory",
            "run_mcp_config",
            "project_worktree_root",
            "outbox_effects",
            "message_deliveries",
            "human_decisions",
        ],
    }))
}

pub(crate) async fn probe_agents(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<AgentProbeQuery>,
) -> Result<Json<AgentProbeListResponse>, ApiError> {
    authenticate(&headers, &state, "host:read")?;
    let reports = probe_all_agents_with_path(None, query.check_version.unwrap_or(true))
        .into_iter()
        .map(agent_probe_report_dto)
        .collect();
    Ok(Json(AgentProbeListResponse {
        protocol: PROTOCOL_VERSION,
        agents: reports,
    }))
}

fn agent_probe_report_dto(report: AgentProbeReport) -> AgentProbeReportDto {
    AgentProbeReportDto {
        kind: report.kind,
        display_name: report.display_name.to_string(),
        status: probe_status_name(report.status).to_string(),
        requested_program: report.requested_program.as_deref().map(safe_program_name),
        resolved_path: report
            .resolved_path
            .as_deref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().to_string()),
        version: report.version,
        capabilities: agent_capabilities_dto(report.capabilities),
        diagnostic: report.diagnostic,
    }
}

fn agent_capabilities_dto(capabilities: AgentCapabilities) -> AgentCapabilitiesDto {
    AgentCapabilitiesDto {
        kind: capabilities.kind,
        display_name: capabilities.display_name.to_string(),
        default_program: capabilities.default_program.map(str::to_string),
        requires_command_override: capabilities.requires_command_override,
        supports_pty: capabilities.supports_pty,
        prefers_pty: capabilities.prefers_pty,
        supports_resize: capabilities.supports_resize,
        supports_stdin_prompt: capabilities.supports_stdin_prompt,
        supports_cli_prompt: capabilities.supports_cli_prompt,
        interactive_prompt_mode: prompt_delivery_name(capabilities.interactive_prompt_mode),
        non_interactive_prompt_mode: capabilities
            .non_interactive_prompt_mode
            .map(prompt_delivery_name),
        supports_structured_protocol: capabilities.supports_structured_protocol,
        version_args: capabilities
            .version_args
            .iter()
            .map(|arg| (*arg).to_string())
            .collect(),
        recommended_env: capabilities
            .recommended_env
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect(),
        install_hint: capabilities.install_hint.to_string(),
    }
}

fn prompt_delivery_name(mode: PromptDeliveryMode) -> String {
    match mode {
        PromptDeliveryMode::PtyStdin => "pty_stdin".to_string(),
        PromptDeliveryMode::PositionalArg => "positional_arg".to_string(),
        PromptDeliveryMode::FlagArg(flag) => format!("flag_arg:{flag}"),
    }
}

fn probe_status_name(status: ProbeStatus) -> &'static str {
    match status {
        ProbeStatus::Available => "available",
        ProbeStatus::AvailableUnverified => "available_unverified",
        ProbeStatus::MissingCommandOverride => "missing_command_override",
        ProbeStatus::NotFound => "not_found",
        ProbeStatus::NotExecutable => "not_executable",
        ProbeStatus::InvalidCommand => "invalid_command",
    }
}

fn safe_program_name(program: &str) -> String {
    FsPath::new(program)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| program.to_string())
}

pub(crate) fn protocol_capabilities() -> Vec<String> {
    [
        "projects",
        "bots",
        "tasks",
        "runs",
        "worktrees",
        "worktree_diff",
        "processes",
        "pty",
        "agent_adapters",
        "events",
        "file_api",
        "artifact_api",
        "resumable_artifact_uploads",
        "run_chat_messages",
        "merge_policy",
        "project_tools",
        "bot_memory",
        "websocket_events",
        "remote_commands",
        "task_dependencies",
        "coordinator_scheduler",
        "run_mcp_config",
        "project_worktree_root",
        "outbox_effects",
        "message_deliveries",
        "human_decisions",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

const ALLOWED_SCOPES: &[&str] = &[
    "host:read",
    "project:read",
    "project:write",
    "task:write",
    "run:control",
    "terminal:operate",
    "file:read",
    "file:write",
    "host:admin",
    "delivery:read",
    "delivery:write",
    "decision:read",
    "decision:write",
    "decision:answer",
];
pub(crate) const DEFAULT_PAIR_SCOPES: &[&str] = &[
    "host:read",
    "project:read",
    "run:control",
    "terminal:operate",
];

pub(crate) fn validate_scopes(scopes: &[String]) -> Result<Vec<String>, ApiError> {
    let mut result = Vec::new();
    for scope in scopes {
        if !ALLOWED_SCOPES.contains(&scope.as_str()) {
            return Err(ApiError::BadRequest(format!("unsupported scope {scope}")));
        }
        if !result.contains(scope) {
            result.push(scope.clone());
        }
    }
    Ok(result)
}

pub(crate) fn bearer_token(headers: &HeaderMap) -> Result<&str, ApiError> {
    let value = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .ok_or(ApiError::Unauthorized)?;
    let token = value
        .strip_prefix("Bearer ")
        .ok_or(ApiError::Unauthorized)?;
    if token.trim().is_empty() {
        return Err(ApiError::Unauthorized);
    }
    Ok(token)
}

pub(crate) fn authenticate(
    headers: &HeaderMap,
    state: &AppState,
    required_scope: &str,
) -> Result<AuthClient, ApiError> {
    let token = bearer_token(headers)?;
    let client = state
        .database
        .authenticate_refresh_token(token)?
        .filter(|client| !client.revoked)
        .ok_or(ApiError::Unauthorized)?;
    if !client
        .granted_scopes
        .iter()
        .any(|scope| scope == required_scope)
    {
        return Err(ApiError::Forbidden);
    }
    Ok(client)
}

pub(crate) fn authenticate_any(
    headers: &HeaderMap,
    state: &AppState,
    required_scopes: &[&str],
) -> Result<AuthClient, ApiError> {
    let token = bearer_token(headers)?;
    let client = state
        .database
        .authenticate_refresh_token(token)?
        .filter(|client| !client.revoked)
        .ok_or(ApiError::Unauthorized)?;
    if !required_scopes
        .iter()
        .any(|required| client.granted_scopes.iter().any(|scope| scope == required))
    {
        return Err(ApiError::Forbidden);
    }
    Ok(client)
}

pub(crate) fn invitation_base_url(headers: &HeaderMap) -> String {
    if let Ok(public_url) = std::env::var("AGENTD_PUBLIC_URL") {
        return public_url;
    }
    headers
        .get("host")
        .and_then(|value| value.to_str().ok())
        .map(|host| format!("http://{host}"))
        .unwrap_or_else(|| "http://127.0.0.1:8732".to_string())
}

pub(crate) async fn pair_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    Json(request): Json<PairCreateRequest>,
) -> Result<Json<PairCreateResponse>, ApiError> {
    if !address.ip().is_loopback() {
        return Err(ApiError::Forbidden);
    }
    if request.client_name.trim().is_empty() {
        return Err(ApiError::BadRequest("client_name is required".to_string()));
    }
    let requested = if request.requested_scopes.is_empty() {
        DEFAULT_PAIR_SCOPES
            .iter()
            .map(|scope| (*scope).to_string())
            .collect()
    } else {
        validate_scopes(&request.requested_scopes)?
    };
    let expires_in = request.expires_in_secs.unwrap_or(300).clamp(30, 600);
    let expires_at = Utc::now() + ChronoDuration::seconds(expires_in as i64);
    let (_, token) =
        state
            .database
            .create_pairing_grant(request.client_name, &requested, expires_at)?;
    Ok(Json(PairCreateResponse {
        protocol: PROTOCOL_VERSION,
        invitation: format!(
            "{}#{}",
            invitation_base_url(&headers).trim_end_matches('/'),
            token
        ),
        expires_at: expires_at.to_rfc3339(),
        requested_scopes: requested,
    }))
}

pub(crate) async fn pair_exchange(
    State(state): State<AppState>,
    Json(request): Json<PairExchangeRequest>,
) -> Result<Json<PairExchangeResponse>, ApiError> {
    if request.protocol != PROTOCOL_VERSION {
        return Err(ApiError::BadRequest(format!(
            "unsupported protocol {}, expected {}",
            request.protocol, PROTOCOL_VERSION
        )));
    }
    if request.bootstrap_token.trim().is_empty() || request.client_name.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "bootstrap_token and client_name are required".to_string(),
        ));
    }
    let requested = validate_scopes(&request.requested_scopes)?;
    let (client, refresh_token) = state
        .database
        .exchange_pairing_grant(&request.bootstrap_token, &request.client_name, &requested)
        .map_err(|_| ApiError::Unauthorized)?;
    Ok(Json(PairExchangeResponse {
        protocol: PROTOCOL_VERSION,
        client_id: client.id,
        host_id: client.host_id,
        refresh_token,
        granted_scopes: client.granted_scopes,
    }))
}

pub(crate) async fn revoke_client(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(client_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let administrator = authenticate(&headers, &state, "host:admin")?;
    state
        .database
        .revoke_remote_client(client_id, administrator.host_id)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn create_websocket_ticket(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<WebSocketTicketRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let scope = match request.kind.as_str() {
        "events" if request.run_id.is_none() => "project:read",
        "terminal" if request.run_id.is_some() => "terminal:operate",
        _ => {
            return Err(ApiError::BadRequest(
                "kind must be events or terminal with a run_id".to_string(),
            ))
        }
    };
    let client = authenticate(&headers, &state, scope)?;
    let ticket = issue_websocket_ticket(client, request.kind, request.run_id);
    Ok(Json(serde_json::json!({
        "ticket": ticket,
        "expires_in_secs": 60,
    })))
}

pub(crate) async fn connect(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<ConnectRequest>,
) -> Result<Json<ConnectResponse>, ApiError> {
    if request.protocol != PROTOCOL_VERSION {
        return Err(ApiError::BadRequest(format!(
            "unsupported protocol {}, expected {}",
            request.protocol, PROTOCOL_VERSION
        )));
    }
    let client_id = request
        .client_id
        .parse::<Uuid>()
        .map_err(|_| ApiError::BadRequest("client_id must be a UUID".to_string()))?;
    let client = authenticate_any(&headers, &state, &["host:read", "project:read"])?;
    if client.id != client_id {
        return Err(ApiError::Unauthorized);
    }
    let page = state
        .database
        .event_page(request.last_event_seq.unwrap_or(0))?;
    Ok(Json(ConnectResponse {
        protocol: PROTOCOL_VERSION,
        accepted: true,
        agentd_version: env!("CARGO_PKG_VERSION").to_string(),
        host_id: client.host_id,
        host: state.database.host()?,
        capabilities: protocol_capabilities(),
        granted_scopes: client.granted_scopes,
        event_replay: if page.snapshot_required {
            "snapshot_required"
        } else {
            "available"
        }
        .to_string(),
        last_event_seq: page.last_event_seq,
    }))
}

pub(crate) async fn snapshot(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<EventsQuery>,
) -> Result<Json<SnapshotResponse>, ApiError> {
    let client = authenticate(&headers, &state, "project:read")?;
    Ok(Json(build_snapshot(
        &state,
        query.after.unwrap_or(0),
        Some(client.id),
    )?))
}

pub(crate) fn build_snapshot(
    state: &AppState,
    after: i64,
    client_id: Option<Uuid>,
) -> Result<SnapshotResponse, ApiError> {
    // Capture the event window once for both the projection and its cursor
    // metadata.  `event_page` classifies stale and ahead cursors, so a
    // snapshot request never presents an invalid cursor as an empty success.
    let event_page = state.database.event_page(after)?;
    let projects = state.database.list_projects()?;
    let mut bots = Vec::new();
    let mut tasks = Vec::new();
    let mut dependencies = Vec::new();
    let mut runs = Vec::new();
    let mut worktrees = Vec::new();
    let mut messages = Vec::new();
    let mut artifacts = Vec::new();
    let mut unread_counts = std::collections::BTreeMap::new();
    for project in &projects {
        bots.extend(
            state
                .database
                .list_bots(project.id)?
                .into_iter()
                .map(|bot| BotSummary {
                    id: bot.id,
                    project_id: bot.project_id,
                    name: bot.name,
                    role: bot.role,
                    agent_kind: bot.agent_kind,
                    created_at: bot.created_at,
                    updated_at: bot.updated_at,
                    version: bot.version,
                }),
        );
        let project_tasks = state.database.list_tasks(project.id)?;
        for task in &project_tasks {
            dependencies.extend(state.database.list_task_dependencies(task.id)?);
        }
        tasks.extend(project_tasks);
        let project_runs = state.database.list_runs(project.id)?;
        if let Some(client_id) = client_id {
            for run in &project_runs {
                let unread = state.database.unread_run_message_count(client_id, run.id)?;
                if unread > 0 {
                    unread_counts.insert(run.id, unread);
                }
            }
        }
        runs.extend(project_runs);
        worktrees.extend(state.database.list_worktrees(project.id)?);
        messages.extend(state.database.list_messages(project.id, None)?);
        artifacts.extend(state.database.list_artifacts(project.id, None)?);
    }
    let event_floor = event_page.event_floor();
    let oldest_event_seq = event_page.oldest_event_seq;
    let event_ceiling = event_page.last_event_seq;
    let snapshot_required = event_page.snapshot_required;
    let snapshot_reason = event_page.snapshot_reason.clone();
    let events = event_page.events;
    Ok(SnapshotResponse {
        protocol: PROTOCOL_VERSION,
        snapshot_version: Some(1),
        snapshot_seq: Some(event_page.last_event_seq),
        host: state.database.host()?,
        projects,
        bots,
        tasks,
        dependencies,
        runs,
        worktrees,
        // Keep snapshot payloads bounded. Full history is available through paging APIs.
        messages: messages.into_iter().take(100).collect(),
        artifacts: artifacts.into_iter().take(100).collect(),
        events,
        event_floor: Some(event_floor),
        oldest_event_seq: Some(oldest_event_seq),
        event_ceiling: Some(event_ceiling),
        snapshot_required: Some(snapshot_required),
        snapshot_reason,
        last_event_seq: event_ceiling,
        unread_counts,
        projection_flags: Some(
            [
                "projects",
                "bots",
                "tasks",
                "dependencies",
                "runs",
                "worktrees",
                "messages",
                "artifacts",
                "events",
                "unread_counts",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
        ),
    })
}
