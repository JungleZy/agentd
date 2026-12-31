use super::*;

#[derive(Default)]
struct LaunchDiagnostics {
    warnings: Vec<String>,
    env: Vec<(String, String)>,
    redacted_values: Vec<String>,
}

pub(crate) async fn start_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
    Json(request): Json<StartRunRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "run:control")?;
    if request.command.trim().is_empty() {
        return Err(ApiError::BadRequest("command is required".to_string()));
    }
    launch_run(state, run_id, request.command, request.args, false, None).await
}

pub(crate) async fn start_agent_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
    Json(request): Json<StartAgentRunRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "run:control")?;
    launch_agent_run(state, run_id, request).await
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
    Json(request): Json<StartAgentRunRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "run:control")?;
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
    let replacement = state.database.create_run(
        run.project_id,
        run.task_id,
        run.bot_id,
        run.worktree_path.clone(),
    )?;
    let (status, Json(mut response)) = launch_agent_run(state, replacement.id, request).await?;
    response["restarted_from"] = json!(run.id);
    Ok((status, Json(response)))
}

async fn launch_agent_run(
    state: AppState,
    run_id: RunId,
    request: StartAgentRunRequest,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let secret_env = resolve_secret_env_refs(&state, &request.env_secret_refs).await?;
    let run = state.database.get_run(run_id)?;
    let bot = state.database.get_bot(run.bot_id)?;
    let task = state.database.get_task(run.task_id)?;
    let project = state.database.get_project(run.project_id)?;
    let working_directory = run.worktree_path.clone().unwrap_or(project.root_path);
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
    let launch_plan = build_launch_plan(
        &launch_request,
        &AgentLaunchOptions::default()
            .with_launch_mode(LaunchMode::InteractivePty)
            .with_prompt_delivery(PromptDelivery::PtyStdin)
            .with_preflight_probe(true)
            .with_resolve_program_path(true)
            .with_probe_options(AgentProbeOptions::default().with_working_dir(working_directory)),
    )?;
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
    )
    .await?;
    Ok((status, Json(response)))
}

pub(crate) async fn launch_run(
    state: AppState,
    run_id: RunId,
    command: String,
    args: Vec<String>,
    use_pty: bool,
    initial_input: Option<String>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    launch_run_with_diagnostics(
        state,
        run_id,
        command,
        args,
        use_pty,
        initial_input,
        LaunchDiagnostics::default(),
    )
    .await
}

async fn launch_run_with_diagnostics(
    state: AppState,
    run_id: RunId,
    command: String,
    args: Vec<String>,
    use_pty: bool,
    initial_input: Option<String>,
    launch_diagnostics: LaunchDiagnostics,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let run = state.database.get_run(run_id)?;
    if run.process_id.is_some()
        && matches!(
            run.status,
            agentd_domain::RunStatus::Starting | agentd_domain::RunStatus::Running
        )
    {
        return Err(ApiError::BadRequest(
            "run already has an active process".to_string(),
        ));
    }
    let project = state.database.get_project(run.project_id)?;
    let starting = state.database.update_run(
        run.id,
        run.version,
        agentd_domain::RunStatus::Starting,
        None,
    )?;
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
        Err(error) => {
            if let Ok(failed) = state.database.update_run(
                starting.id,
                starting.version,
                agentd_domain::RunStatus::Failed,
                None,
            ) {
                update_worktree_status_for_run(&state.database, &failed, WorktreeStatus::Retained);
            }
            return Err(ApiError::Process(error));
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
        return Err(ApiError::Storage(error));
    }
    update_worktree_status_for_run(&state.database, &running, WorktreeStatus::Active);
    let message_events = match state.processes.subscribe(process_id).await {
        Ok(events) => events,
        Err(error) => {
            let _ = state.processes.stop(process_id).await;
            return Err(ApiError::Process(error));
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
        if let Err(error) = state.processes.send(process_id, input.as_bytes()).await {
            let _ = state.processes.stop(process_id).await;
            return Err(ApiError::Process(error));
        }
    }
    let mut response = json!({ "run": running, "process_id": process_id, "pty": use_pty });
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
        if let Ok(chunks) = processes.output(process_id).await {
            for chunk in chunks {
                persist_agent_output(&database, run_id, chunk);
            }
        }
        loop {
            match events.recv().await {
                Ok(ProcessEvent::Output(chunk)) => {
                    persist_agent_output(&database, run_id, chunk);
                }
                Ok(ProcessEvent::Exited { .. })
                | Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    if let Ok(chunks) = processes.output(process_id).await {
                        for chunk in chunks {
                            persist_agent_output(&database, run_id, chunk);
                        }
                    }
                }
                Ok(ProcessEvent::Started { .. }) => {}
            }
        }
    });
}

fn persist_agent_output(database: &Database, run_id: RunId, chunk: OutputChunk) {
    let body = String::from_utf8_lossy(&chunk.data).into_owned();
    if body.is_empty() {
        return;
    }
    let _ = database.create_run_message(run_id, MessageRole::Agent, body, Some(chunk.sequence));
}

pub(crate) fn spawn_run_reconciler(
    database: Arc<Database>,
    processes: ProcessManager,
    run_id: RunId,
    process_id: ProcessId,
) {
    tokio::spawn(async move {
        let Ok(status) = processes.wait(process_id).await else {
            return;
        };
        let next_status = match status {
            ProcessStatus::Exited(Some(0)) => agentd_domain::RunStatus::Completed,
            ProcessStatus::Stopped => agentd_domain::RunStatus::Cancelled,
            ProcessStatus::Exited(_) | ProcessStatus::Failed => agentd_domain::RunStatus::Failed,
            ProcessStatus::Starting | ProcessStatus::Running => return,
        };
        let Ok(run) = database.get_run(run_id) else {
            return;
        };
        if !matches!(
            run.status,
            agentd_domain::RunStatus::Starting | agentd_domain::RunStatus::Running
        ) {
            return;
        }
        if let Ok(updated) = database.update_run(run.id, run.version, next_status, Some(process_id))
        {
            let task_status = match next_status {
                agentd_domain::RunStatus::Completed => Some(TaskStatus::Review),
                agentd_domain::RunStatus::Failed => Some(TaskStatus::Failed),
                _ => None,
            };
            if let Some(task_status) = task_status {
                let _ = update_task_status_for_run(&database, &updated, task_status);
            }
            let worktree_status = match next_status {
                agentd_domain::RunStatus::Completed => WorktreeStatus::Review,
                agentd_domain::RunStatus::Cancelled | agentd_domain::RunStatus::Failed => {
                    WorktreeStatus::Retained
                }
                _ => return,
            };
            update_worktree_status_for_run(&database, &updated, worktree_status);
        }
    });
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
    Ok(Json(
        json!({ "run": stop_run_inner(&state, run_id).await? }),
    ))
}

pub(crate) async fn stop_run_inner(
    state: &AppState,
    run_id: RunId,
) -> Result<agentd_domain::BotRun, ApiError> {
    let run = state.database.get_run(run_id)?;
    if matches!(
        run.status,
        agentd_domain::RunStatus::Completed
            | agentd_domain::RunStatus::Failed
            | agentd_domain::RunStatus::Cancelled
    ) {
        return Ok(run);
    }
    let process_id = run
        .process_id
        .ok_or_else(|| ApiError::BadRequest("run has no process".to_string()))?;
    state.processes.stop(process_id).await?;
    let updated = match state.database.update_run(
        run.id,
        run.version,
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
                return Err(ApiError::Storage(StorageError::VersionConflict {
                    kind: "run",
                    id: run_id.to_string(),
                    expected: run.version,
                    actual: latest.version,
                }));
            }
        }
        Err(error) => return Err(ApiError::Storage(error)),
    };
    Ok(updated)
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
