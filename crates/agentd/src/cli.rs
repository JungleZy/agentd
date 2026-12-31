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
    /// Print a portable stdio MCP configuration snippet for an external CLI.
    McpConfig {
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
        /// Output format for the generated stdio configuration.
        #[arg(long, value_enum, default_value = "json")]
        format: McpConfigFormat,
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
    /// Print a bounded, redacted run-journal diagnostic report.
    RunJournal {
        #[arg(long, env = "AGENTD_DATA_DIR")]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        project: Option<Uuid>,
        #[arg(long)]
        task: Option<Uuid>,
        #[arg(long)]
        run: Option<Uuid>,
        #[arg(long)]
        bot: Option<Uuid>,
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u16).range(1..=1000))]
        limit: u16,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum McpConfigFormat {
    Json,
    #[value(name = "codex-toml")]
    CodexToml,
    #[value(name = "claude-json")]
    ClaudeJson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum MergePolicyArg {
    Manual,
    #[value(name = "auto_after_tests")]
    AutoAfterTests,
    #[value(name = "auto_after_review")]
    AutoAfterReview,
    #[value(name = "coordinator_decides")]
    CoordinatorDecides,
}

impl MergePolicyArg {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::AutoAfterTests => "auto_after_tests",
            Self::AutoAfterReview => "auto_after_review",
            Self::CoordinatorDecides => "coordinator_decides",
        }
    }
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
    ProjectPolicy {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        project_id: Uuid,
        #[arg(long, value_enum)]
        policy: MergePolicyArg,
        #[arg(long)]
        expected_version: i64,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    TaskPolicy {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        task_id: Uuid,
        #[arg(long)]
        expected_version: i64,
        #[arg(
            long,
            value_enum,
            conflicts_with = "clear",
            required_unless_present = "clear"
        )]
        policy: Option<MergePolicyArg>,
        #[arg(long, conflicts_with = "policy")]
        clear: bool,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    ScheduleProvision {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        project_id: Uuid,
        #[arg(long)]
        coordinator_bot_id: Uuid,
        #[arg(long)]
        base_branch: Option<String>,
        #[arg(long)]
        no_worktree: bool,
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
    WorktreeRoot {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        project_id: Uuid,
        #[arg(long)]
        expected_version: i64,
        #[arg(long, conflicts_with = "clear", required_unless_present = "clear")]
        path: Option<String>,
        #[arg(long, conflicts_with = "path")]
        clear: bool,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Outbox {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long, value_enum)]
        status: Option<OutboxStatusArg>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Delivery {
        #[command(subcommand)]
        command: RemoteDeliveryCommand,
    },
    Decision {
        #[command(subcommand)]
        command: RemoteDecisionCommand,
    },
    MemoryProposal {
        #[command(subcommand)]
        command: RemoteMemoryProposalCommand,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum RemoteDeliveryCommand {
    List {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        project_id: Uuid,
        #[arg(long)]
        message_id: Option<Uuid>,
        #[arg(long)]
        task_id: Option<Uuid>,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Create {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        project_id: Uuid,
        #[arg(long)]
        message_id: Uuid,
        #[arg(long)]
        bot_id: Option<Uuid>,
        #[arg(long)]
        task_id: Option<Uuid>,
        /// Caller-supplied idempotency key.
        #[arg(long, required = true)]
        request_id: Uuid,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Transition {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        delivery_id: Uuid,
        #[arg(long, value_enum)]
        status: DeliveryStatusArg,
        #[arg(long)]
        run_id: Option<Uuid>,
        #[arg(long, required = true)]
        expected_version: i64,
        /// Caller-supplied idempotency key.
        #[arg(long, required = true)]
        request_id: Uuid,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    BindRun {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        delivery_id: Uuid,
        #[arg(long)]
        run_id: Uuid,
        #[arg(long, required = true)]
        expected_version: i64,
        /// Caller-supplied idempotency key.
        #[arg(long, required = true)]
        request_id: Uuid,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Attempt {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        delivery_id: Uuid,
        #[arg(long, required = true)]
        expected_version: i64,
        /// Caller-supplied idempotency key.
        #[arg(long, required = true)]
        request_id: Uuid,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum DeliveryStatusArg {
    Pending,
    Accepted,
    Ignored,
    Running,
    Done,
    Failed,
}

impl DeliveryStatusArg {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::Ignored => "ignored",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Subcommand)]
pub(crate) enum RemoteDecisionCommand {
    List {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        project_id: Uuid,
        #[arg(long)]
        task_id: Option<Uuid>,
        #[arg(long)]
        bot_id: Option<Uuid>,
        #[arg(long, value_enum)]
        status: Option<DecisionStatusArg>,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Create {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        project_id: Uuid,
        /// The decision text is sent to the Host but omitted from CLI output.
        #[arg(long, required = true)]
        question: String,
        /// One or more allowed answers. Repeat the flag or provide several values.
        #[arg(long = "option", alias = "options", num_args = 1.., required = true)]
        options: Vec<String>,
        #[arg(long)]
        default_option: Option<String>,
        /// Caller-supplied idempotency key.
        #[arg(long, required = true)]
        request_id: Uuid,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Answer {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        decision_id: Uuid,
        #[arg(long, required = true)]
        answer: String,
        #[arg(long, required = true)]
        actor_id: Uuid,
        #[arg(long, required = true)]
        expected_version: i64,
        /// Caller-supplied idempotency key.
        #[arg(long, required = true)]
        request_id: Uuid,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Cancel {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        decision_id: Uuid,
        #[arg(long, required = true)]
        actor_id: Uuid,
        #[arg(long, required = true)]
        expected_version: i64,
        /// Caller-supplied idempotency key.
        #[arg(long, required = true)]
        request_id: Uuid,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Expire {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        decision_id: Uuid,
        #[arg(long, required = true)]
        actor_id: Uuid,
        #[arg(long, required = true)]
        expected_version: i64,
        /// Caller-supplied idempotency key.
        #[arg(long, required = true)]
        request_id: Uuid,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

/// Remote memory proposal lifecycle operations.
///
/// Proposal content is accepted by `create` so a caller can submit a
/// suggestion, but it is deliberately never rendered by the CLI.  All other
/// commands operate on the stable proposal ID and optimistic version.
#[derive(Debug, Subcommand)]
pub(crate) enum RemoteMemoryProposalCommand {
    List {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        project_id: Uuid,
        #[arg(long)]
        bot_id: Option<Uuid>,
        #[arg(long)]
        task_id: Option<Uuid>,
        #[arg(long)]
        run_id: Option<Uuid>,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Create {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        project_id: Uuid,
        #[arg(long)]
        bot_id: Uuid,
        #[arg(long)]
        task_id: Option<Uuid>,
        #[arg(long)]
        run_id: Option<Uuid>,
        /// Short description sent to the Host. It is never printed by this CLI.
        #[arg(long, required = true)]
        summary: String,
        /// Proposal body sent to the Host. It is never printed by this CLI.
        #[arg(long, required = true)]
        content: String,
        #[arg(long)]
        source_start: Option<i64>,
        #[arg(long)]
        source_end: Option<i64>,
        #[arg(long)]
        source_marker: Option<String>,
        /// Caller-supplied idempotency key.
        #[arg(long, required = true)]
        request_id: Uuid,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Show {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        proposal_id: Uuid,
        /// Optional scope assertion. A mismatched project is rejected.
        #[arg(long)]
        project_id: Option<Uuid>,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Accept {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        proposal_id: Uuid,
        /// Optional scope assertion. A mismatched project is rejected.
        #[arg(long)]
        project_id: Option<Uuid>,
        #[arg(long, required = true)]
        expected_version: i64,
        /// Caller-supplied idempotency key.
        #[arg(long, required = true)]
        request_id: Uuid,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Reject {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        proposal_id: Uuid,
        /// Optional scope assertion. A mismatched project is rejected.
        #[arg(long)]
        project_id: Option<Uuid>,
        #[arg(long, required = true)]
        expected_version: i64,
        /// Caller-supplied idempotency key.
        #[arg(long, required = true)]
        request_id: Uuid,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Supersede {
        /// Alias of a host in hosts.toml.
        host_alias: String,
        #[arg(long)]
        proposal_id: Uuid,
        /// Optional scope assertion. A mismatched project is rejected.
        #[arg(long)]
        project_id: Option<Uuid>,
        #[arg(long, required = true)]
        expected_version: i64,
        /// Caller-supplied idempotency key.
        #[arg(long, required = true)]
        request_id: Uuid,
        #[arg(long)]
        config_dir: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum DecisionStatusArg {
    Pending,
    Answered,
    Expired,
    Cancelled,
}

impl DecisionStatusArg {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Answered => "answered",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum OutboxStatusArg {
    Pending,
    Processing,
    Completed,
    Failed,
}

impl OutboxStatusArg {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Processing => "processing",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }
}
