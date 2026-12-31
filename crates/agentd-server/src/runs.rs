use super::*;

use std::collections::VecDeque;

#[derive(Default)]
struct LaunchDiagnostics {
    warnings: Vec<String>,
    env: Vec<(String, String)>,
    redacted_values: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct StartRunEnvelope {
    request_id: Option<Uuid>,
    command: String,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct StartAgentRunEnvelope {
    #[serde(flatten)]
    pub(crate) request: StartAgentRunRequest,
}

#[derive(Debug, Clone)]
struct RunOperationContext {
    operation: agentd_storage::OperationRecord,
    settle: bool,
    external_ref_prefix: Option<&'static str>,
}

fn run_operation_intent(
    run_id: RunId,
    operation: &str,
    use_pty: bool,
    arg_count: usize,
) -> serde_json::Value {
    json!({
        "run_id": run_id,
        "operation": operation,
        "use_pty": use_pty,
        "arg_count": arg_count,
    })
}

fn operation_external_ref(prefix: Option<&str>, run_id: RunId, process_id: ProcessId) -> String {
    match prefix {
        Some(prefix) => format!("{prefix}:{run_id}:{process_id}"),
        None => process_id.to_string(),
    }
}

fn process_id_from_external_ref(external_ref: Option<&str>) -> Option<ProcessId> {
    external_ref
        .and_then(|value| value.rsplit(':').next())
        .and_then(|value| value.parse().ok())
}

fn run_id_from_external_ref(external_ref: Option<&str>) -> Option<RunId> {
    external_ref
        .and_then(|value| value.split(':').nth_back(1))
        .and_then(|value| value.parse().ok())
}

fn fail_run_operation(database: &Database, context: &RunOperationContext, code: &'static str) {
    if context.settle {
        let _ = database.fail_operation(context.operation.id, context.operation.version, code);
    }
}

pub(crate) async fn start_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
    Json(request): Json<StartRunEnvelope>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "run:control")?;
    if request.command.trim().is_empty() {
        return Err(ApiError::BadRequest("command is required".to_string()));
    }
    let request_id = request_id_from_headers(&headers, request.request_id, Uuid::new_v4())?;
    launch_run(
        state,
        run_id,
        request.command,
        request.args,
        false,
        None,
        request_id,
    )
    .await
}

pub(crate) async fn start_agent_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
    Json(request): Json<StartAgentRunEnvelope>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let client = authenticate(&headers, &state, "run:control")?;
    let request_id = request_id_from_headers(&headers, request.request.request_id, Uuid::new_v4())?;
    launch_agent_run(
        state,
        run_id,
        request.request,
        &client.granted_scopes,
        request_id,
        None,
    )
    .await
}

pub(crate) async fn run_mcp_config(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
) -> Result<Json<agentd_protocol::RunMcpConfigResponse>, ApiError> {
    let client = authenticate(&headers, &state, "run:control")?;
    let run = state.database.get_run(run_id)?;
    let bot = state.database.get_bot(run.bot_id)?;
    let project = state.database.get_project(run.project_id)?;
    if bot.project_id != project.id {
        return Err(ApiError::BadRequest(
            "run bot does not belong to the run project".to_string(),
        ));
    }

    // MCP only needs project-tool scopes. Preserve the client's grant order so
    // generated arguments remain stable while excluding unrelated host scopes.
    const MCP_SCOPES: &[&str] = &["project:read", "project:write", "task:write", "run:control"];
    let scopes = client
        .granted_scopes
        .into_iter()
        .filter(|scope| MCP_SCOPES.contains(&scope.as_str()))
        .collect::<Vec<_>>();
    let role = if bot.role.eq_ignore_ascii_case("coordinator") {
        "coordinator"
    } else {
        "worker"
    };
    let mut args = vec![
        "mcp".to_string(),
        "--project-id".to_string(),
        project.id.to_string(),
        "--role".to_string(),
        role.to_string(),
        "--bot-id".to_string(),
        bot.id.to_string(),
    ];
    if !scopes.is_empty() {
        args.push("--scope".to_string());
        args.extend(scopes);
    }
    Ok(Json(agentd_protocol::RunMcpConfigResponse {
        protocol: PROTOCOL_VERSION,
        run_id,
        project_id: project.id,
        bot_id: bot.id,
        role: role.to_string(),
        command: "agentd".to_string(),
        args,
    }))
}

pub(crate) async fn restart_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
    Json(request): Json<StartAgentRunEnvelope>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let client = authenticate(&headers, &state, "run:control")?;
    let run = state.database.get_run(run_id)?;
    if matches!(
        run.status,
        agentd_domain::RunStatus::Starting
            | agentd_domain::RunStatus::Running
            | agentd_domain::RunStatus::WaitingUser
            | agentd_domain::RunStatus::CancelRequested
    ) {
        return Err(ApiError::BadRequest(
            "run must be stopped before it can restart".to_string(),
        ));
    }
    let request_id = request_id_from_headers(&headers, request.request.request_id, Uuid::new_v4())?;
    let operation = create_run_operation(
        &state.database,
        request_id,
        "run.restart",
        &run,
        run_operation_intent(run.id, "restart", true, request.request.args.len()),
    )?;
    if matches!(operation.status, agentd_storage::OperationStatus::Succeeded) {
        let replacement_id = run_id_from_external_ref(operation.external_ref.as_deref());
        let replacement = replacement_id
            .and_then(|id| state.database.get_run(id).ok())
            .unwrap_or(run.clone());
        let mut response = operation_receipt(&operation);
        response["run"] = json!(replacement);
        response["restarted_from"] = json!(run.id);
        if let Some(process_id) = process_id_from_external_ref(operation.external_ref.as_deref()) {
            response["process_id"] = json!(process_id);
        }
        return Ok((StatusCode::OK, Json(response)));
    }
    if matches!(operation.status, agentd_storage::OperationStatus::Running) {
        let mut response = operation_receipt(&operation);
        response["restarted_from"] = json!(run.id);
        return Ok((StatusCode::ACCEPTED, Json(response)));
    }
    let operation = state
        .database
        .claim_operation(operation.id, operation.version)?;
    let replacement = match state.database.create_run(
        run.project_id,
        run.task_id,
        run.bot_id,
        run.worktree_path.clone(),
    ) {
        Ok(replacement) => replacement,
        Err(error) => {
            let _ = state.database.needs_reconcile_operation(
                operation.id,
                operation.version,
                "run_restart_create_failed",
            );
            return Err(ApiError::Storage(error));
        }
    };
    let (status, Json(mut response)) = launch_agent_run(
        state,
        replacement.id,
        request.request,
        &client.granted_scopes,
        request_id,
        Some(RunOperationContext {
            operation,
            settle: true,
            external_ref_prefix: Some("restart"),
        }),
    )
    .await?;
    response["restarted_from"] = json!(run.id);
    Ok((status, Json(response)))
}

async fn launch_agent_run(
    state: AppState,
    run_id: RunId,
    request: StartAgentRunRequest,
    granted_scopes: &[String],
    request_id: Uuid,
    operation: Option<RunOperationContext>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let run = state.database.get_run(run_id)?;
    let operation = match operation {
        Some(operation) => operation,
        None => {
            let operation = create_run_operation(
                &state.database,
                request_id,
                "run.start-agent",
                &run,
                run_operation_intent(run.id, "start_agent", true, request.args.len()),
            )?;
            if matches!(operation.status, agentd_storage::OperationStatus::Succeeded) {
                let mut response = operation_receipt(&operation);
                response["run"] = json!(run);
                if let Some(process_id) =
                    process_id_from_external_ref(operation.external_ref.as_deref())
                {
                    response["process_id"] = json!(process_id);
                }
                return Ok((StatusCode::OK, Json(response)));
            }
            if matches!(operation.status, agentd_storage::OperationStatus::Running) {
                let mut response = operation_receipt(&operation);
                response["run"] = json!(run);
                return Ok((StatusCode::ACCEPTED, Json(response)));
            }
            RunOperationContext {
                operation: state
                    .database
                    .claim_operation(operation.id, operation.version)?,
                settle: true,
                external_ref_prefix: None,
            }
        }
    };
    let secret_env = match resolve_secret_env_refs(&state, &request.env_secret_refs).await {
        Ok(secret_env) => secret_env,
        Err(error) => {
            fail_run_operation(&state.database, &operation, "run_secret_resolution_failed");
            return Err(error);
        }
    };
    let bot = match state.database.get_bot(run.bot_id) {
        Ok(bot) => bot,
        Err(error) => {
            fail_run_operation(&state.database, &operation, "run_launch_context_failed");
            return Err(ApiError::Storage(error));
        }
    };
    let task = match state.database.get_task(run.task_id) {
        Ok(task) => task,
        Err(error) => {
            fail_run_operation(&state.database, &operation, "run_launch_context_failed");
            return Err(ApiError::Storage(error));
        }
    };
    let project = match state.database.get_project(run.project_id) {
        Ok(project) => project,
        Err(error) => {
            fail_run_operation(&state.database, &operation, "run_launch_context_failed");
            return Err(ApiError::Storage(error));
        }
    };
    let working_directory = run
        .worktree_path
        .clone()
        .unwrap_or_else(|| project.root_path.clone());
    let launch_request = AgentLaunchRequest {
        kind: run.agent_kind,
        command_override: request.command_override,
        args: request.args,
        system_prompt: agentd_domain::compose_bot_prompt_context(&bot, 16 * 1024),
        task_prompt: request.task_prompt.or_else(|| {
            let description = task.description.trim();
            if description.is_empty() {
                Some(task.title)
            } else {
                Some(format!("{}\n\n{}", task.title, description))
            }
        }),
    };
    let mut launch_options = AgentLaunchOptions::default()
        .with_launch_mode(LaunchMode::InteractivePty)
        .with_prompt_delivery(PromptDelivery::PtyStdin)
        .with_preflight_probe(true)
        .with_resolve_program_path(true)
        .with_probe_options(AgentProbeOptions::default().with_working_dir(working_directory));
    if let Some(model) = request.model.as_deref() {
        launch_options = match launch_options.try_with_model(model.to_string()) {
            Ok(options) => options,
            Err(error) => {
                fail_run_operation(&state.database, &operation, "run_launch_plan_failed");
                return Err(ApiError::Adapter(error));
            }
        };
    }
    if request.auto_attach_mcp {
        let servers = match load_project_mcp_servers(&project.root_path, granted_scopes).await {
            Ok(servers) => servers,
            Err(error) => {
                fail_run_operation(&state.database, &operation, "run_mcp_config_failed");
                return Err(error);
            }
        };
        for server in servers {
            launch_options = match launch_options.try_with_mcp_server(server) {
                Ok(options) => options,
                Err(error) => {
                    fail_run_operation(&state.database, &operation, "run_launch_plan_failed");
                    return Err(ApiError::Adapter(error));
                }
            };
        }
    }
    let launch_plan = match build_launch_plan(&launch_request, &launch_options) {
        Ok(launch_plan) => launch_plan,
        Err(error) => {
            fail_run_operation(&state.database, &operation, "run_launch_plan_failed");
            return Err(ApiError::Adapter(error));
        }
    };
    let redacted_values = secret_env
        .iter()
        .map(|(_, value)| value.clone())
        .collect::<Vec<_>>();
    let mut env = launch_plan.env;
    env.extend([
        ("AGENTD_PROJECT_ID".to_string(), project.id.to_string()),
        ("AGENTD_TASK_ID".to_string(), task.id.to_string()),
        ("AGENTD_BOT_ID".to_string(), bot.id.to_string()),
        ("AGENTD_RUN_ID".to_string(), run.id.to_string()),
        ("AGENTD_BOT_ROLE".to_string(), bot.role.clone()),
    ]);
    env.extend(secret_env);
    let (status, Json(response)) = launch_run_with_diagnostics(
        state,
        run_id,
        launch_plan.command.program,
        launch_plan.command.args,
        launch_plan.command.requires_pty,
        launch_plan.command.initial_input,
        LaunchDiagnostics {
            warnings: launch_plan.warnings,
            env,
            redacted_values,
        },
        request_id,
        Some(operation),
    )
    .await?;
    Ok((status, Json(response)))
}

#[derive(Debug, Default)]
struct ProjectMcpConfig {
    auto_attach_mcp: Option<bool>,
    servers: Vec<ProjectMcpServerConfig>,
}

#[derive(Debug, Default)]
struct ProjectMcpServerConfig {
    name: Option<String>,
    command: Option<String>,
    args: Vec<String>,
    scopes: Vec<String>,
    enabled: bool,
}

/// Read the portable MCP portion of `.agentd/project.toml` without adding a
/// TOML dependency to the server crate.  The project config grammar already
/// accepts basic strings, booleans, and string arrays, which are the only
/// values needed for launch-time MCP declarations.
async fn load_project_mcp_servers(
    project_root: &str,
    granted_scopes: &[String],
) -> Result<Vec<McpStdioServerConfig>, ApiError> {
    let config_candidate = FsPath::new(project_root)
        .join(".agentd")
        .join("project.toml");
    let metadata = match tokio::fs::symlink_metadata(&config_candidate).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => {
            return Err(ApiError::BadRequest(
                "project MCP configuration unavailable".to_string(),
            ))
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() > 1024 * 1024 {
        return Err(ApiError::BadRequest(
            "project MCP configuration unavailable".to_string(),
        ));
    }
    let (config_path, _) = resolve_project_path(project_root, ".agentd/project.toml", false)
        .await
        .map_err(|_| ApiError::BadRequest("project MCP configuration unavailable".to_string()))?;
    let text = tokio::fs::read_to_string(config_path)
        .await
        .map_err(|_| ApiError::BadRequest("project MCP configuration unavailable".to_string()))?;
    let config = parse_project_mcp_config(&text)
        .map_err(|_| ApiError::BadRequest("project MCP configuration unavailable".to_string()))?;

    // A project may disable this feature globally.  The request still has to
    // opt in explicitly, so callers never get MCP attachment as a side effect
    // of merely creating a project config.
    if config.auto_attach_mcp == Some(false) {
        return Ok(Vec::new());
    }

    let mut output = Vec::new();
    for server in config.servers {
        if !server.enabled {
            continue;
        }
        // A configured scope is a requirement for this MCP server.  Requiring
        // every declared scope prevents a caller with only a partial grant
        // from receiving a server that was configured for broader access.
        let required_scopes = if server.scopes.is_empty() {
            // MCP servers without an explicit declaration are treated as
            // project tools, so a caller still needs the least-privileged
            // project read grant before one can be attached.
            ["project:read".to_string()].to_vec()
        } else {
            server.scopes.clone()
        };
        if required_scopes
            .iter()
            .any(|scope| !granted_scopes.iter().any(|granted| granted == scope))
        {
            continue;
        }
        let Some(name) = server.name else {
            return Err(ApiError::BadRequest(
                "project MCP configuration unavailable".to_string(),
            ));
        };
        let Some(command) = server.command else {
            return Err(ApiError::BadRequest(
                "project MCP configuration unavailable".to_string(),
            ));
        };
        output.push(
            McpStdioServerConfig::new(name, command, server.args).map_err(ApiError::Adapter)?,
        );
    }
    Ok(output)
}

fn parse_project_mcp_config(text: &str) -> Result<ProjectMcpConfig, ()> {
    let mut config = ProjectMcpConfig::default();
    let mut section = String::new();
    let mut current_server = None;

    for raw_line in text.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("[[") {
            let table = line
                .strip_prefix("[[")
                .and_then(|value| value.strip_suffix("]]"));
            let Some(table) = table.map(str::trim) else {
                return Err(());
            };
            if is_mcp_array_table(table) {
                config.servers.push(ProjectMcpServerConfig {
                    enabled: true,
                    ..ProjectMcpServerConfig::default()
                });
                current_server = Some(config.servers.len() - 1);
                section = table.to_string();
            } else {
                current_server = None;
                section = table.to_string();
            }
            continue;
        }
        if line.starts_with('[') {
            let table = line
                .strip_prefix('[')
                .and_then(|value| value.strip_suffix(']'));
            let Some(table) = table.map(str::trim).filter(|value| !value.is_empty()) else {
                return Err(());
            };
            section = table.to_string();
            current_server = server_index_for_section(&config.servers, table);
            if current_server.is_none() {
                if let Some(name) = server_name_for_section(table) {
                    config.servers.push(ProjectMcpServerConfig {
                        name: Some(name),
                        enabled: true,
                        ..ProjectMcpServerConfig::default()
                    });
                    current_server = Some(config.servers.len() - 1);
                }
            }
            continue;
        }

        let Some((raw_key, raw_value)) = line.split_once('=') else {
            return Err(());
        };
        let key = raw_key.trim();
        let value = raw_value.trim();
        if key.is_empty() || !valid_config_key(key) || sensitive_config_key(key) {
            return Err(());
        }
        if let Some(index) = current_server {
            let server = config.servers.get_mut(index).ok_or(())?;
            match key {
                "name" => server.name = Some(parse_toml_string(value)?),
                "command" => server.command = Some(parse_toml_string(value)?),
                "args" => server.args = parse_toml_string_array(value)?,
                "scopes" | "required_scopes" | "allowed_scopes" => {
                    server.scopes = parse_scope_values(value)?
                }
                "scope" | "required_scope" => server.scopes = parse_scope_values(value)?,
                "enabled" => server.enabled = parse_toml_bool(value)?,
                _ => return Err(()),
            }
            continue;
        }

        if section == "mcp_servers" || section == "mcp.servers" {
            if value.starts_with('{') && value.ends_with('}') {
                config
                    .servers
                    .push(parse_inline_mcp_server(value, Some(key.to_string()))?);
                continue;
            }
            return Err(());
        }
        if section.is_empty() && key == "mcp_servers" {
            for server in parse_inline_mcp_server_array(value)? {
                config.servers.push(server);
            }
            continue;
        }

        if key == "auto_attach_mcp"
            && (section.is_empty() || section == "agent" || section == "launch" || section == "mcp")
        {
            config.auto_attach_mcp = Some(parse_toml_bool(value)?);
        }
    }
    Ok(config)
}

fn strip_toml_comment(line: &str) -> &str {
    let mut quoted = None;
    let mut escaped = false;
    for (index, character) in line.char_indices() {
        match (quoted, character) {
            (None, '#') => return &line[..index],
            (None, '"') | (None, '\'') => quoted = Some(character),
            (Some(delimiter), character) if character == delimiter && !escaped => quoted = None,
            _ => {}
        }
        escaped = character == '\\' && !escaped;
        if character != '\\' {
            escaped = false;
        }
    }
    line
}

fn valid_config_key(key: &str) -> bool {
    key.chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
}

fn sensitive_config_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    [
        "token",
        "secret",
        "password",
        "api_key",
        "private_key",
        "credential",
        "pairing_token",
    ]
    .iter()
    .any(|sensitive| key == *sensitive || key.contains(sensitive))
}

fn is_mcp_array_table(table: &str) -> bool {
    matches!(table, "mcp_servers" | "mcp.servers" | "mcp_server")
}

fn server_index_for_section(servers: &[ProjectMcpServerConfig], table: &str) -> Option<usize> {
    let name = server_name_for_section(table)?;
    servers
        .iter()
        .position(|server| server.name.as_deref() == Some(name.as_str()))
}

fn server_name_for_section(table: &str) -> Option<String> {
    let prefixes = ["mcp_servers.", "mcp.servers.", "mcp.", "mcp_server."];
    let prefix = prefixes.iter().find(|prefix| table.starts_with(**prefix))?;
    let name = table.strip_prefix(prefix)?;
    if name.is_empty() || name.contains('.') {
        return None;
    }
    Some(name.to_string())
}

fn parse_toml_bool(value: &str) -> Result<bool, ()> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(()),
    }
}

fn parse_toml_string(value: &str) -> Result<String, ()> {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        // JSON and TOML basic strings share the escaping used by config values
        // here.  Fall back to a small decoder for TOML's ``\'``-free strings.
        serde_json::from_str(value).map_err(|_| ())
    } else if value.len() >= 2 && value.starts_with('\'') && value.ends_with('\'') {
        Ok(value[1..value.len() - 1].to_string())
    } else {
        Err(())
    }
}

fn parse_toml_string_array(value: &str) -> Result<Vec<String>, ()> {
    if !(value.starts_with('[') && value.ends_with(']')) {
        return Err(());
    }
    let contents = &value[1..value.len() - 1];
    split_toml_items(contents)
        .into_iter()
        .filter(|item| !item.is_empty())
        .map(parse_toml_string)
        .collect()
}

fn parse_scope_values(value: &str) -> Result<Vec<String>, ()> {
    if value.starts_with('[') {
        return parse_toml_string_array(value);
    }
    let value = parse_toml_string(value)?;
    let scopes = value
        .split(|character: char| character.is_ascii_whitespace() || character == ',')
        .filter(|scope| !scope.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    if scopes.is_empty() {
        Err(())
    } else {
        Ok(scopes)
    }
}

fn parse_inline_mcp_server(
    value: &str,
    default_name: Option<String>,
) -> Result<ProjectMcpServerConfig, ()> {
    if !(value.starts_with('{') && value.ends_with('}')) {
        return Err(());
    }
    let mut server = ProjectMcpServerConfig {
        name: default_name,
        enabled: true,
        ..ProjectMcpServerConfig::default()
    };
    for item in split_toml_items(&value[1..value.len() - 1]) {
        if item.is_empty() {
            continue;
        }
        let Some((raw_key, raw_value)) = item.split_once('=') else {
            return Err(());
        };
        let key = raw_key.trim();
        let value = raw_value.trim();
        if !valid_config_key(key) || sensitive_config_key(key) {
            return Err(());
        }
        match key {
            "name" => server.name = Some(parse_toml_string(value)?),
            "command" => server.command = Some(parse_toml_string(value)?),
            "args" => server.args = parse_toml_string_array(value)?,
            "scopes" | "required_scopes" | "allowed_scopes" => {
                server.scopes = parse_scope_values(value)?
            }
            "scope" | "required_scope" => server.scopes = parse_scope_values(value)?,
            "enabled" => server.enabled = parse_toml_bool(value)?,
            _ => return Err(()),
        }
    }
    Ok(server)
}

fn parse_inline_mcp_server_array(value: &str) -> Result<Vec<ProjectMcpServerConfig>, ()> {
    if !(value.starts_with('[') && value.ends_with(']')) {
        return Err(());
    }
    split_toml_items(&value[1..value.len() - 1])
        .into_iter()
        .filter(|item| !item.is_empty())
        .map(|item| parse_inline_mcp_server(item, None))
        .collect()
}

fn split_toml_items(value: &str) -> Vec<&str> {
    let mut output = Vec::new();
    let mut start = 0;
    let mut quoted = None;
    let mut escaped = false;
    let mut depth = 0_u32;
    for (index, character) in value.char_indices() {
        match (quoted, character) {
            (None, '"') | (None, '\'') => quoted = Some(character),
            (Some(delimiter), character) if character == delimiter && !escaped => quoted = None,
            (None, '[' | '{') => depth += 1,
            (None, ']' | '}') if depth > 0 => depth -= 1,
            (None, ',') if depth == 0 => {
                output.push(value[start..index].trim());
                start = index + character.len_utf8();
            }
            _ => {}
        }
        escaped = character == '\\' && !escaped;
        if character != '\\' {
            escaped = false;
        }
    }
    output.push(value[start..].trim());
    output
}

pub(crate) async fn launch_run(
    state: AppState,
    run_id: RunId,
    command: String,
    args: Vec<String>,
    use_pty: bool,
    initial_input: Option<String>,
    request_id: Uuid,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    launch_run_with_diagnostics(
        state,
        run_id,
        command,
        args,
        use_pty,
        initial_input,
        LaunchDiagnostics::default(),
        request_id,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn launch_run_with_diagnostics(
    state: AppState,
    run_id: RunId,
    command: String,
    args: Vec<String>,
    use_pty: bool,
    initial_input: Option<String>,
    launch_diagnostics: LaunchDiagnostics,
    request_id: Uuid,
    operation_context: Option<RunOperationContext>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let run = state.database.get_run(run_id)?;
    let operation_context = match operation_context {
        Some(operation_context) => operation_context,
        None => {
            let operation = create_run_operation(
                &state.database,
                request_id,
                "run.start",
                &run,
                run_operation_intent(run.id, "start", use_pty, args.len()),
            )?;
            if matches!(operation.status, agentd_storage::OperationStatus::Succeeded) {
                let mut response = operation_receipt(&operation);
                response["run"] = json!(run);
                if let Some(process_id) =
                    process_id_from_external_ref(operation.external_ref.as_deref())
                {
                    response["process_id"] = json!(process_id);
                }
                return Ok((StatusCode::OK, Json(response)));
            }
            if matches!(operation.status, agentd_storage::OperationStatus::Running) {
                let mut response = operation_receipt(&operation);
                response["run"] = json!(run);
                return Ok((StatusCode::ACCEPTED, Json(response)));
            }
            RunOperationContext {
                operation: state
                    .database
                    .claim_operation(operation.id, operation.version)?,
                settle: true,
                external_ref_prefix: None,
            }
        }
    };
    if run.process_id.is_some()
        && matches!(
            run.status,
            agentd_domain::RunStatus::Starting | agentd_domain::RunStatus::Running
        )
    {
        let operation = state.database.needs_reconcile_operation(
            operation_context.operation.id,
            operation_context.operation.version,
            "run_already_active",
        )?;
        let mut response = operation_receipt(&operation);
        response["run"] = json!(run);
        return Ok((StatusCode::ACCEPTED, Json(response)));
    }
    let project = match state.database.get_project(run.project_id) {
        Ok(project) => project,
        Err(error) => {
            fail_run_operation(
                &state.database,
                &operation_context,
                "run_project_lookup_failed",
            );
            return Err(ApiError::Storage(error));
        }
    };
    let starting = match state.database.update_run(
        run.id,
        run.version,
        agentd_domain::RunStatus::Starting,
        None,
    ) {
        Ok(starting) => starting,
        Err(error) => {
            fail_run_operation(
                &state.database,
                &operation_context,
                "run_start_persist_failed",
            );
            return Err(ApiError::Storage(error));
        }
    };
    let working_directory = run
        .worktree_path
        .as_deref()
        .unwrap_or(project.root_path.as_str());
    let process_id = if use_pty {
        state
            .processes
            .spawn_pty_with_env_redacted(
                Some(run.id),
                &command,
                &args,
                working_directory,
                TerminalSize::default(),
                &launch_diagnostics.env,
                &launch_diagnostics.redacted_values,
            )
            .await
    } else {
        state
            .processes
            .spawn_with_env_redacted(
                Some(run.id),
                &command,
                &args,
                working_directory,
                &launch_diagnostics.env,
                &launch_diagnostics.redacted_values,
            )
            .await
    };
    let process_id = match process_id {
        Ok(process_id) => process_id,
        Err(_error) => {
            if let Ok(failed) = state.database.update_run(
                starting.id,
                starting.version,
                agentd_domain::RunStatus::Failed,
                None,
            ) {
                update_worktree_status_for_run(&state.database, &failed, WorktreeStatus::Retained);
            }
            if operation_context.settle {
                let _ = state.database.fail_operation(
                    operation_context.operation.id,
                    operation_context.operation.version,
                    "run_spawn_failed",
                );
            }
            tracing::warn!(
                run_id = %run_id,
                error_code = "run_spawn_failed",
                "run process spawn failed"
            );
            return Err(run_process_failure());
        }
    };
    let running = match state.database.update_run(
        starting.id,
        starting.version,
        agentd_domain::RunStatus::Running,
        Some(process_id),
    ) {
        Ok(running) => running,
        Err(error) => {
            let _ = state.processes.stop(process_id).await;
            if operation_context.settle {
                let _ = state.database.needs_reconcile_operation(
                    operation_context.operation.id,
                    operation_context.operation.version,
                    "run_persist_failed",
                );
            }
            tracing::error!(
                run_id = %run_id,
                error_code = "run_persist_failed",
                "run state persistence failed after process spawn"
            );
            return Err(ApiError::Storage(error));
        }
    };
    if let Err(error) = update_task_status_for_run(&state.database, &running, TaskStatus::Running) {
        let _ = state.processes.stop(process_id).await;
        let _ = state.database.update_run(
            running.id,
            running.version,
            agentd_domain::RunStatus::Failed,
            Some(process_id),
        );
        if operation_context.settle {
            let _ = state.database.needs_reconcile_operation(
                operation_context.operation.id,
                operation_context.operation.version,
                "run_task_persist_failed",
            );
        }
        tracing::error!(
            run_id = %run_id,
            error_code = "run_task_persist_failed",
            "run task state persistence failed"
        );
        return Err(ApiError::Storage(error));
    }
    update_worktree_status_for_run(&state.database, &running, WorktreeStatus::Active);
    let message_events = match state.processes.subscribe(process_id).await {
        Ok(events) => events,
        Err(_error) => {
            let _ = state.processes.stop(process_id).await;
            if operation_context.settle {
                let _ = state.database.needs_reconcile_operation(
                    operation_context.operation.id,
                    operation_context.operation.version,
                    "run_subscribe_failed",
                );
            }
            tracing::warn!(
                run_id = %run_id,
                error_code = "run_subscribe_failed",
                "run process subscription failed"
            );
            return Err(run_process_failure());
        }
    };
    spawn_run_message_persister(
        state.database.clone(),
        state.processes.clone(),
        running.id,
        process_id,
        message_events,
    );
    spawn_run_reconciler(
        state.database.clone(),
        state.processes.clone(),
        running.id,
        process_id,
    );
    if let Some(input) = initial_input {
        if let Err(_error) = state.processes.send(process_id, input.as_bytes()).await {
            let _ = state.processes.stop(process_id).await;
            if operation_context.settle {
                let _ = state.database.needs_reconcile_operation(
                    operation_context.operation.id,
                    operation_context.operation.version,
                    "run_input_failed",
                );
            }
            tracing::warn!(
                run_id = %run_id,
                error_code = "run_input_failed",
                "run initial input failed"
            );
            return Err(run_process_failure());
        }
    }
    let operation = if operation_context.settle {
        match state.database.succeed_operation(
            operation_context.operation.id,
            operation_context.operation.version,
            operation_external_ref(
                operation_context.external_ref_prefix,
                running.id,
                process_id,
            ),
        ) {
            Ok(operation) => operation,
            Err(error) => {
                let _ = state.database.needs_reconcile_operation(
                    operation_context.operation.id,
                    operation_context.operation.version,
                    "run_operation_settle_failed",
                );
                tracing::error!(
                    run_id = %run_id,
                    error_code = "run_operation_settle_failed",
                    "run operation settlement failed"
                );
                return Err(ApiError::Storage(error));
            }
        }
    } else {
        operation_context.operation
    };
    let mut response = json!({
        "run": running,
        "process_id": process_id,
        "pty": use_pty,
        "operation_id": operation.id,
        "request_id": operation.request_id,
        "operation_status": operation.status,
    });
    if !launch_diagnostics.warnings.is_empty() {
        response["launch_warnings"] = json!(launch_diagnostics.warnings);
    }
    Ok((StatusCode::CREATED, Json(response)))
}

async fn resolve_secret_env_refs(
    state: &AppState,
    bindings: &[SecretEnvBinding],
) -> Result<Vec<(String, String)>, ApiError> {
    if bindings.is_empty() {
        return Ok(Vec::new());
    }
    let secrets_root = state
        .artifact_root
        .parent()
        .unwrap_or_else(|| FsPath::new("."))
        .join("secrets");
    let directory_metadata = tokio::fs::symlink_metadata(&secrets_root)
        .await
        .map_err(|_| ApiError::BadRequest("secret reference unavailable".to_string()))?;
    if directory_metadata.file_type().is_symlink()
        || !directory_metadata.is_dir()
        || !has_private_mode(&directory_metadata, 0o700)
    {
        return Err(ApiError::BadRequest(
            "secret reference unavailable".to_string(),
        ));
    }

    let mut resolved = Vec::with_capacity(bindings.len());
    for binding in bindings {
        if !valid_secret_env_key(&binding.env_key) {
            return Err(ApiError::BadRequest(
                "invalid secret environment binding".to_string(),
            ));
        }
        if !valid_secret_name(&binding.secret_name) {
            return Err(ApiError::BadRequest("invalid secret reference".to_string()));
        }
        let path = secrets_root.join(&binding.secret_name);
        let metadata = tokio::fs::symlink_metadata(&path)
            .await
            .map_err(|_| ApiError::BadRequest("secret reference unavailable".to_string()))?;
        if metadata.file_type().is_symlink()
            || !metadata.is_file()
            || !has_private_mode(&metadata, 0o600)
        {
            return Err(ApiError::BadRequest(
                "secret reference unavailable".to_string(),
            ));
        }
        let value = tokio::fs::read(&path)
            .await
            .map_err(|_| ApiError::BadRequest("secret reference unavailable".to_string()))?;
        let value = String::from_utf8(value)
            .map_err(|_| ApiError::BadRequest("secret reference unavailable".to_string()))?;
        resolved.push((binding.env_key.clone(), value));
    }
    Ok(resolved)
}

fn valid_secret_env_key(key: &str) -> bool {
    !key.is_empty() && !key.contains('=') && !key.chars().any(char::is_control)
}

fn valid_secret_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains("..")
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        })
}

#[cfg(unix)]
fn has_private_mode(metadata: &std::fs::Metadata, expected: u32) -> bool {
    use std::os::unix::fs::PermissionsExt;

    metadata.permissions().mode() & 0o777 == expected
}

#[cfg(not(unix))]
fn has_private_mode(_metadata: &std::fs::Metadata, _expected: u32) -> bool {
    true
}

pub(crate) fn spawn_run_message_persister(
    database: Arc<Database>,
    processes: ProcessManager,
    run_id: RunId,
    process_id: ProcessId,
    mut events: tokio::sync::broadcast::Receiver<ProcessEvent>,
) {
    tokio::spawn(async move {
        let mut persistence = OutputPersistenceState::default();
        if let Ok(chunks) = processes.output(process_id).await {
            for chunk in chunks {
                persist_agent_output_with_state(&database, run_id, chunk, &mut persistence);
            }
        }
        loop {
            match events.recv().await {
                Ok(ProcessEvent::Output(chunk)) => {
                    persist_agent_output_with_state(&database, run_id, chunk, &mut persistence);
                }
                Ok(ProcessEvent::Exited { .. })
                | Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    if let Ok(chunks) = processes.output(process_id).await {
                        for chunk in chunks {
                            persist_agent_output_with_state(
                                &database,
                                run_id,
                                chunk,
                                &mut persistence,
                            );
                        }
                    }
                }
                Ok(ProcessEvent::Started { .. }) => {}
            }
        }
    });
}

const MAX_TRACKED_OUTPUT_LOSSES: usize = 32;

#[derive(Debug, Default)]
struct OutputPersistenceState {
    /// The highest output sequence whose Agent message was acknowledged by
    /// storage.  This is intentionally process-local because the message
    /// source_sequence remains the durable cursor exposed to clients.
    last_acknowledged_sequence: Option<u64>,
    /// A bounded cache prevents replaying a known-lost chunk from repeatedly
    /// attempting the same write while the process output remains buffered.
    lost_sequences: VecDeque<u64>,
    /// At most one fixed error marker or reconciliation operation is attempted
    /// for a persister lifetime.  Marker writes must never call the persister
    /// recursively.
    failure_reported: bool,
}

impl OutputPersistenceState {
    fn has_acknowledged(&self, sequence: u64) -> bool {
        self.last_acknowledged_sequence
            .is_some_and(|last| sequence <= last)
    }

    fn acknowledge(&mut self, sequence: u64) {
        self.last_acknowledged_sequence = Some(
            self.last_acknowledged_sequence
                .map_or(sequence, |last| last.max(sequence)),
        );
        self.lost_sequences.retain(|lost| *lost > sequence);
    }

    fn remember_loss(&mut self, sequence: u64) {
        if self.lost_sequences.contains(&sequence) {
            return;
        }
        if self.lost_sequences.len() >= MAX_TRACKED_OUTPUT_LOSSES {
            self.lost_sequences.pop_front();
        }
        self.lost_sequences.push_back(sequence);
    }

    fn is_known_loss(&self, sequence: u64) -> bool {
        self.lost_sequences.contains(&sequence)
    }
}

/// Persist one output chunk while keeping replay and failure handling bounded.
/// This wrapper is useful for callers and tests that process a single chunk.
#[cfg(test)]
pub(crate) fn persist_agent_output(database: &Database, run_id: RunId, chunk: OutputChunk) {
    persist_agent_output_with_state(
        database,
        run_id,
        chunk,
        &mut OutputPersistenceState::default(),
    );
}

fn persist_agent_output_with_state(
    database: &Database,
    run_id: RunId,
    chunk: OutputChunk,
    state: &mut OutputPersistenceState,
) {
    persist_agent_output_with_state_inner(database, run_id, chunk, state, false);
}

#[cfg(test)]
pub(crate) fn persist_agent_output_forced_failure(
    database: &Database,
    run_id: RunId,
    chunk: OutputChunk,
) {
    persist_agent_output_with_state_inner(
        database,
        run_id,
        chunk,
        &mut OutputPersistenceState::default(),
        true,
    );
}

fn persist_agent_output_with_state_inner(
    database: &Database,
    run_id: RunId,
    chunk: OutputChunk,
    state: &mut OutputPersistenceState,
    force_failure: bool,
) {
    if state.is_known_loss(chunk.sequence) || state.has_acknowledged(chunk.sequence) {
        return;
    }
    let body = String::from_utf8_lossy(&chunk.data).into_owned();
    if body.is_empty() {
        state.acknowledge(chunk.sequence);
        return;
    }

    if force_failure {
        record_output_persistence_failure(database, run_id, chunk.sequence, state);
        return;
    }

    match database.create_run_message(run_id, MessageRole::Agent, body, Some(chunk.sequence)) {
        Ok(message) if message.role == MessageRole::Agent => {
            state.acknowledge(chunk.sequence);
        }
        Ok(message)
            if message.role == MessageRole::System && message.body == RUN_OUTPUT_ERROR_BODY =>
        {
            // A replay found the durable loss marker for this sequence.  Do
            // not treat the marker as output, and do not try to write it again.
            state.remember_loss(chunk.sequence);
            state.failure_reported = true;
        }
        Ok(_) | Err(_) => {
            record_output_persistence_failure(database, run_id, chunk.sequence, state);
        }
    }
}

pub(crate) const RUN_OUTPUT_ERROR_BODY: &str = "run error: bot_run_output_write_failed";

fn record_output_persistence_failure(
    database: &Database,
    run_id: RunId,
    sequence: u64,
    state: &mut OutputPersistenceState,
) {
    state.remember_loss(sequence);
    if state.failure_reported {
        return;
    }
    state.failure_reported = true;

    // Keep the diagnostic stable and free of storage details, paths, secrets,
    // and output bytes.  The process manager still retains the chunk for
    // terminal replay even when this marker cannot be written.
    tracing::error!(
        run_id = %run_id,
        output_sequence = sequence,
        error_code = "run_output_persist_failed",
        "run output persistence failed"
    );

    let already_reported = database
        .list_run_messages(run_id)
        .map(|messages| {
            messages.iter().any(|message| {
                message.role == MessageRole::System && message.body == RUN_OUTPUT_ERROR_BODY
            })
        })
        .unwrap_or(false);
    if already_reported {
        return;
    }

    // source_sequence is the durable loss marker used by snapshots and run
    // message replay.  SQLite stores it as a signed integer, so an injected
    // out-of-range sequence falls back to a marker without a sequence rather
    // than exposing an unbounded or invalid storage error.
    let marker_sequence = i64::try_from(sequence).ok().map(|_| sequence);
    if let Ok(marker) = database.create_run_message(
        run_id,
        MessageRole::System,
        RUN_OUTPUT_ERROR_BODY.to_string(),
        marker_sequence,
    ) {
        // A concurrent persister may have won the source-sequence race with an
        // Agent message.  In that case the output is acknowledged after all.
        if marker.role == MessageRole::Agent {
            state.acknowledge(sequence);
            return;
        }
        if marker.role == MessageRole::System && marker.body == RUN_OUTPUT_ERROR_BODY {
            return;
        }
    }

    // A failure caused by the source-sequence constraint should still leave a
    // safe marker.  The marker body remains fixed and carries no output.
    if marker_sequence.is_some()
        && database
            .create_run_message(
                run_id,
                MessageRole::System,
                RUN_OUTPUT_ERROR_BODY.to_string(),
                None,
            )
            .is_ok()
    {
        return;
    }

    // If the fixed message cannot be written, preserve the loss as an
    // idempotent operation requiring reconciliation.  This operation contains
    // only IDs and a sequence number, so it is safe to expose in snapshots and
    // event replay.  All storage errors are intentionally ignored here.
    record_output_persistence_needs_reconcile(database, run_id, sequence);
}

pub(crate) fn record_output_persistence_needs_reconcile(
    database: &Database,
    run_id: RunId,
    sequence: u64,
) {
    let Ok(run) = database.get_run(run_id) else {
        return;
    };
    let operation = match create_run_operation(
        database,
        derived_request_id(run_id, "run.output-persist"),
        "run.output-persist",
        &run,
        json!({
            "run_id": run_id,
            "operation": "output_persist",
            "lost_sequence": sequence,
        }),
    ) {
        Ok(operation) => operation,
        Err(_) => return,
    };
    let operation = match operation.status {
        agentd_storage::OperationStatus::Pending | agentd_storage::OperationStatus::Failed => {
            database
                .claim_operation(operation.id, operation.version)
                .ok()
        }
        agentd_storage::OperationStatus::Running => Some(operation),
        agentd_storage::OperationStatus::NeedsReconcile
        | agentd_storage::OperationStatus::Succeeded => None,
    };
    if let Some(operation) = operation {
        let _ = database.needs_reconcile_operation(
            operation.id,
            operation.version,
            "run_output_persist_failed",
        );
    }
}

pub(crate) fn spawn_run_reconciler(
    database: Arc<Database>,
    processes: ProcessManager,
    run_id: RunId,
    process_id: ProcessId,
) {
    tokio::spawn(async move {
        let Ok(status) = processes.wait(process_id).await else {
            mark_process_needs_reconcile(&database, run_id, process_id, "process_lost");
            return;
        };
        reconcile_run(&database, run_id, process_id, status);
    });
}

/// Record an unknown process outcome without attempting to launch anything.
/// The derived request ID makes repeated waiter failures and host-startup
/// recovery converge on one operation record.
pub(crate) fn mark_process_needs_reconcile(
    database: &Database,
    run_id: RunId,
    process_id: ProcessId,
    error_code: &'static str,
) {
    let Ok(run) = database.get_run(run_id) else {
        return;
    };
    let operation = match create_run_operation(
        database,
        derived_request_id(run_id, "run.reconcile"),
        "run.reconcile",
        &run,
        json!({
            "run_id": run_id,
            "process_id": process_id,
            "operation": "reconcile",
        }),
    ) {
        Ok(operation) => operation,
        Err(_) => return,
    };
    let operation = match operation.status {
        agentd_storage::OperationStatus::Pending
        | agentd_storage::OperationStatus::Failed
        | agentd_storage::OperationStatus::NeedsReconcile => database
            .claim_operation(operation.id, operation.version)
            .ok(),
        agentd_storage::OperationStatus::Running => Some(operation),
        agentd_storage::OperationStatus::Succeeded => None,
    };
    if let Some(operation) = operation {
        let _ = database.needs_reconcile_operation(operation.id, operation.version, error_code);
    }
}

fn reconcile_run(
    database: &Database,
    run_id: RunId,
    process_id: ProcessId,
    process_status: ProcessStatus,
) {
    let Some(next_status) = run_status_for_process(process_status) else {
        return;
    };
    let Ok(run) = database.get_run(run_id) else {
        return;
    };

    // stop_run_inner persists cancellation before the process waiter wakes up.
    // Reconcile that already-terminal state here so cancelled runs get the
    // same journal treatment as runs transitioned by this function.
    if !matches!(
        run.status,
        agentd_domain::RunStatus::Starting | agentd_domain::RunStatus::Running
    ) {
        if matches!(
            run.status,
            agentd_domain::RunStatus::Completed
                | agentd_domain::RunStatus::Failed
                | agentd_domain::RunStatus::Cancelled
        ) {
            record_run_journal_or_report(database, &run, process_status);
        }
        return;
    }

    let Ok(updated) = database.update_run(run.id, run.version, next_status, Some(process_id))
    else {
        return;
    };
    let task_status = match next_status {
        agentd_domain::RunStatus::Completed => Some(TaskStatus::Review),
        agentd_domain::RunStatus::Failed => Some(TaskStatus::Failed),
        _ => None,
    };
    if let Some(task_status) = task_status {
        let _ = update_task_status_for_run(database, &updated, task_status);
    }
    let worktree_status = match next_status {
        agentd_domain::RunStatus::Completed => WorktreeStatus::Review,
        agentd_domain::RunStatus::Cancelled | agentd_domain::RunStatus::Failed => {
            WorktreeStatus::Retained
        }
        _ => return,
    };
    update_worktree_status_for_run(database, &updated, worktree_status);
    record_run_journal_or_report(database, &updated, process_status);
}

fn run_status_for_process(status: ProcessStatus) -> Option<agentd_domain::RunStatus> {
    match status {
        ProcessStatus::Exited(Some(0)) => Some(agentd_domain::RunStatus::Completed),
        ProcessStatus::Stopped => Some(agentd_domain::RunStatus::Cancelled),
        ProcessStatus::Exited(_) | ProcessStatus::Failed => Some(agentd_domain::RunStatus::Failed),
        ProcessStatus::Starting | ProcessStatus::Running => None,
    }
}

fn run_status_label(status: agentd_domain::RunStatus) -> &'static str {
    match status {
        agentd_domain::RunStatus::Queued => "queued",
        agentd_domain::RunStatus::Starting => "starting",
        agentd_domain::RunStatus::Running => "running",
        agentd_domain::RunStatus::WaitingUser => "waiting_user",
        agentd_domain::RunStatus::Completed => "completed",
        agentd_domain::RunStatus::Failed => "failed",
        agentd_domain::RunStatus::CancelRequested => "cancel_requested",
        agentd_domain::RunStatus::Cancelled => "cancelled",
    }
}

fn run_journal_summary(
    run_status: agentd_domain::RunStatus,
    process_status: ProcessStatus,
) -> String {
    let result = match process_status {
        ProcessStatus::Exited(Some(code)) => format!("exit_code={code}"),
        ProcessStatus::Exited(None) => "exit_code=unknown".to_string(),
        ProcessStatus::Stopped => "stopped".to_string(),
        ProcessStatus::Failed => "process_failed".to_string(),
        ProcessStatus::Starting | ProcessStatus::Running => "process_incomplete".to_string(),
    };
    // record_bot_run_journal resolves the persisted task title and status,
    // bounds and sanitizes the summary, and appends the run marker atomically.
    format!("status={} result={result}", run_status_label(run_status))
}

const RUN_JOURNAL_ERROR_BODY: &str = "run error: bot_run_journal_write_failed";

fn record_run_journal_or_report(
    database: &Database,
    run: &agentd_domain::BotRun,
    process_status: ProcessStatus,
) {
    let summary = run_journal_summary(run.status, process_status);
    if database.record_bot_run_journal(run.id, &summary).is_ok() {
        return;
    }

    // Keep the terminal run state authoritative while publishing a bounded,
    // stable error message. create_run_message also emits the normal persisted
    // message event with the run ID, without putting a storage error string in
    // the event payload.
    tracing::error!(
        run_id = %run.id,
        error_code = "bot_run_journal_write_failed",
        "run journal write failed"
    );
    let already_reported = database
        .list_run_messages(run.id)
        .map(|messages| {
            messages.iter().any(|message| {
                message.role == MessageRole::System && message.body == RUN_JOURNAL_ERROR_BODY
            })
        })
        .unwrap_or(false);
    if already_reported {
        return;
    }
    if database
        .create_run_message(
            run.id,
            MessageRole::System,
            RUN_JOURNAL_ERROR_BODY.to_string(),
            None,
        )
        .is_err()
    {
        tracing::error!(
            run_id = %run.id,
            error_code = "bot_run_journal_error_event_failed",
            "run journal error event failed"
        );
    }
}

pub(crate) fn update_task_status_for_run(
    database: &Database,
    run: &agentd_domain::BotRun,
    next_status: TaskStatus,
) -> Result<(), StorageError> {
    let task = database.get_task(run.task_id)?;
    if task.status == next_status {
        return Ok(());
    }
    if matches!(
        (task.status, next_status),
        (TaskStatus::Dispatching, TaskStatus::Running)
            | (TaskStatus::Running, TaskStatus::Review | TaskStatus::Failed)
    ) {
        database.transition_task(task.id, task.version, next_status)?;
    }
    Ok(())
}

pub(crate) fn update_worktree_status_for_run(
    database: &Database,
    run: &agentd_domain::BotRun,
    status: WorktreeStatus,
) {
    let Some(path) = run.worktree_path.as_deref() else {
        return;
    };
    let Ok(Some(worktree)) = database.get_worktree_by_path(run.project_id, path) else {
        return;
    };
    if worktree.status == status {
        return;
    }
    let _ = database.update_worktree_status(worktree.id, worktree.version, status);
}

pub(crate) async fn stop_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "run:control")?;
    let request_id = request_id_from_headers(&headers, None, Uuid::new_v4())?;
    let (run, operation) = stop_run_with_request_id(&state, run_id, request_id).await?;
    let mut response = operation_receipt(&operation);
    response["run"] = json!(run);
    Ok(Json(response))
}

pub(crate) async fn stop_run_inner(
    state: &AppState,
    run_id: RunId,
) -> Result<agentd_domain::BotRun, ApiError> {
    let (run, _) =
        stop_run_with_request_id(state, run_id, derived_request_id(run_id, "run.stop")).await?;
    Ok(run)
}

pub(crate) async fn stop_run_with_request_id(
    state: &AppState,
    run_id: RunId,
    request_id: Uuid,
) -> Result<(agentd_domain::BotRun, agentd_storage::OperationRecord), ApiError> {
    let run = state.database.get_run(run_id)?;
    let operation = create_run_operation(
        &state.database,
        request_id,
        "run.stop",
        &run,
        run_operation_intent(run.id, "stop", false, 0),
    )?;
    if matches!(operation.status, agentd_storage::OperationStatus::Succeeded) {
        return Ok((run, operation));
    }
    if matches!(operation.status, agentd_storage::OperationStatus::Running) {
        return Ok((run, operation));
    }
    let operation = state
        .database
        .claim_operation(operation.id, operation.version)?;
    if matches!(
        run.status,
        agentd_domain::RunStatus::Completed
            | agentd_domain::RunStatus::Failed
            | agentd_domain::RunStatus::Cancelled
    ) {
        let operation = state
            .database
            .succeed_operation_without_ref(operation.id, operation.version)?;
        return Ok((run, operation));
    }
    let process_id = run.process_id.ok_or_else(|| {
        let _ = state.database.needs_reconcile_operation(
            operation.id,
            operation.version,
            "run_process_missing",
        );
        run_process_failure()
    })?;

    // Persist cancellation intent before touching the process manager.  A
    // waiter may race this update and settle the run, so every later update is
    // optimistic and treats an already terminal run as the idempotent result.
    let cancellation_requested = if run.status == agentd_domain::RunStatus::CancelRequested {
        run
    } else {
        match state.database.update_run(
            run.id,
            run.version,
            agentd_domain::RunStatus::CancelRequested,
            Some(process_id),
        ) {
            Ok(updated) => updated,
            Err(error) => {
                let _ = state.database.needs_reconcile_operation(
                    operation.id,
                    operation.version,
                    "run_cancel_persist_failed",
                );
                return Err(ApiError::Storage(error));
            }
        }
    };

    if let Err(_error) = state.processes.stop(process_id).await {
        let _ = state.database.needs_reconcile_operation(
            operation.id,
            operation.version,
            "run_stop_unknown",
        );
        tracing::warn!(
            run_id = %run_id,
            error_code = "run_stop_unknown",
            "run process stop could not be confirmed"
        );
        return Err(run_process_failure());
    }

    let updated = match state.database.update_run(
        cancellation_requested.id,
        cancellation_requested.version,
        agentd_domain::RunStatus::Cancelled,
        Some(process_id),
    ) {
        Ok(updated) => updated,
        Err(StorageError::VersionConflict { .. }) => {
            let latest = state.database.get_run(run_id)?;
            if matches!(
                latest.status,
                agentd_domain::RunStatus::Completed
                    | agentd_domain::RunStatus::Failed
                    | agentd_domain::RunStatus::Cancelled
            ) {
                latest
            } else {
                let _ = state.database.needs_reconcile_operation(
                    operation.id,
                    operation.version,
                    "run_cancel_persist_failed",
                );
                return Err(ApiError::Storage(StorageError::VersionConflict {
                    kind: "run",
                    id: run_id.to_string(),
                    expected: cancellation_requested.version,
                    actual: latest.version,
                }));
            }
        }
        Err(error) => {
            let _ = state.database.needs_reconcile_operation(
                operation.id,
                operation.version,
                "run_cancel_persist_failed",
            );
            return Err(ApiError::Storage(error));
        }
    };
    let operation = state.database.succeed_operation(
        operation.id,
        operation.version,
        process_id.to_string(),
    )?;
    Ok((updated, operation))
}

pub(crate) async fn send_run_input(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
    Json(request): Json<RunInputRequest>,
) -> Result<StatusCode, ApiError> {
    authenticate(&headers, &state, "terminal:operate")?;
    let run = state.database.get_run(run_id)?;
    let process_id = run
        .process_id
        .ok_or_else(|| ApiError::BadRequest("run has no process".to_string()))?;
    state
        .processes
        .send(process_id, request.input.as_bytes())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn resize_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
    Json(request): Json<ResizeRunRequest>,
) -> Result<StatusCode, ApiError> {
    authenticate(&headers, &state, "terminal:operate")?;
    let run = state.database.get_run(run_id)?;
    let process_id = run
        .process_id
        .ok_or_else(|| ApiError::BadRequest("run has no process".to_string()))?;
    state
        .processes
        .resize(
            process_id,
            TerminalSize {
                rows: request.rows,
                cols: request.cols,
                pixel_width: request.pixel_width,
                pixel_height: request.pixel_height,
            },
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn read_run_output(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
) -> Result<Json<RunOutputResponse>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    let run = state.database.get_run(run_id)?;
    let process_id = run
        .process_id
        .ok_or_else(|| ApiError::BadRequest("run has no process".to_string()))?;
    Ok(Json(RunOutputResponse {
        process_id,
        status: state.processes.status(process_id).await?,
        chunks: state.processes.output(process_id).await?,
    }))
}

#[cfg(test)]
mod launch_config_tests {
    use super::*;

    #[test]
    fn parses_named_and_array_mcp_tables() {
        let config = parse_project_mcp_config(
            r#"auto_attach_mcp = true

[mcp_servers.repo]
command = "repo-mcp"
args = ["--root", "project"]
required_scope = "project:read task:write"

[[mcp.servers]]
name = "search"
command = "search-mcp"
args = []
scopes = ["project:read"]
"#,
        )
        .expect("MCP config parses");
        assert_eq!(config.auto_attach_mcp, Some(true));
        assert_eq!(config.servers.len(), 2);
        assert_eq!(config.servers[0].name.as_deref(), Some("repo"));
        assert_eq!(
            config.servers[0].scopes,
            vec!["project:read".to_string(), "task:write".to_string()]
        );
        assert_eq!(config.servers[1].name.as_deref(), Some("search"));
    }

    #[test]
    fn rejects_malformed_and_sensitive_project_mcp_values() {
        assert!(parse_project_mcp_config("[mcp_servers.repo\ncommand = \"mcp\"").is_err());
        assert!(parse_project_mcp_config("[mcp_servers.repo]\nsecret = \"hidden\"").is_err());
    }

    #[test]
    fn project_auto_attach_false_is_preserved_for_launch_gate() {
        let config = parse_project_mcp_config(
            "auto_attach_mcp = false\n[mcp_servers.repo]\ncommand = \"mcp\"",
        )
        .expect("MCP config parses");
        assert_eq!(config.auto_attach_mcp, Some(false));
        assert_eq!(config.servers[0].name.as_deref(), Some("repo"));
    }
}

#[cfg(test)]
mod reconcile_tests {
    use super::*;

    fn running_run(
        database: &Database,
        task_title: String,
    ) -> (agentd_domain::BotId, agentd_domain::BotRun, ProcessId) {
        let project = database
            .create_project(
                "reconcile-project".to_string(),
                "/tmp/reconcile".to_string(),
            )
            .expect("project creates");
        let bot = database
            .create_bot(
                project.id,
                "worker".to_string(),
                "developer".to_string(),
                AgentKind::Custom,
                String::new(),
            )
            .expect("bot creates");
        let task = database
            .create_task(project.id, task_title, String::new(), Some(bot.id))
            .expect("task creates");
        let task = database
            .transition_task(task.id, task.version, TaskStatus::Ready)
            .expect("task becomes ready");
        let (dispatched_task, run) = database
            .dispatch_task(project.id, task.id, bot.id, None)
            .expect("run dispatches");
        let process_id = Uuid::new_v4();
        let starting = database
            .update_run(
                run.id,
                run.version,
                agentd_domain::RunStatus::Starting,
                Some(process_id),
            )
            .expect("run starts");
        let running = database
            .update_run(
                starting.id,
                starting.version,
                agentd_domain::RunStatus::Running,
                Some(process_id),
            )
            .expect("run becomes active");
        database
            .transition_task(
                dispatched_task.id,
                dispatched_task.version,
                TaskStatus::Running,
            )
            .expect("task becomes active");
        (bot.id, running, process_id)
    }

    #[test]
    fn reconcile_records_completed_failed_and_cancelled_journals_once() {
        let cases = [
            (
                ProcessStatus::Exited(Some(0)),
                agentd_domain::RunStatus::Completed,
                "[status:completed]",
                "result=exit_code=0",
            ),
            (
                ProcessStatus::Exited(Some(9)),
                agentd_domain::RunStatus::Failed,
                "[status:failed]",
                "result=exit_code=9",
            ),
            (
                ProcessStatus::Stopped,
                agentd_domain::RunStatus::Cancelled,
                "[status:cancelled]",
                "result=stopped",
            ),
        ];

        for (process_status, expected_status, status_marker, result_marker) in cases {
            let database = Database::open_in_memory().expect("database opens");
            let (bot_id, run, process_id) = running_run(&database, "journal task".to_string());
            reconcile_run(&database, run.id, process_id, process_status);

            let updated = database.get_run(run.id).expect("run loads");
            assert_eq!(updated.status, expected_status);
            let notes = database
                .list_bot_memory_notes(bot_id)
                .expect("journal notes list");
            assert_eq!(notes.len(), 1);
            assert!(notes[0].content.contains(status_marker));
            assert!(notes[0].content.contains(result_marker));
            assert_eq!(
                notes[0]
                    .content
                    .matches(&format!("[run:{}]", run.id))
                    .count(),
                1
            );
            let event_count = database.list_events_after(0).expect("events list").len();

            // A second reconcile observes the terminal state. The storage
            // marker makes this retry a no-op for both the note and event.
            reconcile_run(&database, run.id, process_id, process_status);
            assert_eq!(
                database
                    .list_events_after(0)
                    .expect("events list after retry")
                    .len(),
                event_count
            );
            let repeated_notes = database
                .list_bot_memory_notes(bot_id)
                .expect("repeated journal notes list");
            assert_eq!(repeated_notes.len(), 1);
            assert_eq!(
                repeated_notes[0]
                    .content
                    .matches(&format!("[run:{}]", run.id))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn reconcile_journal_sanitizes_long_control_character_task_titles() {
        let database = Database::open_in_memory().expect("database opens");
        let task_title = format!("{}\n\t{}", "long-title".repeat(80), '\u{0007}');
        let (bot_id, run, process_id) = running_run(&database, task_title);
        reconcile_run(
            &database,
            run.id,
            process_id,
            ProcessStatus::Exited(Some(0)),
        );

        let notes = database
            .list_bot_memory_notes(bot_id)
            .expect("journal notes list");
        assert_eq!(notes.len(), 1);
        assert!(notes[0].content.len() < 256 * 1024);
        assert!(!notes[0]
            .content
            .lines()
            .any(|line| line.chars().any(char::is_control)));
        assert_eq!(
            notes[0]
                .content
                .matches(&format!("[run:{}]", run.id))
                .count(),
            1
        );
    }

    #[test]
    fn journal_failure_reports_controlled_run_error_without_changing_terminal_state() {
        let database = Database::open_in_memory().expect("database opens");
        let (bot_id, run, process_id) = running_run(&database, "journal failure".to_string());
        database
            .upsert_bot_memory_note(
                bot_id,
                format!("journal/{}", Utc::now().format("%Y-%m-%d")),
                "m".repeat(256 * 1024),
                None,
            )
            .expect("journal note fills its bounded limit");

        reconcile_run(
            &database,
            run.id,
            process_id,
            ProcessStatus::Exited(Some(1)),
        );

        let updated = database.get_run(run.id).expect("run loads");
        assert_eq!(updated.status, agentd_domain::RunStatus::Failed);
        let notes = database
            .list_bot_memory_notes(bot_id)
            .expect("journal notes list");
        assert_eq!(notes.len(), 1);
        assert!(!notes[0].content.contains(&format!("[run:{}]", run.id)));
        let messages = database
            .list_run_messages(run.id)
            .expect("run messages list");
        assert_eq!(
            messages
                .iter()
                .filter(|message| {
                    message.role == MessageRole::System && message.body == RUN_JOURNAL_ERROR_BODY
                })
                .count(),
            1
        );
        let error_message = messages
            .iter()
            .find(|message| message.body == RUN_JOURNAL_ERROR_BODY)
            .expect("controlled error message");
        let error_event = database
            .list_events_after(0)
            .expect("events list")
            .into_iter()
            .find(|event| event.entity_id == error_message.id.to_string())
            .expect("controlled error event");
        assert_eq!(error_event.name, "message.created");
        assert_eq!(error_event.payload["run_id"], serde_json::json!(run.id));
        assert_eq!(error_event.payload["role"], "system");

        // A retry does not create another controlled error event or alter the
        // already-persisted terminal state.
        reconcile_run(
            &database,
            run.id,
            process_id,
            ProcessStatus::Exited(Some(1)),
        );
        assert_eq!(
            database
                .list_run_messages(run.id)
                .expect("run messages after retry")
                .iter()
                .filter(|message| message.body == RUN_JOURNAL_ERROR_BODY)
                .count(),
            1
        );
        assert_eq!(
            database.get_run(run.id).expect("run reloads").status,
            agentd_domain::RunStatus::Failed
        );
    }
}
