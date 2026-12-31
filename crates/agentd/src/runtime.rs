use agentd_execution::ProcessManager;
use agentd_server::{router_with_state, AppState};
use agentd_storage::Database;
use agentd_worktrees::GitWorktreeManager;
use anyhow::{Context, Result};
use axum::serve;
use std::{net::SocketAddr, path::PathBuf, sync::Arc};
use tokio::net::TcpListener;
use tracing::info;

use crate::{paths::default_data_dir, signals::shutdown_signal};

pub(crate) async fn serve_command(bind: SocketAddr, data_dir: Option<PathBuf>) -> Result<()> {
    let data_dir = data_dir.unwrap_or_else(default_data_dir);
    std::fs::create_dir_all(&data_dir)
        .with_context(|| format!("create data directory {}", data_dir.display()))?;
    let database_path = data_dir.join("agentd.sqlite3");
    let database = Arc::new(
        Database::open(&database_path)
            .with_context(|| format!("open database {}", database_path.display()))?,
    );
    let (recovered_runs, recovered_outbox_effects) = database
        .recover_unsettled_runs_with_effects()
        .context("recover unsettled runs after host restart")?;
    info!(
        recovered_runs,
        recovered_outbox_effects, "agentd recovered unsettled runs and outbox effects"
    );
    let listener = TcpListener::bind(bind)
        .await
        .with_context(|| format!("bind agentd to {bind}"))?;
    let state = AppState {
        database,
        processes: ProcessManager::default(),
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
