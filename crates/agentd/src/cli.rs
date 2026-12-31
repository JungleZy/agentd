use clap::{Parser, Subcommand, ValueEnum};
use std::{net::SocketAddr, path::PathBuf};
use uuid::Uuid;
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
    Mcp {
        /// Project whose tools are exposed by this MCP server.
        #[arg(long)]
        project_id: Uuid,
        /// Role used for project-tool authorization.
        #[arg(long, value_enum)]
        role: McpRole,
        /// Bot identity used when the role is a worker or coordinator.
        #[arg(long)]
        bot_id: Option<Uuid>,
        /// Project-tool scopes granted to this actor.
        #[arg(long, num_args = 1..)]
        scope: Vec<String>,
        /// Host state directory containing agentd.sqlite3.
        #[arg(long, env = "AGENTD_DATA_DIR")]
        data_dir: Option<PathBuf>,
    },
    Probe {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        skip_version: bool,
    },
    Doctor {
        /// Host state directory containing agentd.sqlite3 and secrets/.
        #[arg(long, env = "AGENTD_DATA_DIR")]
        data_dir: Option<PathBuf>,
        /// User configuration directory containing hosts.toml.
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        skip_version: bool,
        #[arg(long)]
        json: bool,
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
    Hosts {
        /// Configuration directory override for all host subcommands.
        #[arg(long, global = false)]
        config_dir: Option<PathBuf>,
        #[command(subcommand)]
        command: HostsCommand,
    },
    Secrets {
        /// State directory override for all secret subcommands.
        #[arg(long, global = false)]
        data_dir: Option<PathBuf>,
        #[command(subcommand)]
        command: SecretsCommand,
    },
    Pair {
        #[command(subcommand)]
        command: PairCommand,
    },
    Remote {
        #[command(subcommand)]
        command: RemoteCommand,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum McpRole {
    Worker,
    Coordinator,
    User,
}
#[derive(Debug, Subcommand)]
pub(crate) enum ConfigCommand {
    Validate {
        project_root: PathBuf,
        #[arg(long)]
        json: bool,
    },
    Import {
        project_root: PathBuf,
        #[arg(long)]
        project_id: Uuid,
        #[arg(long, env = "AGENTD_DATA_DIR")]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        overwrite: bool,
        #[arg(long)]
        json: bool,
    },
    Export {
        project_root: PathBuf,
        #[arg(long)]
        project_id: Uuid,
        #[arg(long, env = "AGENTD_DATA_DIR")]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum HostsCommand {
    List {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        config_dir: Option<PathBuf>,
    },
    Add {
        #[arg(long)]
        name: String,
        #[arg(long)]
        url: String,
        #[arg(long)]
        host_id: Option<String>,
        #[arg(long = "label", alias = "default-label", alias = "default-labels")]
        default_labels: Vec<String>,
        #[arg(long)]
        credential_ref: Option<String>,
        #[arg(long)]
        config_dir: Option<PathBuf>,
    },
    Remove {
        alias: String,
        #[arg(long)]
        config_dir: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum SecretsCommand {
    List {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    Set {
        name: String,
        #[arg(long, required = true)]
        from_stdin: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    Delete {
        name: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum PairCommand {
    Create {
        /// Name recorded for the client that will consume this invitation.
        #[arg(long, required = true)]
        client_name: String,
        /// Loopback URL of the local agentd service.
        #[arg(long, default_value = "http://127.0.0.1:8732")]
        url: String,
        /// Scopes to request for the one-time invitation.
        #[arg(long, num_args = 1..)]
        scope: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    Exchange {
        /// One-time invitation URL returned by `pair create`.
        invitation_url: String,
        /// Alias to use for the paired remote host.
        #[arg(long, required = true)]
        name: String,
        /// Client name sent to the remote host. Defaults to the host alias.
        #[arg(long)]
        client_name: Option<String>,
        /// Scopes to request while consuming the invitation.
        #[arg(long, num_args = 1..)]
        scope: Vec<String>,
        /// Secret-store name for the refresh token.
        #[arg(long)]
        credential_ref: Option<String>,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum RemoteCommand {
    Probe {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        skip_version: bool,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Connect {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        /// Replay events after this sequence number.
        #[arg(long, default_value_t = 0)]
        after: i64,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Projects {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Schedule {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        project_id: Uuid,
        #[arg(long)]
        coordinator_bot_id: Uuid,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    BotSoul {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        bot_id: Uuid,
        /// Read Soul.md from a regular local file and update the remote Bot.
        #[arg(long)]
        set_file: Option<PathBuf>,
        /// Version required when updating the remote Soul.
        #[arg(long)]
        expected_version: Option<i64>,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    BotMemory {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        bot_id: Uuid,
        /// Prepend one dated fact to the remote Bot's main memory.
        #[arg(long)]
        append_fact: Option<String>,
        /// Version required when appending a memory fact.
        #[arg(long)]
        expected_version: Option<i64>,
        /// Search the remote Bot's main memory and notes.
        #[arg(long)]
        search: Option<String>,
        /// Maximum number of search hits to display. The service caps this at 50.
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    WorktreeDiff {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        worktree_id: Uuid,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    McpConfig {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        run_id: Uuid,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    TaskRetry {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        task_id: Uuid,
        #[arg(long)]
        expected_version: i64,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}
