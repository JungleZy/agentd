use super::{
    cli::{
        Cli, DecisionStatusArg, DeliveryStatusArg, McpConfigFormat, McpRole, MergePolicyArg,
        OutboxStatusArg,
    },
    commands::{
        mcp_config_output, pair_create_output, pair_exchange_output, remote_bot_memory_output,
        remote_bot_soul_output, remote_connect_output, remote_decision_answer_output,
        remote_decision_cancel_output, remote_decision_create_output,
        remote_decision_expire_output, remote_decision_list_output, remote_delivery_attempt_output,
        remote_delivery_bind_run_output, remote_delivery_create_output,
        remote_delivery_list_output, remote_delivery_transition_output, remote_mcp_config_output,
        remote_memory_proposal_accept_output, remote_memory_proposal_create_output,
        remote_memory_proposal_list_output, remote_memory_proposal_show_output,
        remote_outbox_output, remote_probe_output, remote_project_policy_output,
        remote_projects_output, remote_schedule_output, remote_schedule_provision_output,
        remote_task_policy_output, remote_task_retry_output, remote_worktree_diff_output,
        remote_worktree_root_output,
    },
    config_sync,
    doctor::{build_report, CheckStatus},
    host_config::{HostEntry, HostStore},
    mcp::serve_stdio,
    paths,
    project_config::load_project,
    secrets::SecretStore,
};
use agentd_domain::AgentKind;
use agentd_orchestration::{ProjectToolExecutor, ToolActorContext, ToolActorRole};
use agentd_storage::Database;
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use clap::{CommandFactory, Parser};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    io::Cursor,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::net::TcpListener;
use uuid::Uuid;
fn temp() -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "agentd-test-{}-{}",
        std::process::id(),
        Uuid::new_v4()
    ));
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn explicit_data_paths_keep_secret_state_below_the_selected_root() {
    let root = PathBuf::from("agentd-test-state");
    assert_eq!(paths::secrets_dir(&root), root.join("secrets"));
}

#[test]
fn loads_config_and_optional_bots() {
    let p = temp();
    fs::create_dir_all(p.join(".agentd/bots/dev")).unwrap();
    fs::write(
        p.join(".agentd/project.toml"),
        "description = \"fix #123\"\nactive = true\nitems = [\"a\"]\n[merge]\ndefault = \"squash\"",
    )
    .unwrap();
    fs::write(p.join(".agentd/bots/dev/role.md"), "developer").unwrap();
    fs::write(p.join(".agentd/bots/dev/memory.md"), "memory").unwrap();
    let c = load_project(&p).unwrap();
    assert_eq!(c.values.len(), 4);
    assert!(c.bots[0].memory_markdown.is_some());
    fs::remove_dir_all(p).unwrap();
}

#[test]
fn loads_orca_named_soul_and_memory_without_dropping_legacy_files() {
    let p = temp();
    fs::create_dir_all(p.join(".agentd/bots/dev")).unwrap();
    fs::write(p.join(".agentd/project.toml"), "name = \"x\"").unwrap();
    fs::write(p.join(".agentd/bots/dev/role.md"), "legacy role").unwrap();
    fs::write(p.join(".agentd/bots/dev/SOUL.md"), "orca soul").unwrap();
    fs::write(p.join(".agentd/bots/dev/memory.md"), "legacy memory").unwrap();
    fs::write(p.join(".agentd/bots/dev/MEMORY.md"), "orca memory").unwrap();

    let config = load_project(&p).unwrap();
    assert_eq!(config.bots.len(), 1);
    assert_eq!(config.bots[0].role_markdown, "legacy role");
    assert_eq!(config.bots[0].soul_markdown.as_deref(), Some("orca soul"));
    assert_eq!(
        config.bots[0].memory_markdown.as_deref(),
        Some("orca memory")
    );
    fs::remove_dir_all(p).unwrap();
}

#[test]
fn loads_soul_and_memory_when_only_orca_names_are_present() {
    let p = temp();
    fs::create_dir_all(p.join(".agentd/bots/dev")).unwrap();
    fs::write(p.join(".agentd/project.toml"), "name = \"x\"").unwrap();
    fs::write(p.join(".agentd/bots/dev/SOUL.md"), "orca soul").unwrap();
    fs::write(p.join(".agentd/bots/dev/MEMORY.md"), "orca memory").unwrap();

    let config = load_project(&p).unwrap();
    assert_eq!(config.bots[0].role_markdown, "orca soul");
    assert_eq!(config.bots[0].soul_markdown.as_deref(), Some("orca soul"));
    assert_eq!(
        config.bots[0].memory_markdown.as_deref(),
        Some("orca memory")
    );
    fs::remove_dir_all(p).unwrap();
}

#[test]
fn rejects_empty_orca_named_bot_files() {
    let p = temp();
    fs::create_dir_all(p.join(".agentd/bots/dev")).unwrap();
    fs::write(p.join(".agentd/project.toml"), "name = \"x\"").unwrap();
    fs::write(p.join(".agentd/bots/dev/role.md"), "legacy role").unwrap();
    fs::write(p.join(".agentd/bots/dev/SOUL.md"), "\n").unwrap();
    let error = load_project(&p).unwrap_err();
    assert!(error.contains("SOUL.md is empty"));

    fs::remove_file(p.join(".agentd/bots/dev/SOUL.md")).unwrap();
    fs::write(p.join(".agentd/bots/dev/MEMORY.md"), "\n").unwrap();
    let error = load_project(&p).unwrap_err();
    assert!(error.contains("MEMORY.md is empty"), "{error}");
    fs::remove_dir_all(p).unwrap();
}

#[cfg(unix)]
#[test]
fn rejects_dangling_soul_symlink() {
    use std::os::unix::fs::symlink;

    let p = temp();
    fs::create_dir_all(p.join(".agentd/bots/dev")).unwrap();
    fs::write(p.join(".agentd/project.toml"), "name = \"x\"").unwrap();
    fs::write(p.join(".agentd/bots/dev/role.md"), "legacy role").unwrap();
    symlink("missing-soul.md", p.join(".agentd/bots/dev/SOUL.md")).unwrap();
    let error = load_project(&p).unwrap_err();
    assert!(error.contains("symbolic links are not allowed"));
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn bots_directory_is_optional() {
    let p = temp();
    fs::create_dir_all(p.join(".agentd")).unwrap();
    fs::write(p.join(".agentd/project.toml"), "name = \"x\"").unwrap();
    assert!(load_project(&p).unwrap().bots.is_empty());
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn rejects_bad_syntax_sensitive_and_missing_role() {
    let p = temp();
    fs::create_dir_all(p.join(".agentd/bots/x")).unwrap();
    fs::write(p.join(".agentd/project.toml"), "token = \"DO_NOT_LEAK\"").unwrap();
    let e = load_project(&p).unwrap_err();
    assert!(!e.contains("DO_NOT_LEAK"));
    fs::write(p.join(".agentd/project.toml"), "\" = \"x\"").unwrap();
    assert!(load_project(&p).is_err());
    fs::write(p.join(".agentd/project.toml"), "name = \"").unwrap();
    assert!(load_project(&p).is_err());
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn rejects_empty_role() {
    let p = temp();
    fs::create_dir_all(p.join(".agentd/bots/x")).unwrap();
    fs::write(p.join(".agentd/project.toml"), "name = \"x\"").unwrap();
    assert!(load_project(&p).is_err());
    fs::remove_dir_all(p).unwrap();
}
#[cfg(unix)]
#[test]
fn rejects_symlink() {
    use std::os::unix::fs::symlink;
    let p = temp();
    fs::create_dir_all(p.join(".agentd")).unwrap();
    fs::write(p.join(".agentd/project.toml"), "name = \"x\"").unwrap();
    symlink("/tmp", p.join(".agentd/bots")).unwrap();
    assert!(load_project(&p).is_err());
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn cli_parses_commands() {
    assert!(Cli::try_parse_from(["agentd", "serve"]).is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "mcp",
        "--project-id",
        "00000000-0000-0000-0000-000000000001",
        "--role",
        "worker",
        "--bot-id",
        "00000000-0000-0000-0000-000000000002",
        "--scope",
        "project:read",
        "task:write",
        "--data-dir",
        "/tmp/agentd-state"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "mcp-config",
        "--project-id",
        "00000000-0000-0000-0000-000000000001",
        "--role",
        "worker",
        "--bot-id",
        "00000000-0000-0000-0000-000000000002",
        "--scope",
        "project:read",
        "task:write",
        "--format",
        "codex-toml"
    ])
    .is_ok());
    assert!(Cli::try_parse_from(["agentd", "probe", "--json"]).is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "run-journal",
        "--bot",
        "00000000-0000-0000-0000-000000000002",
        "--task",
        "00000000-0000-0000-0000-000000000003",
        "--limit",
        "3",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "doctor",
        "--data-dir",
        "/tmp/agentd-state",
        "--config-dir",
        "/tmp/agentd-config",
        "--skip-version",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "project-policy",
        "build-host",
        "--project-id",
        "00000000-0000-0000-0000-000000000001",
        "--policy",
        "auto_after_tests",
        "--expected-version",
        "3",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "task-policy",
        "build-host",
        "--task-id",
        "00000000-0000-0000-0000-000000000003",
        "--expected-version",
        "4",
        "--clear"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "schedule-provision",
        "build-host",
        "--project-id",
        "00000000-0000-0000-0000-000000000001",
        "--coordinator-bot-id",
        "00000000-0000-0000-0000-000000000002",
        "--base-branch",
        "main",
        "--no-worktree",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from(["agentd", "config", "validate", ".", "--json"]).is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "config",
        "import",
        ".",
        "--project-id",
        "00000000-0000-0000-0000-000000000001",
        "--data-dir",
        "/tmp/agentd-state",
        "--overwrite",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "config",
        "export",
        ".",
        "--project-id",
        "00000000-0000-0000-0000-000000000001",
        "--data-dir",
        "/tmp/agentd-state",
        "--force",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from(["agentd", "status", "--url", "http://127.0.0.1:1"]).is_ok());
    assert!(Cli::try_parse_from(["agentd", "hosts", "list", "--json"]).is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "hosts",
        "list",
        "--config-dir",
        "/tmp/agentd-config"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "hosts",
        "add",
        "--name",
        "local",
        "--url",
        "https://localhost:8732",
        "--host-id",
        "host-1",
        "--label",
        "dev",
        "--credential-ref",
        "local-token",
        "--config-dir",
        "/tmp/agentd-config"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "hosts",
        "remove",
        "local",
        "--config-dir",
        "/tmp/agentd-config"
    ])
    .is_ok());
    assert!(Cli::try_parse_from(["agentd", "secrets", "list", "--json"]).is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "secrets",
        "set",
        "local-token",
        "--from-stdin",
        "--data-dir",
        "/tmp/agentd-state"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "secrets",
        "delete",
        "local-token",
        "--data-dir",
        "/tmp/agentd-state"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "pair",
        "create",
        "--client-name",
        "laptop",
        "--scope",
        "host:read",
        "project:read",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "pair",
        "exchange",
        "http://127.0.0.1:8732#invite",
        "--name",
        "build-host",
        "--client-name",
        "laptop",
        "--credential-ref",
        "build-token",
        "--config-dir",
        "/tmp/agentd-config",
        "--data-dir",
        "/tmp/agentd-state",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "probe",
        "build-host",
        "--skip-version",
        "--config-dir",
        "/tmp/agentd-config",
        "--data-dir",
        "/tmp/agentd-state",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "connect",
        "build-host",
        "--after",
        "12",
        "--config-dir",
        "/tmp/agentd-config",
        "--data-dir",
        "/tmp/agentd-state",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "projects",
        "build-host",
        "--config-dir",
        "/tmp/agentd-config",
        "--data-dir",
        "/tmp/agentd-state",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "schedule",
        "build-host",
        "--project-id",
        "00000000-0000-0000-0000-000000000001",
        "--coordinator-bot-id",
        "00000000-0000-0000-0000-000000000002",
        "--config-dir",
        "/tmp/agentd-config",
        "--data-dir",
        "/tmp/agentd-state",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "bot-soul",
        "build-host",
        "--bot-id",
        "00000000-0000-0000-0000-000000000002",
        "--set-file",
        "SOUL.md",
        "--expected-version",
        "3",
        "--config-dir",
        "/tmp/agentd-config",
        "--data-dir",
        "/tmp/agentd-state",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "bot-memory",
        "build-host",
        "--bot-id",
        "00000000-0000-0000-0000-000000000002",
        "--append-fact",
        "shipped",
        "--expected-version",
        "3",
        "--config-dir",
        "/tmp/agentd-config",
        "--data-dir",
        "/tmp/agentd-state",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "bot-memory",
        "build-host",
        "--bot-id",
        "00000000-0000-0000-0000-000000000002",
        "--search",
        "ship",
        "--limit",
        "5",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "worktree-diff",
        "build-host",
        "--worktree-id",
        "00000000-0000-0000-0000-000000000003",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "mcp-config",
        "build-host",
        "--run-id",
        "00000000-0000-0000-0000-000000000004",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "task-retry",
        "build-host",
        "--task-id",
        "00000000-0000-0000-0000-000000000005",
        "--expected-version",
        "7",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "delivery",
        "list",
        "build-host",
        "--project-id",
        "00000000-0000-0000-0000-000000000001",
        "--message-id",
        "00000000-0000-0000-0000-000000000002",
        "--task-id",
        "00000000-0000-0000-0000-000000000003",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "delivery",
        "create",
        "build-host",
        "--project-id",
        "00000000-0000-0000-0000-000000000001",
        "--message-id",
        "00000000-0000-0000-0000-000000000002",
        "--request-id",
        "00000000-0000-0000-0000-000000000004"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "delivery",
        "transition",
        "build-host",
        "--delivery-id",
        "00000000-0000-0000-0000-000000000005",
        "--status",
        "accepted",
        "--expected-version",
        "1",
        "--request-id",
        "00000000-0000-0000-0000-000000000006"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "delivery",
        "bind-run",
        "build-host",
        "--delivery-id",
        "00000000-0000-0000-0000-000000000005",
        "--run-id",
        "00000000-0000-0000-0000-000000000007",
        "--expected-version",
        "1",
        "--request-id",
        "00000000-0000-0000-0000-000000000008"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "delivery",
        "attempt",
        "build-host",
        "--delivery-id",
        "00000000-0000-0000-0000-000000000005",
        "--expected-version",
        "1",
        "--request-id",
        "00000000-0000-0000-0000-000000000009"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "decision",
        "list",
        "build-host",
        "--project-id",
        "00000000-0000-0000-0000-000000000001",
        "--status",
        "pending",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "decision",
        "create",
        "build-host",
        "--project-id",
        "00000000-0000-0000-0000-000000000001",
        "--question",
        "choose",
        "--option",
        "yes",
        "no",
        "--default-option",
        "yes",
        "--request-id",
        "00000000-0000-0000-0000-000000000010"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "decision",
        "answer",
        "build-host",
        "--decision-id",
        "00000000-0000-0000-0000-000000000011",
        "--answer",
        "yes",
        "--actor-id",
        "00000000-0000-0000-0000-000000000012",
        "--expected-version",
        "1",
        "--request-id",
        "00000000-0000-0000-0000-000000000013"
    ])
    .is_ok());
    for transition in ["cancel", "expire"] {
        assert!(Cli::try_parse_from([
            "agentd",
            "remote",
            "decision",
            transition,
            "build-host",
            "--decision-id",
            "00000000-0000-0000-0000-000000000011",
            "--actor-id",
            "00000000-0000-0000-0000-000000000012",
            "--expected-version",
            "1",
            "--request-id",
            "00000000-0000-0000-0000-000000000013"
        ])
        .is_ok());
    }
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "delivery",
        "create",
        "build-host",
        "--project-id",
        "00000000-0000-0000-0000-000000000001",
        "--message-id",
        "00000000-0000-0000-0000-000000000002"
    ])
    .is_err());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "memory-proposal",
        "list",
        "build-host",
        "--project-id",
        "00000000-0000-0000-0000-000000000001",
        "--bot-id",
        "00000000-0000-0000-0000-000000000002",
        "--task-id",
        "00000000-0000-0000-0000-000000000003",
        "--run-id",
        "00000000-0000-0000-0000-000000000004",
        "--json"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "memory-proposal",
        "create",
        "build-host",
        "--project-id",
        "00000000-0000-0000-0000-000000000001",
        "--bot-id",
        "00000000-0000-0000-0000-000000000002",
        "--task-id",
        "00000000-0000-0000-0000-000000000003",
        "--run-id",
        "00000000-0000-0000-0000-000000000004",
        "--summary",
        "safe summary",
        "--content",
        "private proposal body",
        "--source-start",
        "10",
        "--source-end",
        "20",
        "--source-marker",
        "/private/source",
        "--request-id",
        "00000000-0000-0000-0000-000000000005"
    ])
    .is_ok());
    for transition in ["accept", "reject", "supersede"] {
        assert!(Cli::try_parse_from([
            "agentd",
            "remote",
            "memory-proposal",
            transition,
            "build-host",
            "--proposal-id",
            "00000000-0000-0000-0000-000000000006",
            "--project-id",
            "00000000-0000-0000-0000-000000000001",
            "--expected-version",
            "1",
            "--request-id",
            "00000000-0000-0000-0000-000000000007",
            "--json"
        ])
        .is_ok());
    }
    assert!(Cli::try_parse_from([
        "agentd",
        "remote",
        "memory-proposal",
        "show",
        "build-host",
        "--proposal-id",
        "00000000-0000-0000-0000-000000000006",
        "--json"
    ])
    .is_ok());
    let mut command = Cli::command();
    let remote = command
        .find_subcommand_mut("remote")
        .expect("remote command is present");
    assert!(remote.render_help().to_string().contains("memory-proposal"));
    let memory_proposal = remote
        .find_subcommand_mut("memory-proposal")
        .expect("memory proposal command is present");
    let memory_help = memory_proposal.render_help().to_string();
    assert!(memory_help.contains("list"));
    assert!(memory_help.contains("create"));
    assert!(memory_help.contains("supersede"));
}

#[test]
fn mcp_config_outputs_are_portable_and_secret_free() {
    let project_id = Uuid::from_u128(1);
    let bot_id = Uuid::from_u128(2);
    let scopes = vec!["project:read".to_string(), "task:write".to_string()];

    let json = mcp_config_output(
        project_id,
        McpRole::Worker,
        Some(bot_id),
        scopes.clone(),
        McpConfigFormat::Json,
    )
    .unwrap();
    let json_value: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json_value["command"], "agentd");
    assert_eq!(json_value["args"][0], "mcp");
    assert!(json_value["args"]
        .as_array()
        .unwrap()
        .contains(&json!("task:write")));

    let codex = mcp_config_output(
        project_id,
        McpRole::Coordinator,
        None,
        Vec::new(),
        McpConfigFormat::CodexToml,
    )
    .unwrap();
    assert!(codex.contains("[mcp_servers.agentd]"));
    assert!(codex.contains("command = \"agentd\""));
    assert!(!codex.contains("AGENTD_DATA_DIR"));
    assert!(!codex.contains("refresh"));

    let claude = mcp_config_output(
        project_id,
        McpRole::User,
        None,
        Vec::new(),
        McpConfigFormat::ClaudeJson,
    )
    .unwrap();
    let claude_value: Value = serde_json::from_str(&claude).unwrap();
    assert_eq!(claude_value["mcpServers"]["agentd"]["command"], "agentd");
    assert_eq!(claude_value["mcpServers"]["agentd"]["args"][0], "mcp");

    let policy = MergePolicyArg::AutoAfterReview;
    assert_eq!(policy.as_str(), "auto_after_review");
}

#[tokio::test]
async fn pair_and_remote_cli_round_trip_persists_secret_and_host_without_leaking_token() {
    let database = Arc::new(Database::open_in_memory().unwrap());
    let app = agentd_server::router(database.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let non_loopback = pair_create_output("cli-test", "https://example.test:8732", Vec::new())
        .await
        .unwrap_err();
    assert!(non_loopback.to_string().contains("loopback"));

    let created = pair_create_output(
        "cli-test",
        &format!("http://{address}"),
        vec!["host:read".to_string()],
    )
    .await
    .unwrap();
    let created_json = serde_json::to_value(&created).unwrap();
    let invitation = created_json["invitation"].as_str().unwrap().to_string();
    assert!(invitation.starts_with("http://127.0.0.1:"));

    let config_dir = temp();
    let data_dir = temp();
    let exchanged = pair_exchange_output(
        &invitation,
        "build-host".to_string(),
        None,
        vec!["host:read".to_string()],
        None,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    let exchanged_json = serde_json::to_value(&exchanged).unwrap();
    let credential_ref = exchanged_json["credential_ref"].as_str().unwrap();
    assert_eq!(credential_ref, "host-build-host-token");
    assert_eq!(exchanged_json["granted_scopes"], json!(["host:read"]));
    let refresh_token = SecretStore::new(&data_dir).read(credential_ref).unwrap();
    assert!(!refresh_token.is_empty());
    assert!(!exchanged_json.to_string().contains(&refresh_token));

    let hosts = HostStore::new(&config_dir).list().unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0].name, "build-host");
    assert_eq!(
        hosts[0].host_id.as_deref(),
        Some(exchanged_json["host_id"].as_str().unwrap())
    );
    assert_eq!(hosts[0].credential_ref.as_deref(), Some(credential_ref));
    assert!(!fs::read_to_string(config_dir.join("hosts.toml"))
        .unwrap()
        .contains(&refresh_token));
    let probe = remote_probe_output(
        "build-host",
        true,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(probe["protocol"], 1);
    assert_eq!(probe["agents"].as_array().unwrap().len(), 5);

    server.abort();
    fs::remove_dir_all(config_dir).unwrap();
    fs::remove_dir_all(data_dir).unwrap();
}

#[test]
fn doctor_report_checks_local_state_and_agent_inventory() {
    let data_dir = temp();
    let config_dir = temp();
    let report = build_report(Some(data_dir.clone()), Some(config_dir.clone()), true);
    assert!(report.agents.len() >= 5);
    assert_eq!(
        report
            .checks
            .iter()
            .find(|check| check.name == "data_dir")
            .unwrap()
            .status,
        CheckStatus::Ok
    );
    assert_eq!(
        report
            .checks
            .iter()
            .find(|check| check.name == "database")
            .unwrap()
            .status,
        CheckStatus::Ok
    );
    assert_eq!(
        report
            .checks
            .iter()
            .find(|check| check.name == "config_hosts")
            .unwrap()
            .status,
        CheckStatus::Ok
    );
    assert_eq!(
        report
            .checks
            .iter()
            .find(|check| check.name == "secrets")
            .unwrap()
            .status,
        CheckStatus::Ok
    );
    let serialized = serde_json::to_string(&report).unwrap();
    assert!(!serialized.contains("refresh_token"));
    fs::remove_dir_all(config_dir).unwrap();
    fs::remove_dir_all(data_dir).unwrap();
}

#[cfg(unix)]
#[test]
fn doctor_report_fails_for_broad_secrets_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let data_dir = temp();
    let config_dir = temp();
    SecretStore::new(&data_dir)
        .set("safe", "TOPSECRET")
        .unwrap();
    fs::set_permissions(data_dir.join("secrets"), fs::Permissions::from_mode(0o755)).unwrap();
    let report = build_report(Some(data_dir.clone()), Some(config_dir.clone()), true);
    let check = report
        .checks
        .iter()
        .find(|check| check.name == "secrets")
        .unwrap();
    assert_eq!(check.status, CheckStatus::Fail);
    assert!(!serde_json::to_string(&report)
        .unwrap()
        .contains("TOPSECRET"));
    fs::set_permissions(data_dir.join("secrets"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::remove_dir_all(config_dir).unwrap();
    fs::remove_dir_all(data_dir).unwrap();
}

#[test]
fn doctor_report_detects_invalid_hosts_toml() {
    let data_dir = temp();
    let config_dir = temp();
    fs::write(config_dir.join("hosts.toml"), "not valid hosts data\n").unwrap();
    let report = build_report(Some(data_dir.clone()), Some(config_dir.clone()), true);
    let check = report
        .checks
        .iter()
        .find(|check| check.name == "config_hosts")
        .unwrap();
    assert_eq!(check.status, CheckStatus::Fail);
    fs::remove_dir_all(config_dir).unwrap();
    fs::remove_dir_all(data_dir).unwrap();
}

#[tokio::test]
async fn remote_connect_projects_and_schedule_round_trip_without_token_output() {
    let database = Arc::new(Database::open_in_memory().unwrap());
    let project = database
        .create_project("remote-project".into(), "/tmp/remote-project".into())
        .unwrap();
    let coordinator = database
        .create_bot(
            project.id,
            "coordinator".into(),
            "coordinator".into(),
            AgentKind::Custom,
            String::new(),
        )
        .unwrap();
    let worker = database
        .create_bot(
            project.id,
            "worker".into(),
            "developer".into(),
            AgentKind::Custom,
            String::new(),
        )
        .unwrap();
    let mut task = database
        .create_task(
            project.id,
            "remote task".into(),
            "remote description".into(),
            Some(worker.id),
        )
        .unwrap();
    task = database
        .transition_task(task.id, task.version, agentd_domain::TaskStatus::Ready)
        .unwrap();

    let app = agentd_server::router(database.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let requested_scopes = vec![
        "host:read".to_string(),
        "project:read".to_string(),
        "project:write".to_string(),
        "task:write".to_string(),
    ];
    let created = pair_create_output(
        "remote-cli",
        &format!("http://{address}"),
        requested_scopes.clone(),
    )
    .await
    .unwrap();
    let invitation = serde_json::to_value(created).unwrap()["invitation"]
        .as_str()
        .unwrap()
        .to_string();
    let config_dir = temp();
    let data_dir = temp();
    let exchanged = pair_exchange_output(
        &invitation,
        "remote-host".into(),
        None,
        requested_scopes,
        None,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    let exchanged_json = serde_json::to_value(&exchanged).unwrap();
    let token = SecretStore::new(&data_dir)
        .read("host-remote-host-token")
        .unwrap();

    let connected = remote_connect_output(
        "remote-host",
        0,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(connected["host_id"], exchanged_json["host_id"]);
    assert_eq!(connected["event_replay"], "available");
    assert!(connected["granted_scopes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|scope| scope == "project:read"));

    let projects = remote_projects_output(
        "remote-host",
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(projects["projects"].as_array().unwrap().len(), 1);
    assert_eq!(projects["projects"][0]["bot_count"], 2);
    assert_eq!(projects["projects"][0]["task_count"], 1);

    let project_policy = remote_project_policy_output(
        "remote-host",
        project.id,
        MergePolicyArg::AutoAfterTests,
        project.version,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(project_policy["project"]["id"], project.id.to_string());
    assert_eq!(
        project_policy["project"]["merge_policy"],
        "auto_after_tests"
    );

    let task_policy = remote_task_policy_output(
        "remote-host",
        task.id,
        task.version,
        Some(MergePolicyArg::AutoAfterReview),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(
        task_policy["task"]["merge_policy_override"],
        "auto_after_review"
    );
    let task_policy_version = task_policy["task"]["version"].as_i64().unwrap();
    let cleared_task_policy = remote_task_policy_output(
        "remote-host",
        task.id,
        task_policy_version,
        None,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert!(cleared_task_policy["task"]["merge_policy_override"].is_null());

    let scheduled = remote_schedule_output(
        "remote-host",
        project.id,
        coordinator.id,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(scheduled["dispatched"].as_array().unwrap().len(), 1);
    assert!(scheduled["blocked"].as_array().unwrap().is_empty());
    let serialized = serde_json::to_string(&scheduled).unwrap();
    assert!(!serialized.contains(&token));

    let task_two = database
        .create_task(
            project.id,
            "remote task two".into(),
            "remote description two".into(),
            Some(worker.id),
        )
        .unwrap();
    database
        .transition_task(
            task_two.id,
            task_two.version,
            agentd_domain::TaskStatus::Ready,
        )
        .unwrap();
    let provisioned = remote_schedule_provision_output(
        "remote-host",
        project.id,
        coordinator.id,
        Some("main".into()),
        false,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(provisioned["base_branch"], "main");
    assert!(!provisioned["auto_create_worktree"].as_bool().unwrap());
    assert_eq!(provisioned["dispatched"].as_array().unwrap().len(), 1);
    assert!(!serde_json::to_string(&provisioned)
        .unwrap()
        .contains(&token));

    server.abort();
    fs::remove_dir_all(config_dir).unwrap();
    fs::remove_dir_all(data_dir).unwrap();
}

#[tokio::test]
async fn remote_bot_worktree_mcp_and_retry_cli_round_trip_without_token_output() {
    let root = temp();
    let root_string = root.to_str().unwrap().to_string();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(["-C", root_string.as_str()])
            .args(args)
            .output()
            .unwrap()
    };
    assert!(git(&["init"]).status.success());
    assert!(git(&["branch", "-M", "main"]).status.success());
    assert!(git(&["config", "user.name", "agentd-cli-test"])
        .status
        .success());
    assert!(git(&["config", "user.email", "agentd-cli@example.test"])
        .status
        .success());
    fs::write(root.join("README.md"), "initial\n").unwrap();
    assert!(git(&["add", "."]).status.success());
    assert!(git(&["commit", "-m", "initial"]).status.success());
    fs::write(root.join("README.md"), "changed\n").unwrap();

    let database = Arc::new(Database::open_in_memory().unwrap());
    let project = database
        .create_project("remote-cli-ops".into(), root_string.clone())
        .unwrap();
    let mut bot = database
        .create_bot(
            project.id,
            "worker".into(),
            "developer".into(),
            AgentKind::Custom,
            String::new(),
        )
        .unwrap();
    bot = database
        .update_bot_soul(bot.id, bot.version, "# Soul\nbe careful".into())
        .unwrap();
    bot = database
        .update_bot_memory(bot.id, bot.version, "# Memory\n\n- known fact".into())
        .unwrap();
    let mut task = database
        .create_task(
            project.id,
            "retry me".into(),
            "task description".into(),
            Some(bot.id),
        )
        .unwrap();
    task = database
        .transition_task(task.id, task.version, agentd_domain::TaskStatus::Ready)
        .unwrap();
    task = database
        .transition_task(
            task.id,
            task.version,
            agentd_domain::TaskStatus::Dispatching,
        )
        .unwrap();
    task = database
        .transition_task(task.id, task.version, agentd_domain::TaskStatus::Failed)
        .unwrap();
    let worktree = database
        .create_worktree_record(
            project.id,
            Some(task.id),
            root_string.clone(),
            "main".into(),
            serde_json::from_value(serde_json::json!("ready")).unwrap(),
        )
        .unwrap();
    let run = database
        .create_run(project.id, task.id, bot.id, Some(root_string.clone()))
        .unwrap();

    let app = agentd_server::router(database);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let scopes = vec![
        "host:read".to_string(),
        "project:read".to_string(),
        "project:write".to_string(),
        "task:write".to_string(),
        "run:control".to_string(),
        "host:admin".to_string(),
    ];
    let created = pair_create_output(
        "remote-cli-ops",
        &format!("http://{address}"),
        scopes.clone(),
    )
    .await
    .unwrap();
    let invitation = serde_json::to_value(created).unwrap()["invitation"]
        .as_str()
        .unwrap()
        .to_string();
    let config_dir = temp();
    let data_dir = temp();
    pair_exchange_output(
        &invitation,
        "remote-cli-host".into(),
        None,
        scopes,
        None,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    let token = SecretStore::new(&data_dir)
        .read("host-remote-cli-host-token")
        .unwrap();
    let canonical_root = fs::canonicalize(&root)
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let configured_root = remote_worktree_root_output(
        "remote-cli-host",
        project.id,
        project.version,
        Some(root_string.clone()),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(configured_root["project"]["id"], project.id.to_string());
    assert_eq!(
        configured_root["project"]["worktree_root"],
        canonical_root.as_str()
    );
    let cleared_root = remote_worktree_root_output(
        "remote-cli-host",
        project.id,
        configured_root["project"]["version"].as_i64().unwrap(),
        None,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert!(cleared_root["project"]["worktree_root"].is_null());
    let outbox = remote_outbox_output(
        "remote-cli-host",
        Some(OutboxStatusArg::Pending),
        50,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert!(outbox["effects"]
        .as_array()
        .unwrap()
        .iter()
        .any(|effect| effect["kind"] == "project.worktree_root_updated"));

    let soul = remote_bot_soul_output(
        "remote-cli-host",
        bot.id,
        None,
        None,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(soul["soul_markdown"], "# Soul\nbe careful");
    let soul_file = root.join("updated-soul.md");
    fs::write(&soul_file, "# Updated Soul\nbe precise\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let symlink_path = root.join("soul-link.md");
        symlink(&soul_file, &symlink_path).unwrap();
        let error = remote_bot_soul_output(
            "remote-cli-host",
            bot.id,
            Some(symlink_path),
            Some(soul["version"].as_i64().unwrap()),
            Some(config_dir.clone()),
            Some(data_dir.clone()),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("symbolic link"));
    }
    let soul = remote_bot_soul_output(
        "remote-cli-host",
        bot.id,
        Some(soul_file),
        Some(soul["version"].as_i64().unwrap()),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(soul["soul_markdown"], "# Updated Soul\nbe precise\n");

    let memory = remote_bot_memory_output(
        "remote-cli-host",
        bot.id,
        None,
        None,
        None,
        None,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert!(memory["memory_markdown"]
        .as_str()
        .unwrap()
        .contains("known fact"));
    let appended = remote_bot_memory_output(
        "remote-cli-host",
        bot.id,
        Some("new fact".into()),
        Some(memory["version"].as_i64().unwrap()),
        None,
        None,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert!(appended["memory_markdown"]
        .as_str()
        .unwrap()
        .contains("new fact"));
    let search = remote_bot_memory_output(
        "remote-cli-host",
        bot.id,
        None,
        None,
        Some("fact".into()),
        Some(5),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert!(!search["hits"].as_array().unwrap().is_empty());
    assert!(search["hits"].as_array().unwrap().len() <= 5);

    let diff = remote_worktree_diff_output(
        "remote-cli-host",
        worktree.id,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(diff["worktree_id"], worktree.id.to_string());
    assert!(diff["files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|file| file["path"].as_str() == Some("README.md")));
    assert!(diff["patch"].as_str().unwrap().len() <= diff["max_bytes"].as_u64().unwrap() as usize);

    let mcp = remote_mcp_config_output(
        "remote-cli-host",
        run.id,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(mcp["command"], "agentd");
    assert!(mcp["args"]
        .as_array()
        .unwrap()
        .iter()
        .any(|arg| arg == "mcp"));

    let retried = remote_task_retry_output(
        "remote-cli-host",
        task.id,
        task.version,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(retried["task"]["status"], "ready");

    for output in [
        &configured_root,
        &cleared_root,
        &outbox,
        &soul,
        &memory,
        &appended,
        &search,
        &diff,
        &mcp,
        &retried,
    ] {
        assert!(!output.to_string().contains(&token));
    }
    server.abort();
    fs::remove_dir_all(config_dir).unwrap();
    fs::remove_dir_all(data_dir).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[derive(Debug)]
struct MockMemoryProposalState {
    project_id: Uuid,
    bot_id: Uuid,
    task_id: Uuid,
    run_id: Uuid,
    next_id: u128,
    proposals: HashMap<Uuid, Value>,
    create_requests: HashMap<Uuid, Uuid>,
    transition_requests: HashMap<Uuid, (Uuid, String, Value)>,
}

fn mock_memory_proposal_error(status: StatusCode, message: &str) -> (StatusCode, Json<Value>) {
    (status, Json(json!({"error": message})))
}

fn mock_memory_proposal_authorized(headers: &HeaderMap) -> bool {
    headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == "Bearer TOKEN_DO_NOT_LEAK")
}

fn mock_memory_proposal_response(proposal: &Value) -> (StatusCode, Json<Value>) {
    (
        StatusCode::OK,
        Json(json!({"protocol": 1, "proposal": proposal})),
    )
}

async fn mock_memory_proposal_create(
    State(state): State<Arc<Mutex<MockMemoryProposalState>>>,
    Path(project_id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    if !mock_memory_proposal_authorized(&headers) {
        return mock_memory_proposal_error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let mut state = state.lock().unwrap();
    if project_id != state.project_id {
        return mock_memory_proposal_error(StatusCode::CONFLICT, "project scope conflict");
    }
    let request_id = body
        .get("request_id")
        .and_then(Value::as_str)
        .and_then(|value| Uuid::parse_str(value).ok());
    let bot_id = body
        .get("bot_id")
        .and_then(Value::as_str)
        .and_then(|value| Uuid::parse_str(value).ok());
    let task_id = body
        .get("task_id")
        .and_then(Value::as_str)
        .and_then(|value| Uuid::parse_str(value).ok());
    let run_id = body
        .get("run_id")
        .and_then(Value::as_str)
        .and_then(|value| Uuid::parse_str(value).ok());
    let (Some(request_id), Some(bot_id)) = (request_id, bot_id) else {
        return mock_memory_proposal_error(StatusCode::BAD_REQUEST, "invalid request");
    };
    if bot_id != state.bot_id || task_id != Some(state.task_id) || run_id != Some(state.run_id) {
        return mock_memory_proposal_error(StatusCode::CONFLICT, "reference scope conflict");
    }
    if let Some(proposal_id) = state.create_requests.get(&request_id).copied() {
        let proposal = state.proposals.get(&proposal_id).cloned().unwrap();
        if proposal["bot_id"] != bot_id.to_string()
            || proposal["task_id"] != task_id.map(|id| id.to_string()).unwrap_or_default()
            || proposal["run_id"] != run_id.map(|id| id.to_string()).unwrap_or_default()
        {
            return mock_memory_proposal_error(StatusCode::CONFLICT, "request scope conflict");
        }
        return mock_memory_proposal_response(&proposal);
    }
    let proposal_id = Uuid::from_u128(state.next_id);
    state.next_id += 1;
    let proposal = json!({
        "id": proposal_id,
        "host_id": Uuid::from_u128(0x99),
        "project_id": project_id,
        "task_id": task_id,
        "run_id": run_id,
        "bot_id": bot_id,
        "summary": body.get("summary").cloned().unwrap_or(Value::Null),
        "content": body.get("content").cloned().unwrap_or(Value::Null),
        "source_marker": body.get("source_marker").cloned().unwrap_or(Value::Null),
        "content_hash": "a".repeat(64),
        "state": "suggested",
        "request_id": request_id,
        "version": 1,
        "created_at": "2026-12-30T00:00:00Z",
        "updated_at": "2026-12-30T00:00:00Z"
    });
    state.create_requests.insert(request_id, proposal_id);
    state.proposals.insert(proposal_id, proposal.clone());
    mock_memory_proposal_response(&proposal)
}

async fn mock_memory_proposal_list(
    State(state): State<Arc<Mutex<MockMemoryProposalState>>>,
    Path(project_id): Path<Uuid>,
    headers: HeaderMap,
    Query(filters): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    if !mock_memory_proposal_authorized(&headers) {
        return mock_memory_proposal_error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let state = state.lock().unwrap();
    if project_id != state.project_id {
        return mock_memory_proposal_error(StatusCode::CONFLICT, "project scope conflict");
    }
    let matches_filter = |proposal: &Value, field: &str| {
        filters
            .get(field)
            .is_none_or(|expected| proposal.get(field).and_then(Value::as_str) == Some(expected))
    };
    let proposals = state
        .proposals
        .values()
        .filter(|proposal| {
            matches_filter(proposal, "bot_id")
                && matches_filter(proposal, "task_id")
                && matches_filter(proposal, "run_id")
        })
        .cloned()
        .collect::<Vec<_>>();
    (
        StatusCode::OK,
        Json(json!({"protocol": 1, "project_id": project_id, "proposals": proposals})),
    )
}

async fn mock_memory_proposal_show(
    State(state): State<Arc<Mutex<MockMemoryProposalState>>>,
    Path(proposal_id): Path<Uuid>,
    headers: HeaderMap,
    Query(filters): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    if !mock_memory_proposal_authorized(&headers) {
        return mock_memory_proposal_error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let state = state.lock().unwrap();
    if filters
        .get("project_id")
        .is_some_and(|project| project != &state.project_id.to_string())
    {
        return mock_memory_proposal_error(StatusCode::CONFLICT, "project scope conflict");
    }
    state
        .proposals
        .get(&proposal_id)
        .map(mock_memory_proposal_response)
        .unwrap_or_else(|| mock_memory_proposal_error(StatusCode::NOT_FOUND, "not found"))
}

async fn mock_memory_proposal_transition(
    action: &str,
    state: Arc<Mutex<MockMemoryProposalState>>,
    proposal_id: Uuid,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    if !mock_memory_proposal_authorized(&headers) {
        return mock_memory_proposal_error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let mut state = state.lock().unwrap();
    if body
        .get("project_id")
        .and_then(Value::as_str)
        .is_some_and(|project| project != state.project_id.to_string())
    {
        return mock_memory_proposal_error(StatusCode::CONFLICT, "project scope conflict");
    }
    let request_id = body
        .get("request_id")
        .and_then(Value::as_str)
        .and_then(|value| Uuid::parse_str(value).ok());
    let Some(request_id) = request_id else {
        return mock_memory_proposal_error(StatusCode::BAD_REQUEST, "invalid request");
    };
    if let Some((existing_id, existing_action, proposal)) =
        state.transition_requests.get(&request_id)
    {
        if *existing_id == proposal_id && existing_action == action {
            return mock_memory_proposal_response(proposal);
        }
        return mock_memory_proposal_error(StatusCode::CONFLICT, "request scope conflict");
    }
    let expected = body.get("expected_version").and_then(Value::as_i64);
    let Some(proposal) = state.proposals.get(&proposal_id).cloned() else {
        return mock_memory_proposal_error(StatusCode::NOT_FOUND, "not found");
    };
    if expected != proposal.get("version").and_then(Value::as_i64) {
        return mock_memory_proposal_error(StatusCode::CONFLICT, "version conflict");
    }
    if proposal["state"] != "suggested" {
        return mock_memory_proposal_error(StatusCode::CONFLICT, "invalid transition");
    }
    let mut updated = proposal;
    updated["state"] = Value::String(match action {
        "accept" => "accepted".to_string(),
        "reject" => "rejected".to_string(),
        "supersede" => "superseded".to_string(),
        _ => return mock_memory_proposal_error(StatusCode::BAD_REQUEST, "invalid transition"),
    });
    updated["version"] = Value::from(updated["version"].as_i64().unwrap() + 1);
    state.proposals.insert(proposal_id, updated.clone());
    state.transition_requests.insert(
        request_id,
        (proposal_id, action.to_string(), updated.clone()),
    );
    mock_memory_proposal_response(&updated)
}

async fn mock_memory_proposal_accept(
    State(state): State<Arc<Mutex<MockMemoryProposalState>>>,
    Path(proposal_id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    mock_memory_proposal_transition("accept", state, proposal_id, headers, Json(body)).await
}

async fn mock_memory_proposal_reject(
    State(state): State<Arc<Mutex<MockMemoryProposalState>>>,
    Path(proposal_id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    mock_memory_proposal_transition("reject", state, proposal_id, headers, Json(body)).await
}

async fn mock_memory_proposal_supersede(
    State(state): State<Arc<Mutex<MockMemoryProposalState>>>,
    Path(proposal_id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    mock_memory_proposal_transition("supersede", state, proposal_id, headers, Json(body)).await
}

#[tokio::test]
async fn remote_memory_proposal_cli_is_scoped_idempotent_versioned_and_redacted() {
    let project_id = Uuid::from_u128(0x101);
    let other_project_id = Uuid::from_u128(0x102);
    let bot_id = Uuid::from_u128(0x201);
    let task_id = Uuid::from_u128(0x301);
    let run_id = Uuid::from_u128(0x401);
    let mock_state = Arc::new(Mutex::new(MockMemoryProposalState {
        project_id,
        bot_id,
        task_id,
        run_id,
        next_id: 0x501,
        proposals: HashMap::new(),
        create_requests: HashMap::new(),
        transition_requests: HashMap::new(),
    }));
    let app = Router::new()
        .route(
            "/api/v1/projects/{project_id}/memory-proposals",
            get(mock_memory_proposal_list).post(mock_memory_proposal_create),
        )
        .route(
            "/api/v1/memory-proposals/{proposal_id}",
            get(mock_memory_proposal_show),
        )
        .route(
            "/api/v1/memory-proposals/{proposal_id}/accept",
            post(mock_memory_proposal_accept),
        )
        .route(
            "/api/v1/memory-proposals/{proposal_id}/reject",
            post(mock_memory_proposal_reject),
        )
        .route(
            "/api/v1/memory-proposals/{proposal_id}/supersede",
            post(mock_memory_proposal_supersede),
        )
        .with_state(mock_state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let config_dir = temp();
    let data_dir = temp();
    HostStore::new(&config_dir)
        .add(HostEntry {
            name: "memory-proposal-host".into(),
            url: format!("http://{address}"),
            host_id: Some(Uuid::from_u128(0x601).to_string()),
            client_id: Some(Uuid::from_u128(0x602).to_string()),
            default_labels: Vec::new(),
            credential_ref: Some("memory-proposal-token".into()),
        })
        .unwrap();
    SecretStore::new(&data_dir)
        .set("memory-proposal-token", "TOKEN_DO_NOT_LEAK")
        .unwrap();

    let request_id = Uuid::from_u128(0x701);
    let created = remote_memory_proposal_create_output(
        "memory-proposal-host",
        project_id,
        bot_id,
        Some(task_id),
        Some(run_id),
        "DO_NOT_LEAK_SUMMARY".into(),
        "DO_NOT_LEAK_CONTENT".into(),
        Some(10),
        Some(20),
        Some("/private/source/path".into()),
        request_id,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    let serialized = created.to_string();
    assert!(!serialized.contains("DO_NOT_LEAK_SUMMARY"));
    assert!(!serialized.contains("DO_NOT_LEAK_CONTENT"));
    assert!(!serialized.contains("/private/source/path"));
    assert!(!serialized.contains("TOKEN_DO_NOT_LEAK"));
    assert!(created["proposal"].get("summary").is_none());
    assert!(created["proposal"].get("content").is_none());

    let duplicate = remote_memory_proposal_create_output(
        "memory-proposal-host",
        project_id,
        bot_id,
        Some(task_id),
        Some(run_id),
        "different summary is not returned".into(),
        "different body is not returned".into(),
        None,
        None,
        None,
        request_id,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(duplicate["proposal"]["id"], created["proposal"]["id"]);
    assert!(remote_memory_proposal_create_output(
        "memory-proposal-host",
        project_id,
        bot_id,
        None,
        Some(run_id),
        "scope conflict".into(),
        "scope conflict".into(),
        None,
        None,
        None,
        request_id,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .is_err());

    let listed = remote_memory_proposal_list_output(
        "memory-proposal-host",
        project_id,
        Some(bot_id),
        Some(task_id),
        Some(run_id),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(listed["proposals"].as_array().unwrap().len(), 1);
    assert!(!listed.to_string().contains("DO_NOT_LEAK_CONTENT"));
    assert!(remote_memory_proposal_list_output(
        "memory-proposal-host",
        other_project_id,
        None,
        None,
        None,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .is_err());

    let proposal_id = Uuid::parse_str(created["proposal"]["id"].as_str().unwrap()).unwrap();
    assert!(remote_memory_proposal_show_output(
        "memory-proposal-host",
        proposal_id,
        Some(other_project_id),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .is_err());
    assert!(remote_memory_proposal_accept_output(
        "memory-proposal-host",
        proposal_id,
        Some(project_id),
        99,
        Uuid::from_u128(0x702),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .is_err());

    let transition_request_id = Uuid::from_u128(0x703);
    let accepted = remote_memory_proposal_accept_output(
        "memory-proposal-host",
        proposal_id,
        Some(project_id),
        1,
        transition_request_id,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(accepted["proposal"]["state"], "accepted");
    assert_eq!(accepted["proposal"]["version"], 2);
    let retried = remote_memory_proposal_accept_output(
        "memory-proposal-host",
        proposal_id,
        Some(project_id),
        1,
        transition_request_id,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(retried, accepted);

    server.abort();
    fs::remove_dir_all(config_dir).unwrap();
    fs::remove_dir_all(data_dir).unwrap();
}

#[tokio::test]
async fn remote_delivery_and_decision_cli_round_trip_is_idempotent_versioned_scoped_and_redacted() {
    let database = Arc::new(Database::open_in_memory().unwrap());
    let project = database
        .create_project("delivery-cli".into(), "/srv/agentd/private/project".into())
        .unwrap();
    let other_project = database
        .create_project("other-project".into(), "/srv/agentd/private/other".into())
        .unwrap();
    let bot = database
        .create_bot(
            project.id,
            "worker".into(),
            "developer".into(),
            AgentKind::Custom,
            String::new(),
        )
        .unwrap();
    let task = database
        .create_task(
            project.id,
            "delivery task".into(),
            "delivery description".into(),
            Some(bot.id),
        )
        .unwrap();
    let run = database
        .create_run(project.id, task.id, bot.id, None)
        .unwrap();
    let message = database
        .create_message(
            project.id,
            Some(task.id),
            None,
            Some(bot.id),
            "DO_NOT_LEAK_MESSAGE".into(),
        )
        .unwrap();
    let other_message = database
        .create_message(
            other_project.id,
            None,
            None,
            None,
            "other project message".into(),
        )
        .unwrap();

    let app = agentd_server::router(database.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let full_scopes = vec![
        "host:read".to_string(),
        "project:read".to_string(),
        "project:write".to_string(),
        "task:write".to_string(),
        "delivery:read".to_string(),
        "delivery:write".to_string(),
        "decision:read".to_string(),
        "decision:write".to_string(),
        "decision:answer".to_string(),
    ];
    let created = pair_create_output(
        "delivery-decision-cli",
        &format!("http://{address}"),
        full_scopes.clone(),
    )
    .await
    .unwrap();
    let invitation = serde_json::to_value(created).unwrap()["invitation"]
        .as_str()
        .unwrap()
        .to_string();
    let config_dir = temp();
    let data_dir = temp();
    pair_exchange_output(
        &invitation,
        "lifecycle-host".into(),
        None,
        full_scopes,
        None,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    let token = SecretStore::new(&data_dir)
        .read("host-lifecycle-host-token")
        .unwrap();

    let delivery_request_id = Uuid::new_v4();
    let delivery = remote_delivery_create_output(
        "lifecycle-host",
        project.id,
        message.id,
        Some(bot.id),
        Some(task.id),
        delivery_request_id,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(delivery["delivery"]["status"], "pending");
    assert!(!delivery.to_string().contains("DO_NOT_LEAK_MESSAGE"));
    assert!(!delivery.to_string().contains("/srv/agentd/private"));
    assert!(!delivery.to_string().contains(&token));
    let duplicate_delivery = remote_delivery_create_output(
        "lifecycle-host",
        project.id,
        message.id,
        Some(bot.id),
        Some(task.id),
        delivery_request_id,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(
        duplicate_delivery["delivery"]["id"],
        delivery["delivery"]["id"]
    );
    let listed_deliveries = remote_delivery_list_output(
        "lifecycle-host",
        project.id,
        Some(message.id),
        Some(task.id),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(listed_deliveries["deliveries"].as_array().unwrap().len(), 1);
    let delivery_id = Uuid::parse_str(delivery["delivery"]["id"].as_str().unwrap()).unwrap();

    let version_error = remote_delivery_transition_output(
        "lifecycle-host",
        delivery_id,
        DeliveryStatusArg::Accepted,
        None,
        99,
        Uuid::new_v4(),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap_err();
    assert_eq!(
        version_error.to_string(),
        "remote delivery transition request failed"
    );
    let accepted = remote_delivery_transition_output(
        "lifecycle-host",
        delivery_id,
        DeliveryStatusArg::Accepted,
        None,
        1,
        Uuid::new_v4(),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(accepted["delivery"]["version"], 2);
    let bound = remote_delivery_bind_run_output(
        "lifecycle-host",
        delivery_id,
        run.id,
        2,
        Uuid::new_v4(),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(bound["delivery"]["status"], "running");
    let stale_attempt = remote_delivery_attempt_output(
        "lifecycle-host",
        delivery_id,
        2,
        Uuid::new_v4(),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap_err();
    assert_eq!(
        stale_attempt.to_string(),
        "remote delivery attempt request failed"
    );
    let attempted = remote_delivery_attempt_output(
        "lifecycle-host",
        delivery_id,
        3,
        Uuid::new_v4(),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(attempted["delivery"]["attempt"], 1);

    let cross_project = remote_delivery_create_output(
        "lifecycle-host",
        project.id,
        other_message.id,
        None,
        None,
        Uuid::new_v4(),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap_err();
    assert_eq!(
        cross_project.to_string(),
        "remote delivery create request failed"
    );

    let decision_request_id = Uuid::new_v4();
    let decision = remote_decision_create_output(
        "lifecycle-host",
        project.id,
        "DO_NOT_LEAK_PROMPT".into(),
        vec!["safe".into(), "unsafe".into()],
        Some("safe".into()),
        decision_request_id,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(decision["decision"]["status"], "pending");
    assert!(!decision.to_string().contains("DO_NOT_LEAK_PROMPT"));
    assert!(!decision.to_string().contains("safe"));
    assert!(!decision.to_string().contains(&token));
    let duplicate_decision = remote_decision_create_output(
        "lifecycle-host",
        project.id,
        "DO_NOT_LEAK_PROMPT".into(),
        vec!["safe".into(), "unsafe".into()],
        Some("safe".into()),
        decision_request_id,
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(
        duplicate_decision["decision"]["id"],
        decision["decision"]["id"]
    );
    let listed_decisions = remote_decision_list_output(
        "lifecycle-host",
        project.id,
        None,
        None,
        Some(DecisionStatusArg::Pending),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(listed_decisions["decisions"].as_array().unwrap().len(), 1);
    assert!(!listed_decisions.to_string().contains("DO_NOT_LEAK_PROMPT"));
    let decision_id = Uuid::parse_str(decision["decision"]["id"].as_str().unwrap()).unwrap();
    let client_id = HostStore::new(&config_dir)
        .list()
        .unwrap()
        .into_iter()
        .next()
        .unwrap()
        .client_id
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    let answered = remote_decision_answer_output(
        "lifecycle-host",
        decision_id,
        "safe".into(),
        1,
        client_id,
        Uuid::new_v4(),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(answered["decision"]["status"], "answered");
    assert!(!answered.to_string().contains("safe"));
    let pending_for_cancel = remote_decision_create_output(
        "lifecycle-host",
        project.id,
        "cancel prompt".into(),
        vec!["yes".into(), "no".into()],
        None,
        Uuid::new_v4(),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    let cancelled = remote_decision_cancel_output(
        "lifecycle-host",
        Uuid::parse_str(pending_for_cancel["decision"]["id"].as_str().unwrap()).unwrap(),
        1,
        client_id,
        Uuid::new_v4(),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(cancelled["decision"]["status"], "cancelled");
    let pending_for_expire = remote_decision_create_output(
        "lifecycle-host",
        project.id,
        "expire prompt".into(),
        vec!["yes".into(), "no".into()],
        None,
        Uuid::new_v4(),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    let expired = remote_decision_expire_output(
        "lifecycle-host",
        Uuid::parse_str(pending_for_expire["decision"]["id"].as_str().unwrap()).unwrap(),
        1,
        client_id,
        Uuid::new_v4(),
        Some(config_dir.clone()),
        Some(data_dir.clone()),
    )
    .await
    .unwrap();
    assert_eq!(expired["decision"]["status"], "expired");

    let read_scopes = vec![
        "host:read".to_string(),
        "project:read".to_string(),
        "delivery:read".to_string(),
        "decision:read".to_string(),
    ];
    let read_created = pair_create_output(
        "delivery-read-only",
        &format!("http://{address}"),
        read_scopes.clone(),
    )
    .await
    .unwrap();
    let read_invitation = serde_json::to_value(read_created).unwrap()["invitation"]
        .as_str()
        .unwrap()
        .to_string();
    let read_config_dir = temp();
    let read_data_dir = temp();
    pair_exchange_output(
        &read_invitation,
        "read-only-host".into(),
        None,
        read_scopes,
        None,
        Some(read_config_dir.clone()),
        Some(read_data_dir.clone()),
    )
    .await
    .unwrap();
    let scope_error = remote_delivery_create_output(
        "read-only-host",
        project.id,
        message.id,
        None,
        None,
        Uuid::new_v4(),
        Some(read_config_dir.clone()),
        Some(read_data_dir.clone()),
    )
    .await
    .unwrap_err();
    assert_eq!(
        scope_error.to_string(),
        "remote delivery create request failed"
    );

    server.abort();
    fs::remove_dir_all(config_dir).unwrap();
    fs::remove_dir_all(data_dir).unwrap();
    fs::remove_dir_all(read_config_dir).unwrap();
    fs::remove_dir_all(read_data_dir).unwrap();
}

fn config_sync_fixture() -> (PathBuf, PathBuf, Uuid) {
    let project_root = temp();
    fs::create_dir_all(project_root.join(".agentd/bots/developer")).unwrap();
    fs::write(project_root.join(".agentd/project.toml"), "name = \"sync\"").unwrap();
    fs::write(
        project_root.join(".agentd/bots/developer/SOUL.md"),
        "project soul",
    )
    .unwrap();
    fs::write(
        project_root.join(".agentd/bots/developer/MEMORY.md"),
        "project memory",
    )
    .unwrap();

    let data_dir = temp();
    let database = Database::open(data_dir.join("agentd.sqlite3")).unwrap();
    let project = database
        .create_project("sync".into(), project_root.display().to_string())
        .unwrap();
    (project_root, data_dir, project.id)
}

#[test]
fn config_import_creates_and_updates_bot_documents_with_overwrite_control() {
    let (project_root, data_dir, project_id) = config_sync_fixture();
    let created = config_sync::import_project(
        project_root.clone(),
        project_id,
        Some(data_dir.clone()),
        false,
    )
    .unwrap();
    assert_eq!(created.created, vec!["developer"]);
    assert!(created.updated.is_empty());
    let database = Database::open(data_dir.join("agentd.sqlite3")).unwrap();
    let bot = database.list_bots(project_id).unwrap().pop().unwrap();
    assert_eq!(bot.soul_markdown, "project soul");
    assert_eq!(bot.memory_markdown, "project memory");
    drop(database);

    fs::write(
        project_root.join(".agentd/bots/developer/SOUL.md"),
        "replacement soul",
    )
    .unwrap();
    fs::write(
        project_root.join(".agentd/bots/developer/MEMORY.md"),
        "replacement memory",
    )
    .unwrap();
    let skipped = config_sync::import_project(
        project_root.clone(),
        project_id,
        Some(data_dir.clone()),
        false,
    )
    .unwrap();
    assert_eq!(skipped.skipped, vec!["developer"]);
    let database = Database::open(data_dir.join("agentd.sqlite3")).unwrap();
    let unchanged = database.list_bots(project_id).unwrap().pop().unwrap();
    drop(database);
    assert_eq!(unchanged.soul_markdown, "project soul");
    assert_eq!(unchanged.memory_markdown, "project memory");

    let updated = config_sync::import_project(
        project_root.clone(),
        project_id,
        Some(data_dir.clone()),
        true,
    )
    .unwrap();
    assert_eq!(updated.updated, vec!["developer"]);
    let database = Database::open(data_dir.join("agentd.sqlite3")).unwrap();
    let replaced = database.list_bots(project_id).unwrap().pop().unwrap();
    assert_eq!(replaced.soul_markdown, "replacement soul");
    assert_eq!(replaced.memory_markdown, "replacement memory");
    drop(database);
    drop(replaced);
    fs::remove_dir_all(project_root).unwrap();
    fs::remove_dir_all(data_dir).unwrap();
}

#[test]
fn config_export_writes_documents_and_controls_overwrite() {
    let project_root = temp();
    fs::create_dir_all(project_root.join(".agentd")).unwrap();
    fs::write(
        project_root.join(".agentd/project.toml"),
        "name = \"export\"",
    )
    .unwrap();
    let data_dir = temp();
    let database = Database::open(data_dir.join("agentd.sqlite3")).unwrap();
    let project = database
        .create_project("export".into(), project_root.display().to_string())
        .unwrap();
    let bot = database
        .create_bot(
            project.id,
            "developer".into(),
            "developer".into(),
            AgentKind::Custom,
            String::new(),
        )
        .unwrap();
    let bot = database
        .update_bot_soul(bot.id, bot.version, "host soul".into())
        .unwrap();
    database
        .update_bot_memory(bot.id, bot.version, "host memory".into())
        .unwrap();
    drop(database);

    let created = config_sync::export_project(
        project_root.clone(),
        project.id,
        Some(data_dir.clone()),
        false,
    )
    .unwrap();
    assert_eq!(created.created, vec!["developer"]);
    assert_eq!(
        fs::read_to_string(project_root.join(".agentd/bots/developer/SOUL.md")).unwrap(),
        "host soul"
    );
    assert_eq!(
        fs::read_to_string(project_root.join(".agentd/bots/developer/MEMORY.md")).unwrap(),
        "host memory"
    );
    assert!(config_sync::export_project(
        project_root.clone(),
        project.id,
        Some(data_dir.clone()),
        false,
    )
    .is_err());

    let database = Database::open(data_dir.join("agentd.sqlite3")).unwrap();
    let current = database.list_bots(project.id).unwrap().pop().unwrap();
    database
        .update_bot_soul(current.id, current.version, "new host soul".into())
        .unwrap();
    drop(database);
    let updated = config_sync::export_project(
        project_root.clone(),
        project.id,
        Some(data_dir.clone()),
        true,
    )
    .unwrap();
    assert_eq!(updated.updated, vec!["developer"]);
    assert_eq!(
        fs::read_to_string(project_root.join(".agentd/bots/developer/SOUL.md")).unwrap(),
        "new host soul"
    );
    fs::remove_dir_all(project_root).unwrap();
    fs::remove_dir_all(data_dir).unwrap();
}

#[test]
fn config_export_rejects_invalid_roles() {
    let project_root = temp();
    fs::create_dir_all(project_root.join(".agentd")).unwrap();
    fs::write(
        project_root.join(".agentd/project.toml"),
        "name = \"export\"",
    )
    .unwrap();
    let data_dir = temp();
    let database = Database::open(data_dir.join("agentd.sqlite3")).unwrap();
    let project = database
        .create_project("export".into(), project_root.display().to_string())
        .unwrap();
    let bot = database
        .create_bot(
            project.id,
            "invalid".into(),
            "bad/role".into(),
            AgentKind::Custom,
            String::new(),
        )
        .unwrap();
    database
        .update_bot_soul(bot.id, bot.version, "host soul".into())
        .unwrap();
    drop(database);
    assert!(config_sync::export_project(
        project_root.clone(),
        project.id,
        Some(data_dir.clone()),
        false,
    )
    .is_err());
    fs::remove_dir_all(project_root).unwrap();
    fs::remove_dir_all(data_dir).unwrap();
}

#[cfg(unix)]
#[test]
fn config_export_rejects_symlink_project_root() {
    use std::os::unix::fs::symlink;

    let target = temp();
    fs::create_dir_all(target.join(".agentd")).unwrap();
    fs::write(target.join(".agentd/project.toml"), "name = \"export\"").unwrap();
    let link_parent = temp();
    let link = link_parent.join("project-link");
    symlink(&target, &link).unwrap();
    let data_dir = temp();
    let database = Database::open(data_dir.join("agentd.sqlite3")).unwrap();
    let project = database
        .create_project("export".into(), target.display().to_string())
        .unwrap();
    drop(database);
    assert!(config_sync::export_project(link, project.id, Some(data_dir.clone()), false).is_err());
    fs::remove_dir_all(target).unwrap();
    fs::remove_dir_all(link_parent).unwrap();
    fs::remove_dir_all(data_dir).unwrap();
}

#[test]
fn hosts_store_add_list_remove_and_rejects_duplicates() {
    let p = temp();
    let store = HostStore::new(&p);
    let entry = HostEntry {
        name: "local".into(),
        url: "https://127.0.0.1:8732".into(),
        host_id: Some("host-1".into()),
        client_id: None,
        default_labels: vec!["dev".into(), "local".into()],
        credential_ref: Some("local-token".into()),
    };
    store.add(entry.clone()).unwrap();
    assert_eq!(store.list().unwrap(), vec![entry.clone()]);
    let duplicate = store.add(entry);
    assert!(duplicate.is_err());
    assert!(store.remove("local").is_ok());
    assert!(store.list().unwrap().is_empty());
    assert!(store.remove("local").is_err());
    fs::remove_dir_all(p).unwrap();
}

#[test]
fn hosts_store_rejects_invalid_values_and_sensitive_fields() {
    let p = temp();
    let store = HostStore::new(&p);
    assert!(store
        .add(HostEntry {
            name: "../escape".into(),
            url: "https://example.test".into(),
            host_id: None,
            client_id: None,
            default_labels: Vec::new(),
            credential_ref: None,
        })
        .is_err());
    assert!(store
        .add(HostEntry {
            name: "ftp".into(),
            url: "ftp://example.test".into(),
            host_id: None,
            client_id: None,
            default_labels: Vec::new(),
            credential_ref: None,
        })
        .is_err());
    fs::create_dir_all(&p).unwrap();
    fs::write(
        p.join("hosts.toml"),
        "[[hosts]]\nname = \"local\"\nurl = \"https://example.test\"\ntoken = \"DO_NOT_LEAK\"\n",
    )
    .unwrap();
    let error = store.list().unwrap_err().to_string();
    assert!(!error.contains("DO_NOT_LEAK"));
    fs::remove_dir_all(p).unwrap();
}

#[test]
fn secret_store_round_trip_and_safe_listing() {
    let p = temp();
    let store = SecretStore::new(&p);
    store.set("api_key", "TOPSECRET").unwrap();
    assert_eq!(store.read("api_key").unwrap(), "TOPSECRET");
    assert_eq!(store.list().unwrap(), vec!["api_key".to_string()]);
    assert!(!format!("{store:?}").contains("TOPSECRET"));
    assert!(store.delete("api_key").is_ok());
    assert!(store.list().unwrap().is_empty());
    fs::remove_dir_all(p).unwrap();
}

#[test]
fn secret_store_replaces_existing_value() {
    let p = temp();
    let store = SecretStore::new(&p);
    store.set("api_key", "first").unwrap();
    store.set("api_key", "second").unwrap();
    assert_eq!(store.read("api_key").unwrap(), "second");
    fs::remove_dir_all(p).unwrap();
}

#[test]
fn secret_store_rejects_traversal_and_symlinks_without_leaking_values() {
    let p = temp();
    let store = SecretStore::new(&p);
    for invalid in ["", ".", "..", "a/../b", "a\\b", "a..b", "bad name"] {
        assert!(store.set(invalid, "TOPSECRET").is_err());
    }
    store.set("safe", "TOPSECRET").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(p.join("secrets/safe"), p.join("secrets/link")).unwrap();
        let error = store.list().unwrap_err().to_string();
        assert!(!error.contains("TOPSECRET"));
    }
    fs::remove_dir_all(p).unwrap();
}

#[cfg(unix)]
#[test]
fn secret_store_rejects_overly_broad_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let p = temp();
    let store = SecretStore::new(&p);
    store.set("safe", "TOPSECRET").unwrap();
    fs::set_permissions(p.join("secrets/safe"), fs::Permissions::from_mode(0o644)).unwrap();
    let error = store.list().unwrap_err().to_string();
    assert!(error.contains("permissions"));
    assert!(!error.contains("TOPSECRET"));
    fs::set_permissions(p.join("secrets/safe"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(p.join("secrets"), fs::Permissions::from_mode(0o755)).unwrap();
    let error = store.list().unwrap_err().to_string();
    assert!(error.contains("permissions"));
    assert!(!error.contains("TOPSECRET"));
    fs::remove_dir_all(p).unwrap();
}

fn mcp_fixture() -> (
    Arc<Database>,
    agentd_domain::Project,
    agentd_domain::Bot,
    agentd_domain::Bot,
    ProjectToolExecutor,
) {
    let database = Arc::new(Database::open_in_memory().unwrap());
    let project = database
        .create_project("mcp".into(), "/sensitive/absolute/project".into())
        .unwrap();
    let coordinator = database
        .create_bot(
            project.id,
            "coord".into(),
            "coordinator".into(),
            AgentKind::Custom,
            "TOPSECRET system prompt".into(),
        )
        .unwrap();
    let worker = database
        .create_bot(
            project.id,
            "worker".into(),
            "developer".into(),
            AgentKind::Custom,
            String::new(),
        )
        .unwrap();
    let executor = ProjectToolExecutor::new(database.clone());
    (database, project, coordinator, worker, executor)
}

fn mcp_actor(
    project_id: Uuid,
    bot_id: Option<Uuid>,
    role: ToolActorRole,
    scopes: &[&str],
) -> ToolActorContext {
    ToolActorContext {
        project_id,
        bot_id,
        role,
        scopes: scopes.iter().map(|scope| (*scope).to_string()).collect(),
    }
}

fn mcp_exchange(
    requests: &[Value],
    executor: &ProjectToolExecutor,
    actor: &ToolActorContext,
) -> Vec<Value> {
    let input = requests
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let mut output = Vec::new();
    serve_stdio(
        Cursor::new(format!("{input}\n").into_bytes()),
        &mut output,
        executor,
        actor,
    )
    .unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn mcp_initialize_notifications_ping_and_tools_list_are_json_rpc() {
    let (_database, project, coordinator, _worker, executor) = mcp_fixture();
    let actor = mcp_actor(
        project.id,
        Some(coordinator.id),
        ToolActorRole::Coordinator,
        &["project:read", "task:write"],
    );
    let responses = mcp_exchange(
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"ping"}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/list","params":{}}),
        ],
        &executor,
        &actor,
    );
    assert_eq!(responses.len(), 3);
    assert_eq!(responses[0]["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(responses[0]["result"]["serverInfo"]["name"], "agentd");
    assert_eq!(responses[1]["result"], json!({}));
    let tools = responses[2]["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["name"] == "task.create"));
    assert!(tools
        .iter()
        .all(|tool| tool["inputSchema"].is_object() && tool["description"].is_string()));
}

#[test]
fn mcp_bot_soul_and_memory_tools_have_complete_schemas() {
    let (_database, project, coordinator, _worker, executor) = mcp_fixture();
    let actor = mcp_actor(
        project.id,
        Some(coordinator.id),
        ToolActorRole::Coordinator,
        &["project:read", "project:write", "task:write"],
    );
    let responses = mcp_exchange(
        &[json!({
            "jsonrpc":"2.0", "id":1, "method":"tools/list", "params":{}
        })],
        &executor,
        &actor,
    );
    let tools = responses[0]["result"]["tools"].as_array().unwrap();
    let expected = [
        ("bot.soul.read", &["bot_id"][..]),
        (
            "bot.soul.update",
            &["bot_id", "expected_version", "soul_markdown"][..],
        ),
        ("bot.memory.read", &["bot_id"][..]),
        (
            "bot.memory.append_fact",
            &["bot_id", "expected_version", "fact"][..],
        ),
        ("bot.memory.search", &["bot_id", "query", "limit"][..]),
        ("bot.memory.note.list", &["bot_id"][..]),
        ("bot.memory.note.read", &["bot_id", "topic"][..]),
        ("bot.memory.note.write", &["bot_id", "topic", "content"][..]),
    ];
    for (name, required) in expected {
        let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
        let schema = &tool["inputSchema"];
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["properties"]["project_id"]["type"], "string");
        for property in required {
            assert!(
                schema["properties"][property].is_object(),
                "{name}.{property}"
            );
            assert!(
                schema["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|value| value == property),
                "{name} should require {property}"
            );
        }
    }
    let note_write = tools
        .iter()
        .find(|tool| tool["name"] == "bot.memory.note.write")
        .unwrap();
    assert_eq!(
        note_write["inputSchema"]["properties"]["expected_version"]["anyOf"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn mcp_bot_soul_and_memory_tools_execute_and_enforce_worker_permissions() {
    let (database, project, coordinator, worker, executor) = mcp_fixture();
    let coordinator_actor = mcp_actor(
        project.id,
        Some(coordinator.id),
        ToolActorRole::Coordinator,
        &["project:read", "project:write", "task:write"],
    );
    let worker_version = database.get_bot(worker.id).unwrap().version;
    let coordinator_calls = mcp_exchange(
        &[
            json!({
                "jsonrpc":"2.0", "id":1, "method":"tools/call",
                "params":{"name":"bot.soul.read","arguments":{"bot_id":worker.id}}
            }),
            json!({
                "jsonrpc":"2.0", "id":2, "method":"tools/call",
                "params":{"name":"bot.soul.update","arguments":{
                    "bot_id":worker.id,"expected_version":worker_version,
                    "soul_markdown":"# Worker Soul\\nBe precise"
                }}
            }),
            json!({
                "jsonrpc":"2.0", "id":3, "method":"tools/call",
                "params":{"name":"bot.memory.read","arguments":{"bot_id":worker.id}}
            }),
            json!({
                "jsonrpc":"2.0", "id":4, "method":"tools/call",
                "params":{"name":"bot.memory.append_fact","arguments":{
                    "bot_id":worker.id,"expected_version":worker_version + 1,
                    "fact":"shipped the memory integration"
                }}
            }),
            json!({
                "jsonrpc":"2.0", "id":5, "method":"tools/call",
                "params":{"name":"bot.memory.search","arguments":{
                    "bot_id":worker.id,"query":"memory integration","limit":10
                }}
            }),
            json!({
                "jsonrpc":"2.0", "id":6, "method":"tools/call",
                "params":{"name":"bot.memory.note.write","arguments":{
                    "bot_id":worker.id,"topic":"journal/release","content":"released",
                    "expected_version":null
                }}
            }),
            json!({
                "jsonrpc":"2.0", "id":7, "method":"tools/call",
                "params":{"name":"bot.memory.note.list","arguments":{"bot_id":worker.id}}
            }),
            json!({
                "jsonrpc":"2.0", "id":8, "method":"tools/call",
                "params":{"name":"bot.memory.note.read","arguments":{
                    "bot_id":worker.id,"topic":"journal/release"
                }}
            }),
        ],
        &executor,
        &coordinator_actor,
    );
    assert_eq!(coordinator_calls.len(), 8);
    assert!(coordinator_calls
        .iter()
        .all(|response| response["result"]["isError"] == false));
    assert_eq!(
        coordinator_calls[1]["result"]["structuredContent"]["response"],
        "bot"
    );
    assert_eq!(
        coordinator_calls[4]["result"]["structuredContent"]["response"],
        "bot_memory_search"
    );
    assert_eq!(
        coordinator_calls[6]["result"]["structuredContent"]["response"],
        "bot_memory_notes"
    );
    assert_eq!(
        coordinator_calls[7]["result"]["structuredContent"]["response"],
        "bot_memory_note"
    );

    let worker_actor = mcp_actor(
        project.id,
        Some(worker.id),
        ToolActorRole::Worker,
        &["project:read", "project:write", "task:write"],
    );
    let worker_tools = mcp_exchange(
        &[json!({"jsonrpc":"2.0","id":9,"method":"tools/list","params":{}})],
        &executor,
        &worker_actor,
    );
    let worker_tool_names = worker_tools[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect::<Vec<_>>();
    assert!(worker_tool_names.contains(&"bot.soul.read"));
    assert!(!worker_tool_names.contains(&"bot.soul.update"));
    assert!(worker_tool_names.contains(&"bot.memory.note.write"));

    let current_worker_version = database.get_bot(worker.id).unwrap().version;
    let current_coordinator_version = database.get_bot(coordinator.id).unwrap().version;
    let denied = mcp_exchange(
        &[
            json!({
                "jsonrpc":"2.0", "id":10, "method":"tools/call",
                "params":{"name":"bot.soul.update","arguments":{
                    "bot_id":worker.id,"expected_version":current_worker_version,
                    "soul_markdown":"worker must not update Soul"
                }}
            }),
            json!({
                "jsonrpc":"2.0", "id":11, "method":"tools/call",
                "params":{"name":"bot.memory.append_fact","arguments":{
                    "bot_id":coordinator.id,"expected_version":current_coordinator_version,
                    "fact":"worker must not write another Bot memory"
                }}
            }),
            json!({
                "jsonrpc":"2.0", "id":12, "method":"tools/call",
                "params":{"name":"bot.memory.note.write","arguments":{
                    "bot_id":coordinator.id,"topic":"private","content":"denied",
                    "expected_version":null
                }}
            }),
        ],
        &executor,
        &worker_actor,
    );
    assert_eq!(denied.len(), 3);
    for response in denied {
        assert_eq!(response["result"]["isError"], true);
        assert_eq!(
            response["result"]["structuredContent"]["error"],
            "actor role is not permitted for this project tool"
        );
        let text = response.to_string();
        assert!(!text.contains("TOPSECRET"));
        assert!(!text.contains("/sensitive/absolute/project"));
    }

    let other_project = Uuid::new_v4();
    let mismatch = mcp_exchange(
        &[json!({
            "jsonrpc":"2.0", "id":13, "method":"tools/call",
            "params":{"name":"bot.memory.read","arguments":{
                "project_id":other_project,"bot_id":worker.id
            }}
        })],
        &executor,
        &coordinator_actor,
    );
    assert_eq!(mismatch[0]["result"]["isError"], true);
    assert_eq!(
        mismatch[0]["result"]["structuredContent"]["error"],
        "project does not match the actor context"
    );
}

#[test]
fn mcp_tools_list_filters_worker_but_call_rechecks_permissions() {
    let (database, project, coordinator, worker, executor) = mcp_fixture();
    let worker_actor = mcp_actor(
        project.id,
        Some(worker.id),
        ToolActorRole::Worker,
        &["project:read", "task:write"],
    );
    let worker_tools = mcp_exchange(
        &[json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}})],
        &executor,
        &worker_actor,
    );
    assert!(!worker_tools[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "task.create"));

    let task = database
        .create_task(
            project.id,
            "existing".into(),
            String::new(),
            Some(worker.id),
        )
        .unwrap();
    let bypass = mcp_exchange(
        &[
            json!({
                "jsonrpc":"2.0", "id":2, "method":"tools/call",
                "params":{"name":"task.create","arguments":{"title":"denied"}}
            }),
            json!({
                "jsonrpc":"2.0", "id":3, "method":"tools/call",
                "params":{"name":"task.assign","arguments":{
                    "task_id":task.id,"expected_version":task.version,"assignee_bot_id":null
                }}
            }),
            json!({
                "jsonrpc":"2.0", "id":4, "method":"tools/call",
                "params":{"name":"project.schedule","arguments":{"coordinator_bot_id":coordinator.id}}
            }),
            json!({
                "jsonrpc":"2.0", "id":5, "method":"tools/call",
                "params":{"name":"task.update","arguments":{
                    "task_id":task.id,"expected_version":task.version,"status":"completed"
                }}
            }),
        ],
        &executor,
        &worker_actor,
    );
    assert_eq!(bypass.len(), 4);
    for response in bypass {
        assert_eq!(response["result"]["isError"], true);
        assert!(response.to_string().contains("role"));
    }
}

#[test]
fn mcp_calls_execute_project_tools_and_redact_absolute_paths() {
    let (database, project, coordinator, worker, executor) = mcp_fixture();
    let actor = mcp_actor(
        project.id,
        Some(coordinator.id),
        ToolActorRole::Coordinator,
        &["project:read", "task:write"],
    );
    let requests = [
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"project.read","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"task.create","arguments":{"title":"scheduled","description":"desc","assignee_bot_id":worker.id}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"task.list","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"task.update","arguments":{"task_id":Uuid::nil(),"expected_version":1,"status":"ready"}}}),
    ];
    let mut responses = mcp_exchange(&requests[..3], &executor, &actor);
    assert!(!responses[0]["result"]["isError"].as_bool().unwrap());
    let project_response = responses.remove(0).to_string();
    assert!(!project_response.contains("/sensitive/absolute/project"));
    assert!(!project_response.contains("TOPSECRET"));
    assert!(responses
        .iter()
        .all(|response| response["result"]["isError"] == false));

    let created_task = database.list_tasks(project.id).unwrap().pop().unwrap();
    let update = mcp_exchange(
        &[
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"task.update","arguments":{
                "task_id":created_task.id,"expected_version":created_task.version,"status":"ready"
            }}}),
        ],
        &executor,
        &actor,
    );
    assert_eq!(update[0]["result"]["isError"], false);
    let schedule = mcp_exchange(
        &[
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"project.schedule","arguments":{"coordinator_bot_id":coordinator.id}}}),
        ],
        &executor,
        &actor,
    );
    assert_eq!(schedule[0]["result"]["isError"], false);
}

#[test]
fn mcp_rejects_cross_project_and_protocol_errors_without_sensitive_details() {
    let (_database, project, _coordinator, worker, executor) = mcp_fixture();
    let other_project = Uuid::new_v4();
    let actor = mcp_actor(
        project.id,
        Some(worker.id),
        ToolActorRole::Worker,
        &["project:read"],
    );
    let responses = mcp_exchange(
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"task.list","arguments":{"project_id":other_project}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"unknown"}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"task.list","arguments":"bad"}}),
        ],
        &executor,
        &actor,
    );
    assert_eq!(responses[0]["result"]["isError"], true);
    assert!(responses[0].to_string().contains("project"));
    assert_eq!(responses[1]["error"]["code"], -32601);
    assert_eq!(responses[2]["error"]["code"], -32602);
    for response in responses {
        let text = response.to_string();
        assert!(!text.contains("/home/"));
        assert!(!text.contains("SQL"));
        assert!(!text.contains("TOPSECRET"));
    }
    let mut output = Vec::new();
    serve_stdio(
        Cursor::new(b"{invalid json}\n".to_vec()),
        &mut output,
        &executor,
        &actor,
    )
    .unwrap();
    let response: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(response["error"]["code"], -32700);
}
