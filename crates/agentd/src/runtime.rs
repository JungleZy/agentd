use agentd_domain::BotRun;
use agentd_execution::ProcessManager;
use agentd_server::{router_with_state, AppState};
use agentd_storage::{Database, OperationStatus};
use agentd_worktrees::GitWorktreeManager;
use anyhow::{Context, Result};
use axum::serve;
use std::{net::SocketAddr, path::PathBuf, sync::Arc};
use tokio::net::TcpListener;
use tracing::info;
use uuid::Uuid;

use crate::{paths::default_data_dir, signals::shutdown_signal};

fn recovery_request_id(run_id: Uuid) -> Uuid {
    let mut bytes = *run_id.as_bytes();
    for (index, value) in b"run.recovery".iter().enumerate() {
        let slot = index % bytes.len();
        bytes[slot] ^= value.wrapping_add((index as u8).wrapping_mul(17));
    }
    bytes[0] ^= 0xa5;
    Uuid::from_bytes(bytes)
}

fn mark_run_recovery_operation(
    database: &Database,
    run: &BotRun,
) -> Result<(), agentd_storage::StorageError> {
    let operation = database.create_or_get_operation_scoped(
        recovery_request_id(run.id),
        "run.recovery",
        serde_json::json!({
            "run_id": run.id,
            "operation": "reconcile",
            "reason": "host_restarted",
        }),
        Some(run.project_id),
        Some(run.task_id),
        Some(run.id),
    )?;
    let operation = match operation.status {
        OperationStatus::Pending | OperationStatus::Failed | OperationStatus::NeedsReconcile => {
            database.claim_operation(operation.id, operation.version)?
        }
        OperationStatus::Running => operation,
        OperationStatus::Succeeded => return Ok(()),
    };
    let _ =
        database.needs_reconcile_operation(operation.id, operation.version, "host_restarted")?;
    Ok(())
}

pub(crate) async fn serve_command(bind: SocketAddr, data_dir: Option<PathBuf>) -> Result<()> {
    let data_dir = data_dir.unwrap_or_else(default_data_dir);
    std::fs::create_dir_all(&data_dir)
        .with_context(|| format!("create data directory {}", data_dir.display()))?;
    let database_path = data_dir.join("agentd.sqlite3");
    let database = Arc::new(
        Database::open(&database_path)
            .with_context(|| format!("open database {}", database_path.display()))?,
    );
    // Snapshot the unsettled rows before the storage recovery pass.  The pass
    // safely settles the domain row and clears its process ID, while the
    // operation below records that the external process outcome is unknown.
    // There is deliberately no launch or retry from this path.
    let unsettled_runs = database
        .list_projects()
        .context("list projects for run recovery")?
        .into_iter()
        .flat_map(|project| database.list_runs(project.id).unwrap_or_default())
        .filter(|run| {
            matches!(
                run.status,
                agentd_domain::RunStatus::Starting
                    | agentd_domain::RunStatus::Running
                    | agentd_domain::RunStatus::WaitingUser
                    | agentd_domain::RunStatus::CancelRequested
            )
        })
        .collect::<Vec<_>>();
    let (recovered_runs, recovered_outbox_effects) = database
        .recover_unsettled_runs_with_effects()
        .context("recover unsettled runs after host restart")?;
    for run in &unsettled_runs {
        if mark_run_recovery_operation(&database, run).is_err() {
            info!(
                run_id = %run.id,
                error_code = "run_recovery_intent_failed",
                "run recovery intent could not be recorded"
            );
        }
    }
    info!(
        recovered_runs,
        recovered_outbox_effects, "agentd recovered unsettled runs and outbox effects"
    );
    let listener = TcpListener::bind(bind)
        .await
        .with_context(|| format!("bind agentd to {bind}"))?;
    let state = AppState {
        database,
        processes: ProcessManager::from_environment(),
        worktrees: GitWorktreeManager,
        artifact_root: data_dir.join("artifacts"),
        artifact_upload_lock: Arc::new(tokio::sync::Mutex::new(())),
    };
    info!(%bind, database = %database_path.display(), "agentd local service is ready");
    serve(
        listener,
        router_with_state(state.clone()).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .context("agentd server stopped")?;
    state.processes.shutdown().await;
    Ok(())
}
