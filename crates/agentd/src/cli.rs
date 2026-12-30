use clap::{Parser, Subcommand};
use std::{net::SocketAddr, path::PathBuf};
#[derive(Debug, Parser)]
#[command(
    name = "agentd",
    version,
    about = "Lightweight coding-agent project service"
)]
pub(crate) struct Cli {
    #[command(subcommand)]
    pub(crate) command: Command,
}
#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    Serve {
        #[arg(long, default_value = "127.0.0.1:8732")]
        bind: SocketAddr,
        #[arg(long, env = "AGENTD_DATA_DIR")]
        data_dir: Option<PathBuf>,
    },
    Probe {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        skip_version: bool,
    },
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    Status {
        #[arg(long, default_value = "http://127.0.0.1:8732")]
        url: String,
        #[arg(long)]
        json: bool,
    },
}
#[derive(Debug, Subcommand)]
pub(crate) enum ConfigCommand {
    Validate {
        project_root: PathBuf,
        #[arg(long)]
        json: bool,
    },
}
