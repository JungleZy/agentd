use super::*;
use http::HeaderValue;
use std::sync::Arc;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};

pub fn router(database: Arc<Database>) -> Router {
    router_with_state(AppState {
        database,
        processes: ProcessManager::default(),
        worktrees: GitWorktreeManager,
        artifact_root: default_artifact_root(),
        artifact_upload_lock: Arc::new(tokio::sync::Mutex::new(())),
    })
}

#[cfg(not(windows))]
pub fn default_artifact_root() -> PathBuf {
    if let Some(path) = std::env::var_os("XDG_STATE_HOME") {
        return PathBuf::from(path).join("agentd").join("artifacts");
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".local")
        .join("state")
        .join("agentd")
        .join("artifacts")
}

#[cfg(windows)]
pub fn default_artifact_root() -> PathBuf {
    if let Some(path) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(path).join("agentd").join("artifacts");
    }
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".agentd")
        .join("artifacts")
}

pub fn router_with_state(state: AppState) -> Router {
    Router::new()
        .route("/", get(web_index))
        .route("/assets/app.js", get(web_app_script))
        .route("/assets/chat-state.js", get(web_chat_state_script))
        .route("/assets/style.css", get(web_stylesheet))
        .route("/api/v1/health", get(health))
        .route("/api/v1/hello", get(hello))
        .route("/api/v1/agents/probe", get(probe_agents))
        .route(
            "/api/v1/tasks/{task_id}/delivery/evaluate",
            post(evaluate_delivery),
        )
        .route(
            "/api/v1/projects/{project_id}/dispatch",
            post(dispatch_message),
        )
        .route(
            "/api/v1/projects/{project_id}/dispatch/retry",
            post(retry_dispatch_message),
        )
        .route(
            "/api/v1/projects/{project_id}/policy",
            axum::routing::patch(update_project_policy),
        )
        .route(
            "/api/v1/projects/{project_id}/worktree-root",
            axum::routing::patch(update_project_worktree_root),
        )
        .route(
            "/api/v1/tasks/{task_id}/policy",
            axum::routing::patch(update_task_policy),
        )
        .route("/api/v1/pair/create", post(pair_create))
        .route("/api/v1/pair/exchange", post(pair_exchange))
        .route("/api/v1/clients/{client_id}/revoke", post(revoke_client))
        .route("/api/v1/connect", post(connect))
        .route("/api/v1/ws-tickets", post(create_websocket_ticket))
        .route("/api/v1/snapshot", get(snapshot))
        .route("/api/v1/commands", post(commands))
        .route("/api/v1/projects/{project_id}/files", get(list_files))
        .route(
            "/api/v1/projects/{project_id}/files/{*path}",
            get(read_file).put(write_file).delete(delete_file),
        )
        .route(
            "/api/v1/projects/{project_id}/directories",
            post(create_directory),
        )
        .route(
            "/api/v1/projects/{project_id}/files/batch-delete",
            post(batch_delete_files),
        )
        .route(
            "/api/v1/projects/{project_id}/files/batch-move",
            post(batch_move_files),
        )
        .route(
            "/api/v1/projects/{project_id}/files/batch-copy",
            post(batch_copy_files),
        )
        .route(
            "/api/v1/projects/{project_id}/messages",
            get(list_messages).post(create_message),
        )
        .route(
            "/api/v1/projects/{project_id}/deliveries",
            get(list_message_deliveries).post(create_message_delivery),
        )
        .route(
            "/api/v1/projects/{project_id}/decisions",
            get(list_human_decisions).post(create_human_decision),
        )
        .route(
            "/api/v1/projects/{project_id}/memory-proposals",
            get(list_memory_proposals).post(create_memory_proposal),
        )
        .route(
            "/api/v1/memory-proposals/{proposal_id}",
            get(get_memory_proposal),
        )
        .route(
            "/api/v1/memory-proposals/{proposal_id}/accept",
            post(accept_memory_proposal),
        )
        .route(
            "/api/v1/memory-proposals/{proposal_id}/reject",
            post(reject_memory_proposal),
        )
        .route(
            "/api/v1/memory-proposals/{proposal_id}/supersede",
            post(supersede_memory_proposal),
        )
        .route(
            "/api/v1/runs/{run_id}/messages",
            get(list_run_messages).post(create_run_message),
        )
        .route("/api/v1/runs/{run_id}/read", post(mark_run_messages_read))
        .route(
            "/api/v1/projects/{project_id}/artifacts",
            get(list_artifacts).post(upload_artifact),
        )
        .route(
            "/api/v1/projects/{project_id}/artifact-uploads",
            post(create_artifact_upload),
        )
        .route(
            "/api/v1/artifact-uploads/{upload_id}",
            get(get_artifact_upload)
                .patch(upload_artifact_chunk)
                .delete(abort_artifact_upload),
        )
        .route(
            "/api/v1/artifact-uploads/{upload_id}/complete",
            post(complete_artifact_upload),
        )
        .route(
            "/api/v1/artifacts/{artifact_id}",
            get(download_artifact).delete(delete_artifact),
        )
        .route(
            "/api/v1/artifacts/{artifact_id}/import",
            post(import_artifact),
        )
        .route("/api/v1/projects", get(list_projects).post(create_project))
        .route(
            "/api/v1/projects/{project_id}/bots",
            get(list_bots).post(create_bot),
        )
        .route(
            "/api/v1/bots/{bot_id}/soul",
            get(get_bot_soul).put(update_bot_soul),
        )
        .route(
            "/api/v1/bots/{bot_id}/memory",
            get(get_bot_memory).put(update_bot_memory),
        )
        .route(
            "/api/v1/bots/{bot_id}/memory/facts",
            post(append_bot_memory_fact),
        )
        .route(
            "/api/v1/bots/{bot_id}/memory/notes",
            get(list_bot_memory_notes),
        )
        .route(
            "/api/v1/bots/{bot_id}/memory/notes/{*topic}",
            get(get_bot_memory_note)
                .put(upsert_bot_memory_note)
                .delete(delete_bot_memory_note),
        )
        .route(
            "/api/v1/projects/{project_id}/tasks",
            get(list_tasks).post(create_task),
        )
        .route(
            "/api/v1/projects/{project_id}/runs",
            get(list_runs).post(create_run),
        )
        .route(
            "/api/v1/projects/{project_id}/worktrees",
            get(list_worktrees).post(create_worktree),
        )
        .route("/api/v1/projects/{project_id}/push", post(push_project))
        .route(
            "/api/v1/projects/{project_id}/tools",
            get(list_project_tools),
        )
        .route(
            "/api/v1/projects/{project_id}/tools/call",
            post(call_project_tool),
        )
        .route(
            "/api/v1/projects/{project_id}/schedule-provision",
            post(schedule_and_provision),
        )
        .route(
            "/api/v1/worktrees/{worktree_id}/remove",
            post(remove_worktree),
        )
        .route(
            "/api/v1/worktrees/{worktree_id}/cleanup",
            post(remove_worktree),
        )
        .route("/api/v1/tasks/{task_id}/merge", post(merge_task))
        .route(
            "/api/v1/worktrees/{worktree_id}/status",
            get(worktree_status),
        )
        .route("/api/v1/worktrees/{worktree_id}/diff", get(worktree_diff))
        .route("/api/v1/runs/{run_id}/start", post(start_run))
        .route("/api/v1/runs/{run_id}/start-agent", post(start_agent_run))
        .route("/api/v1/runs/{run_id}/mcp-config", get(run_mcp_config))
        .route("/api/v1/runs/{run_id}/restart", post(restart_run))
        .route("/api/v1/runs/{run_id}/stop", post(stop_run))
        .route("/api/v1/runs/{run_id}/input", post(send_run_input))
        .route("/api/v1/runs/{run_id}/resize", post(resize_run))
        .route("/api/v1/runs/{run_id}/output", get(read_run_output))
        .route("/api/v1/runs/{run_id}/terminal", get(terminal_socket))
        .route("/api/v1/tasks/{task_id}/transition", post(transition_task))
        .route("/api/v1/tasks/{task_id}/retry", post(retry_task))
        .route(
            "/api/v1/deliveries/{delivery_id}",
            get(get_message_delivery),
        )
        .route(
            "/api/v1/deliveries/{delivery_id}/transition",
            post(transition_message_delivery),
        )
        .route(
            "/api/v1/deliveries/{delivery_id}/bind-run",
            post(bind_message_delivery_run),
        )
        .route(
            "/api/v1/deliveries/{delivery_id}/attempt",
            post(increment_message_delivery_attempt),
        )
        .route("/api/v1/decisions/{decision_id}", get(get_human_decision))
        .route(
            "/api/v1/decisions/{decision_id}/answer",
            post(answer_human_decision),
        )
        .route(
            "/api/v1/decisions/{decision_id}/cancel",
            post(cancel_human_decision),
        )
        .route(
            "/api/v1/decisions/{decision_id}/expire",
            post(expire_human_decision),
        )
        .route(
            "/api/v1/tasks/{task_id}/delivery",
            post(transition_delivery),
        )
        .route(
            "/api/v1/tasks/{task_id}/assignee",
            axum::routing::patch(assign_task),
        )
        .route(
            "/api/v1/tasks/{task_id}/dependencies",
            get(list_task_dependencies).post(add_task_dependency),
        )
        .route("/api/v1/events", get(list_events))
        .route("/api/v1/outbox", get(list_outbox_effects))
        .route("/api/v1/events/ws", get(event_socket))
        .layer(web_cors_layer())
        .with_state(state)
}

fn web_cors_layer() -> CorsLayer {
    let allowed_origins = std::env::var("AGENTD_CORS_ORIGINS")
        .ok()
        .into_iter()
        .flat_map(|value| {
            value
                .split(',')
                .map(str::trim)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter_map(|origin| origin.parse::<HeaderValue>().ok())
        .collect::<Vec<_>>();
    let allowed_origins = Arc::new(allowed_origins);
    CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(move |origin, _| {
            allowed_origins.iter().any(|allowed| allowed == origin)
        }))
        .allow_methods(Any)
        .allow_headers(Any)
}
