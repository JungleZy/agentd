use anyhow::Result;
use clap::Parser;
use tracing_subscriber::EnvFilter;

mod cli;
mod paths;
mod runtime;
mod signals;

use cli::{Cli, Command};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "agentd=info,tower_http=info".into()),
        )
        .init();

    match Cli::parse().command {
        Command::Serve { bind, data_dir } => runtime::serve_command(bind, data_dir).await,
    }
}
