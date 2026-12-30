use anyhow::Result;
use clap::Parser;
use tracing_subscriber::EnvFilter;
mod cli;
mod commands;
mod host_config;
mod paths;
mod project_config;
mod runtime;
mod secrets;
mod signals;
#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "agentd=info,tower_http=info".into()),
        )
        .init();
    commands::dispatch(cli::Cli::parse().command).await
}
#[cfg(test)]
mod tests;
