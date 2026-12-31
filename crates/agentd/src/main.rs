use anyhow::Result;
use clap::Parser;
use tracing_subscriber::EnvFilter;
mod cli;
mod commands;
mod config_sync;
mod doctor;
mod host_config;
mod mcp;
mod paths;
mod project_config;
mod runtime;
mod secrets;
mod signals;
#[tokio::main]
async fn main() -> Result<()> {
    let cli = cli::Cli::parse();
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| "agentd=info,tower_http=info".into());
    if matches!(&cli.command, cli::Command::Mcp { .. }) {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }
    commands::dispatch(cli.command).await
}
#[cfg(test)]
mod tests;
