use std::ffi::OsString;
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(unix)]
use std::time::Duration;

use agentd_domain::AgentKind;

use super::*;

#[cfg(unix)]
static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(1);

#[cfg(unix)]
struct TempDir {
    path: PathBuf,
}

#[cfg(unix)]
impl TempDir {
    fn new(label: &str) -> Self {
        let id = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "agentd-adapters-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(unix)]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(unix)]
fn write_script(dir: &Path, name: &str, body: &str, executable: bool) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join(name);
    fs::write(&path, body).expect("write mock script");
    let mode = if executable { 0o755 } else { 0o644 };
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("set script mode");
    path
}

#[test]
fn builds_known_agent_with_prompt_on_stdin() {
    let command = build_command(&AgentLaunchRequest {
        kind: AgentKind::Codex,
        command_override: None,
        args: vec!["--quiet".to_string()],
        system_prompt: Some("be precise".to_string()),
        task_prompt: Some("fix the bug".to_string()),
    })
    .expect("command builds");
    assert_eq!(command.program, "codex");
    assert_eq!(command.args, vec!["--quiet"]);
    assert!(command.requires_pty);
    assert_eq!(
        command.initial_input.as_deref(),
        Some("System instructions:\nbe precise\n\nTask:\nfix the bug\n")
    );
}

#[test]
fn custom_agent_requires_an_explicit_command() {
    let error = build_command(&AgentLaunchRequest {
        kind: AgentKind::Custom,
        command_override: None,
        args: Vec::new(),
        system_prompt: None,
        task_prompt: None,
    })
    .expect_err("custom command should be required");
    assert!(matches!(error, AdapterError::CustomCommandRequired));
}

#[test]
fn normalizes_command_override_and_rejects_invalid_input() {
    let command = build_command(&AgentLaunchRequest {
        kind: AgentKind::Custom,
        command_override: Some("  my-agent  ".to_string()),
        args: vec!["--mode".to_string()],
        system_prompt: Some("line1\r\nline2  ".to_string()),
        task_prompt: Some("  do work\r\n".to_string()),
    })
    .expect("custom command builds");
    assert_eq!(command.program, "my-agent");
    assert_eq!(
        command.initial_input.as_deref(),
        Some("System instructions:\nline1\nline2\n\nTask:\ndo work\n")
    );

    let error = build_command(&AgentLaunchRequest {
        kind: AgentKind::Custom,
        command_override: Some("agent\0binary".to_string()),
        args: Vec::new(),
        system_prompt: None,
        task_prompt: None,
    })
    .expect_err("NUL command is rejected");
    assert_eq!(error, AdapterError::CommandContainsNul);

    let error = build_command(&AgentLaunchRequest {
        kind: AgentKind::Custom,
        command_override: Some("agent\n--bad".to_string()),
        args: Vec::new(),
        system_prompt: None,
        task_prompt: None,
    })
    .expect_err("newline in command is rejected");
    assert_eq!(error, AdapterError::InvalidCommand);

    let error = build_command(&AgentLaunchRequest {
        kind: AgentKind::Custom,
        command_override: Some("agent".to_string()),
        args: vec!["bad\0arg".to_string()],
        system_prompt: None,
        task_prompt: None,
    })
    .expect_err("NUL argument is rejected");
    assert_eq!(error, AdapterError::ArgumentContainsNul);

    let error = build_command(&AgentLaunchRequest {
        kind: AgentKind::Codex,
        command_override: None,
        args: Vec::new(),
        system_prompt: None,
        task_prompt: Some("prompt\0value".to_string()),
    })
    .expect_err("NUL prompt is rejected");
    assert_eq!(error, AdapterError::PromptContainsNul);
}

#[test]
fn exposes_default_command_and_capabilities_for_all_supported_agents() {
    assert_eq!(default_command_for(AgentKind::Codex), Some("codex"));
    assert_eq!(default_command_for(AgentKind::Claude), Some("claude"));
    assert_eq!(default_command_for(AgentKind::OpenCode), Some("opencode"));
    assert_eq!(default_command_for(AgentKind::Agy), Some("agy"));
    assert_eq!(default_command_for(AgentKind::Custom), None);

    let all = all_capabilities();
    assert_eq!(all.len(), 5);

    let codex = capabilities_for(AgentKind::Codex);
    assert_eq!(codex.display_name, "Codex");
    assert!(!codex.requires_command_override);
    assert!(codex.supports_pty && codex.supports_resize && codex.supports_cli_prompt);
    assert_eq!(
        codex.interactive_prompt_mode,
        PromptDeliveryMode::PositionalArg
    );
    assert_eq!(codex.version_args, &["--version"]);

    let claude = capabilities_for(AgentKind::Claude);
    assert_eq!(claude.display_name, "Claude Code");
    assert_eq!(
        claude.interactive_prompt_mode,
        PromptDeliveryMode::PositionalArg
    );
    assert_eq!(
        claude.non_interactive_prompt_mode,
        Some(PromptDeliveryMode::FlagArg("-p"))
    );

    let opencode = capabilities_for(AgentKind::OpenCode);
    assert_eq!(opencode.display_name, "OpenCode");
    assert_eq!(
        opencode.interactive_prompt_mode,
        PromptDeliveryMode::FlagArg("--prompt")
    );

    let agy = capabilities_for(AgentKind::Agy);
    assert_eq!(agy.display_name, "Agy");
    assert_eq!(
        agy.interactive_prompt_mode,
        PromptDeliveryMode::FlagArg("--prompt-interactive")
    );
    assert_eq!(
        agy.non_interactive_prompt_mode,
        Some(PromptDeliveryMode::FlagArg("--print"))
    );

    let custom = capabilities_for(AgentKind::Custom);
    assert_eq!(custom.display_name, "Custom CLI");
    assert!(custom.requires_command_override);
    assert!(!custom.supports_cli_prompt);
    assert_eq!(custom.interactive_prompt_mode, PromptDeliveryMode::PtyStdin);
    assert!(custom.version_args.is_empty());
}

#[test]
fn builds_provider_cli_launch_plans_for_all_five_adapters() {
    let base_request = |kind: AgentKind, override_cmd: Option<&str>| AgentLaunchRequest {
        kind,
        command_override: override_cmd.map(str::to_string),
        args: vec!["--model".to_string(), "default".to_string()],
        system_prompt: Some("follow rules".to_string()),
        task_prompt: Some("ship it".to_string()),
    };
    let expected_prompt = "System instructions:\nfollow rules\n\nTask:\nship it";

    let interactive_cli = AgentLaunchOptions::default()
        .with_launch_mode(LaunchMode::InteractivePty)
        .with_prompt_delivery(PromptDelivery::ProviderCli);

    let codex_plan = build_launch_plan(&base_request(AgentKind::Codex, None), &interactive_cli)
        .expect("codex plan");
    assert_eq!(codex_plan.command.program, "codex");
    assert!(codex_plan.command.requires_pty);
    assert_eq!(codex_plan.command.initial_input, None);
    assert_eq!(
        codex_plan.command.args,
        vec!["--model", "default", expected_prompt]
    );
    assert!(codex_plan
        .env
        .contains(&("TERM".to_string(), "xterm-256color".to_string())));

    let claude_pipe = AgentLaunchOptions::default()
        .with_launch_mode(LaunchMode::NonInteractivePipe)
        .with_prompt_delivery(PromptDelivery::ProviderCli);
    let claude_plan =
        build_launch_plan(&base_request(AgentKind::Claude, None), &claude_pipe).expect("claude");
    assert!(!claude_plan.command.requires_pty);
    assert_eq!(
        claude_plan.command.args,
        vec!["--model", "default", "-p", expected_prompt]
    );
    assert!(claude_plan.env.is_empty());
    assert!(!claude_plan.warnings.is_empty());

    let opencode_plan =
        build_launch_plan(&base_request(AgentKind::OpenCode, None), &interactive_cli)
            .expect("opencode");
    assert_eq!(
        opencode_plan.command.args,
        vec!["--model", "default", "--prompt", expected_prompt]
    );

    let agy_interactive = build_launch_plan(&base_request(AgentKind::Agy, None), &interactive_cli)
        .expect("agy interactive");
    assert_eq!(
        agy_interactive.command.args,
        vec![
            "--model",
            "default",
            "--prompt-interactive",
            expected_prompt
        ]
    );

    let agy_pipe = build_launch_plan(&base_request(AgentKind::Agy, None), &claude_pipe)
        .expect("agy non-interactive");
    assert_eq!(
        agy_pipe.command.args,
        vec!["--model", "default", "--print", expected_prompt]
    );

    let custom_plan = build_launch_plan(
        &base_request(AgentKind::Custom, Some("my-cli")),
        &interactive_cli,
    )
    .expect("custom plan");
    assert_eq!(custom_plan.command.program, "my-cli");
    assert_eq!(custom_plan.command.args, vec!["--model", "default"]);
    assert_eq!(
        custom_plan.command.initial_input.as_deref(),
        Some("System instructions:\nfollow rules\n\nTask:\nship it\n")
    );
    assert!(custom_plan
        .warnings
        .iter()
        .any(|warning| warning.contains("delivering prompt via stdin")));
}

#[test]
fn supports_explicit_cli_arg_and_disabled_prompt_delivery_and_env_overrides() {
    let request = AgentLaunchRequest {
        kind: AgentKind::Custom,
        command_override: Some("my-runner".to_string()),
        args: vec!["run".to_string()],
        system_prompt: None,
        task_prompt: Some("check status".to_string()),
    };

    let with_flag = build_launch_plan(
        &request,
        &AgentLaunchOptions::default()
            .with_prompt_delivery(PromptDelivery::CliArg {
                flag: Some(" --message ".to_string()),
            })
            .with_env("TERM", "vt100")
            .with_env("AGENT_PROFILE", "strict"),
    )
    .expect("flag delivery builds");
    assert_eq!(
        with_flag.command.args,
        vec!["run", "--message", "Task:\ncheck status"]
    );
    assert_eq!(with_flag.command.initial_input, None);
    assert_eq!(
        with_flag.env,
        vec![
            ("TERM".to_string(), "vt100".to_string()),
            ("AGENT_PROFILE".to_string(), "strict".to_string()),
        ]
    );

    let disabled = build_launch_plan(
        &request,
        &AgentLaunchOptions::default().with_prompt_delivery(PromptDelivery::Disabled),
    )
    .expect("disabled prompt builds");
    assert_eq!(disabled.command.args, vec!["run"]);
    assert_eq!(disabled.command.initial_input, None);

    let invalid_key = build_launch_plan(
        &request,
        &AgentLaunchOptions::default().with_env("BAD=KEY", "value"),
    )
    .expect_err("env key with = is rejected");
    assert_eq!(invalid_key, AdapterError::InvalidEnvironmentKey);

    let nul_value = build_launch_plan(
        &request,
        &AgentLaunchOptions::default().with_env("SAFE_KEY", "secret\0value"),
    )
    .expect_err("env value with NUL is rejected");
    assert_eq!(
        nul_value,
        AdapterError::EnvironmentValueContainsNul("SAFE_KEY".to_string())
    );
    assert!(!nul_value.to_string().contains("secret"));
}

#[test]
fn probes_missing_custom_and_invalid_commands_without_host_dependencies() {
    let custom_missing = probe_agent_with_options(
        AgentKind::Custom,
        &AgentProbeOptions::default().with_path_env(OsString::new()),
    );
    assert_eq!(custom_missing.status, ProbeStatus::MissingCommandOverride);
    assert!(!custom_missing.is_ready());
    assert!(custom_missing.diagnostic.is_some());

    let nul_override = probe_agent_with_options(
        AgentKind::Codex,
        &AgentProbeOptions::default().with_command_override("codex\0bad"),
    );
    assert_eq!(nul_override.status, ProbeStatus::InvalidCommand);
    assert!(!nul_override.is_ready());

    let not_found = probe_agent_with_options(
        AgentKind::Claude,
        &AgentProbeOptions::default().with_path_env(OsString::new()),
    );
    assert_eq!(not_found.status, ProbeStatus::NotFound);
    assert_eq!(not_found.requested_program.as_deref(), Some("claude"));
    assert!(!not_found.is_ready());
    assert!(not_found
        .diagnostic
        .as_deref()
        .is_some_and(|message| message.contains("claude")));
}

#[test]
fn expands_windows_command_candidates_in_pathext_order() {
    assert_eq!(
        expand_program_candidates(
            "agent",
            false,
            Some(OsString::from(".EXE;.CMD").as_os_str())
        ),
        vec!["agent", "agent.EXE", "agent.CMD"]
    );
    assert_eq!(
        expand_program_candidates("agent.exe", true, Some(OsString::from(".CMD").as_os_str())),
        vec!["agent.exe"]
    );
    assert_eq!(
        expand_program_candidates(
            "agent",
            true,
            Some(OsString::from("EXE; .exe;CMD").as_os_str())
        ),
        vec!["agent", "agent.EXE", "agent.CMD"]
    );
}

#[cfg(unix)]
#[test]
fn probes_all_five_agents_with_mock_path_and_extracts_versions() {
    let temp = TempDir::new("probe-all");
    write_script(
        temp.path(),
        "codex",
        "#!/bin/sh\necho 'codex-cli 0.180.0'\n",
        true,
    );
    write_script(
        temp.path(),
        "claude",
        "#!/bin/sh\nprintf '\\033[32mclaude 2.1.0\\033[0m\\n'\n",
        true,
    );
    write_script(
        temp.path(),
        "opencode",
        "#!/bin/sh\necho 'opencode v2.6.7' >&2\n",
        true,
    );
    write_script(
        temp.path(),
        "agy",
        "#!/bin/sh\necho ''\necho '1.6.5'\n",
        true,
    );
    let custom_path = write_script(
        temp.path(),
        "my-custom-agent",
        "#!/bin/sh\necho 'should not run unless requested'\nexit 1\n",
        true,
    );

    let reports = probe_all_agents_with_path(Some(temp.path().as_os_str()), true);
    assert_eq!(reports.len(), 5);

    let codex = reports
        .iter()
        .find(|report| report.kind == AgentKind::Codex)
        .expect("codex report");
    assert_eq!(
        codex.status,
        ProbeStatus::Available,
        "codex diagnostic: {:?}",
        codex.diagnostic
    );
    assert!(codex.is_available());
    assert_eq!(codex.version.as_deref(), Some("codex-cli 0.180.0"));
    assert_eq!(codex.resolved_path, Some(temp.path().join("codex")));

    let claude = reports
        .iter()
        .find(|report| report.kind == AgentKind::Claude)
        .expect("claude report");
    assert_eq!(claude.status, ProbeStatus::Available);
    assert_eq!(claude.version.as_deref(), Some("claude 2.1.0"));

    let opencode = reports
        .iter()
        .find(|report| report.kind == AgentKind::OpenCode)
        .expect("opencode report");
    assert_eq!(opencode.status, ProbeStatus::Available);
    assert_eq!(opencode.version.as_deref(), Some("opencode v2.6.7"));

    let agy = reports
        .iter()
        .find(|report| report.kind == AgentKind::Agy)
        .expect("agy report");
    assert_eq!(agy.status, ProbeStatus::Available);
    assert_eq!(agy.version.as_deref(), Some("1.6.5"));

    let custom_default = reports
        .iter()
        .find(|report| report.kind == AgentKind::Custom)
        .expect("custom report");
    assert_eq!(custom_default.status, ProbeStatus::MissingCommandOverride);

    let custom_with_override = probe_agent_with_options(
        AgentKind::Custom,
        &AgentProbeOptions::default()
            .with_command_override(custom_path.to_string_lossy().into_owned()),
    );
    assert_eq!(custom_with_override.status, ProbeStatus::Available);
    assert_eq!(custom_with_override.version, None);
    assert_eq!(custom_with_override.resolved_path, Some(custom_path));
}

#[cfg(unix)]
#[test]
fn handles_non_executable_directory_nonzero_and_timeout_during_probing() {
    let temp = TempDir::new("probe-edge");

    write_script(temp.path(), "codex", "#!/bin/sh\necho 'nope'\n", false);
    let non_exec = probe_agent_with_options(
        AgentKind::Codex,
        &AgentProbeOptions::default().with_path_env(temp.path().as_os_str()),
    );
    assert_eq!(non_exec.status, ProbeStatus::NotExecutable);
    assert!(!non_exec.is_ready());
    assert!(non_exec
        .diagnostic
        .as_deref()
        .is_some_and(|message| message.contains("execute permission")));

    let dir_as_binary = temp.path().join("claude");
    fs::create_dir_all(&dir_as_binary).expect("create dir named claude");
    let dir_report = probe_agent_with_options(
        AgentKind::Claude,
        &AgentProbeOptions::default().with_path_env(temp.path().as_os_str()),
    );
    assert_eq!(dir_report.status, ProbeStatus::NotExecutable);
    assert!(dir_report
        .diagnostic
        .as_deref()
        .is_some_and(|message| message.contains("directory")));

    write_script(temp.path(), "opencode", "#!/bin/sh\nexit 2\n", true);
    let failing_version = probe_agent_with_options(
        AgentKind::OpenCode,
        &AgentProbeOptions::default().with_path_env(temp.path().as_os_str()),
    );
    assert_eq!(failing_version.status, ProbeStatus::AvailableUnverified);
    assert!(failing_version.is_ready());
    assert!(!failing_version.is_available());
    assert!(failing_version
        .diagnostic
        .as_deref()
        .is_some_and(|message| message.contains("status 2")));

    write_script(temp.path(), "agy", "#!/bin/sh\nexec sleep 5\n", true);
    let timed_out = probe_agent_with_options(
        AgentKind::Agy,
        &AgentProbeOptions::default()
            .with_path_env(temp.path().as_os_str())
            .with_version_timeout(Duration::from_millis(80)),
    );
    assert_eq!(timed_out.status, ProbeStatus::AvailableUnverified);
    assert!(timed_out.is_ready());
    assert!(timed_out
        .diagnostic
        .as_deref()
        .is_some_and(|message| message.contains("timed out")));
}

#[cfg(unix)]
#[test]
fn prepare_launch_resolves_binary_surfaces_unverified_warnings_and_fails_fast_when_missing() {
    let temp = TempDir::new("prepare-launch");
    let codex_bin = write_script(
        temp.path(),
        "codex",
        "#!/bin/sh\necho 'codex-cli 0.180.0'\n",
        true,
    );
    write_script(temp.path(), "agy", "#!/bin/sh\nexit 1\n", true);

    let probe_options = AgentProbeOptions::default().with_path_env(temp.path().as_os_str());
    let codex_plan = prepare_launch(
        &AgentLaunchRequest {
            kind: AgentKind::Codex,
            command_override: None,
            args: Vec::new(),
            system_prompt: None,
            task_prompt: Some("inspect repo".to_string()),
        },
        &probe_options,
    )
    .expect("codex launch prepares");
    assert_eq!(
        codex_plan.command.program,
        codex_bin.to_string_lossy().as_ref()
    );
    assert_eq!(
        codex_plan
            .probe
            .as_ref()
            .and_then(|report| report.version.as_deref()),
        Some("codex-cli 0.180.0")
    );
    assert!(codex_plan.warnings.is_empty());

    let agy_plan = prepare_launch(
        &AgentLaunchRequest {
            kind: AgentKind::Agy,
            command_override: None,
            args: Vec::new(),
            system_prompt: None,
            task_prompt: None,
        },
        &probe_options,
    )
    .expect("unverified binary still prepares with warning");
    assert_eq!(
        agy_plan.probe.as_ref().map(|report| report.status),
        Some(ProbeStatus::AvailableUnverified)
    );
    assert_eq!(agy_plan.warnings.len(), 1);

    let missing_claude = prepare_launch(
        &AgentLaunchRequest {
            kind: AgentKind::Claude,
            command_override: None,
            args: Vec::new(),
            system_prompt: None,
            task_prompt: None,
        },
        &probe_options,
    )
    .expect_err("missing binary fails fast");
    assert!(matches!(
        missing_claude,
        AdapterError::ProgramNotAvailable {
            kind: AgentKind::Claude,
            ..
        }
    ));
}

#[cfg(unix)]
#[test]
fn resolves_relative_custom_binary_against_working_directory() {
    let temp = TempDir::new("relative-bin");
    let bin_dir = temp.path().join("bin");
    fs::create_dir_all(&bin_dir).expect("create bin dir");
    let script = write_script(
        &bin_dir,
        "local-agent",
        "#!/bin/sh\necho 'custom 1.0'\n",
        true,
    );

    let report = probe_agent_with_options(
        AgentKind::Custom,
        &AgentProbeOptions::default()
            .with_command_override("./bin/local-agent")
            .with_working_dir(temp.path())
            .with_version_args(vec!["--version".to_string()]),
    );
    assert_eq!(report.status, ProbeStatus::Available);
    assert_eq!(report.version.as_deref(), Some("custom 1.0"));
    assert_eq!(
        report.resolved_path,
        Some(temp.path().join("./bin/local-agent"))
    );
    assert_eq!(
        fs::canonicalize(report.resolved_path.expect("resolved")).expect("canonical"),
        fs::canonicalize(script).expect("canonical script")
    );
}

#[cfg(unix)]
#[test]
fn path_search_skips_non_executable_shadow_and_respects_skip_version_check() {
    let first_dir = TempDir::new("path-first");
    let second_dir = TempDir::new("path-second");

    write_script(first_dir.path(), "codex", "#!/bin/sh\necho bad\n", false);
    let real_bin = write_script(
        second_dir.path(),
        "codex",
        "#!/bin/sh\necho 'should not execute when skipped'\nexit 1\n",
        true,
    );

    let joined_path =
        std::env::join_paths([first_dir.path(), second_dir.path()]).expect("join PATH");
    let report = probe_agent_with_options(
        AgentKind::Codex,
        &AgentProbeOptions::default()
            .with_path_env(joined_path)
            .with_version_check(false),
    );
    assert_eq!(report.status, ProbeStatus::Available);
    assert_eq!(report.resolved_path, Some(real_bin));
    assert_eq!(report.version, None);
}

#[test]
fn custom_adapter_impl_remains_source_compatible_with_default_trait_methods() {
    struct MinimalAdapter;

    impl AgentAdapter for MinimalAdapter {
        fn build_command(
            &self,
            request: &AgentLaunchRequest,
        ) -> Result<AgentCommand, AdapterError> {
            DefaultAgentAdapter.build_command(request)
        }
    }

    let adapter = MinimalAdapter;
    assert_eq!(adapter.capabilities(AgentKind::Codex).display_name, "Codex");
    let plan = adapter
        .build_launch_plan(
            &AgentLaunchRequest {
                kind: AgentKind::OpenCode,
                command_override: None,
                args: Vec::new(),
                system_prompt: None,
                task_prompt: Some("review diff".to_string()),
            },
            &AgentLaunchOptions::default(),
        )
        .expect("default launch plan builds");
    assert_eq!(plan.command.program, "opencode");
    assert_eq!(plan.command.args, vec!["--prompt", "Task:\nreview diff"]);
    assert_eq!(plan.command.initial_input, None);
}

#[test]
fn exposes_model_and_mcp_capabilities_for_each_adapter() {
    let codex = capabilities_for(AgentKind::Codex);
    assert!(codex.supports_model_flag);
    assert_eq!(codex.model_flag, Some("--model"));
    assert_eq!(codex.mcp_injection_mode, McpInjectionMode::CodexConfigFlag);

    let claude = capabilities_for(AgentKind::Claude);
    assert!(claude.supports_model_flag);
    assert_eq!(claude.model_flag, Some("--model"));
    assert_eq!(
        claude.mcp_injection_mode,
        McpInjectionMode::ClaudeMcpConfigJson
    );

    for kind in [AgentKind::OpenCode, AgentKind::Agy] {
        let capabilities = capabilities_for(kind);
        assert!(capabilities.supports_model_flag);
        assert_eq!(capabilities.model_flag, Some("--model"));
        assert_eq!(
            capabilities.mcp_injection_mode,
            McpInjectionMode::EnvJsonFallback
        );
    }

    let custom = capabilities_for(AgentKind::Custom);
    assert!(!custom.supports_model_flag);
    assert_eq!(custom.model_flag, None);
    assert_eq!(custom.mcp_injection_mode, McpInjectionMode::EnvJsonFallback);
}

#[test]
fn injects_codex_mcp_config_with_toml_escaping_and_model_flag() {
    let plan = build_launch_plan(
        &AgentLaunchRequest {
            kind: AgentKind::Codex,
            command_override: None,
            args: vec!["run".to_string()],
            system_prompt: None,
            task_prompt: None,
        },
        &AgentLaunchOptions::default()
            .with_model("o4-mini")
            .with_mcp_server(
                McpStdioServerConfig::new(
                    "repo-server",
                    "mcp\"server\\bin",
                    vec!["--root".to_string(), "line\n\"quoted".to_string()],
                )
                .expect("valid MCP config"),
            ),
    )
    .expect("codex plan");

    assert_eq!(
        plan.command.args,
        vec![
            "--model",
            "o4-mini",
            "run",
            "-c",
            "mcp_servers.repo-server.command=\"mcp\\\"server\\\\bin\"",
            "-c",
            "mcp_servers.repo-server.args=[\"--root\",\"line\\n\\\"quoted\"]",
        ]
    );
    assert_eq!(
        plan.env,
        vec![("TERM".to_string(), "xterm-256color".to_string())]
    );
    assert!(plan.warnings.is_empty());
}

#[test]
fn injects_claude_mcp_config_as_escaped_inline_json() {
    let plan = build_launch_plan(
        &AgentLaunchRequest {
            kind: AgentKind::Claude,
            command_override: None,
            args: Vec::new(),
            system_prompt: None,
            task_prompt: None,
        },
        &AgentLaunchOptions::default().with_mcp_server(
            McpStdioServerConfig::new(
                "quoted-name",
                "mcp\"server",
                vec!["a\\b".to_string(), "line\nnext".to_string()],
            )
            .expect("valid MCP config"),
        ),
    )
    .expect("claude plan");

    assert_eq!(plan.command.args[0], "--mcp-config");
    assert_eq!(
        plan.command.args[1],
        r#"{"mcpServers":{"quoted-name":{"command":"mcp\"server","args":["a\\b","line\nnext"]}}}"#
    );
    assert_eq!(
        plan.env,
        vec![("TERM".to_string(), "xterm-256color".to_string())]
    );
    assert!(plan.warnings.is_empty());
}

#[test]
fn uses_mcp_environment_fallback_for_opencode_agy_and_custom() {
    let server = McpStdioServerConfig::new(
        "search",
        "mcp-search",
        vec!["--scope".to_string(), "source\"tree".to_string()],
    )
    .expect("valid MCP config");
    for (kind, command_override) in [
        (AgentKind::OpenCode, None),
        (AgentKind::Agy, None),
        (AgentKind::Custom, Some("custom-agent")),
    ] {
        let plan = build_launch_plan(
            &AgentLaunchRequest {
                kind,
                command_override: command_override.map(str::to_string),
                args: Vec::new(),
                system_prompt: None,
                task_prompt: None,
            },
            &AgentLaunchOptions::default().with_mcp_server(server.clone()),
        )
        .expect("fallback MCP plan");
        assert!(plan.env.contains(&(
            "AGENTD_MCP_SERVERS_JSON".to_string(),
            r#"{"mcpServers":{"search":{"command":"mcp-search","args":["--scope","source\"tree"]}}}"#
                .to_string(),
        )));
        assert!(plan.command.args.is_empty());
        assert!(plan
            .warnings
            .iter()
            .any(|warning| warning.contains("AGENTD_MCP_SERVERS_JSON")));
    }
}

#[test]
fn injects_model_flag_for_builtin_adapters_and_env_for_custom() {
    for kind in [
        AgentKind::Codex,
        AgentKind::Claude,
        AgentKind::OpenCode,
        AgentKind::Agy,
    ] {
        let plan = build_launch_plan(
            &AgentLaunchRequest {
                kind,
                command_override: None,
                args: vec!["run".to_string()],
                system_prompt: None,
                task_prompt: None,
            },
            &AgentLaunchOptions::default().with_model("o4-mini"),
        )
        .expect("model flag plan");
        assert_eq!(plan.command.args, vec!["--model", "o4-mini", "run"]);
        assert_eq!(
            plan.env,
            vec![("TERM".to_string(), "xterm-256color".to_string())]
        );
        assert!(plan.warnings.is_empty());
    }

    let custom = build_launch_plan(
        &AgentLaunchRequest {
            kind: AgentKind::Custom,
            command_override: Some("custom-agent".to_string()),
            args: vec!["run".to_string()],
            system_prompt: None,
            task_prompt: None,
        },
        &AgentLaunchOptions::default().with_model("custom-model"),
    )
    .expect("custom model plan");
    assert_eq!(custom.command.args, vec!["run"]);
    assert_eq!(
        custom.env,
        vec![
            ("TERM".to_string(), "xterm-256color".to_string()),
            ("AGENTD_MODEL".to_string(), "custom-model".to_string()),
        ]
    );
    assert!(custom
        .warnings
        .iter()
        .any(|warning| warning.contains("AGENTD_MODEL")));
}

#[test]
fn rejects_invalid_model_and_mcp_values_before_launch() {
    let request = AgentLaunchRequest {
        kind: AgentKind::Codex,
        command_override: None,
        args: Vec::new(),
        system_prompt: None,
        task_prompt: None,
    };
    for (model, expected) in [
        ("", AdapterError::EmptyModel),
        ("   ", AdapterError::EmptyModel),
        ("bad\nmodel", AdapterError::InvalidModel),
        ("bad\0model", AdapterError::ModelContainsNul),
    ] {
        let error = build_launch_plan(&request, &AgentLaunchOptions::default().with_model(model))
            .expect_err("invalid model must be rejected");
        assert_eq!(error, expected);
    }

    let invalid_name = AgentLaunchOptions::default().with_mcp_server(McpStdioServerConfig {
        name: "bad.name".to_string(),
        command: "mcp".to_string(),
        args: Vec::new(),
    });
    assert_eq!(
        build_launch_plan(&request, &invalid_name).expect_err("invalid name"),
        AdapterError::InvalidMcpServerName
    );

    let nul_command = McpStdioServerConfig {
        name: "valid".to_string(),
        command: "mcp\0server".to_string(),
        args: Vec::new(),
    };
    assert_eq!(
        build_launch_plan(
            &request,
            &AgentLaunchOptions::default().with_mcp_server(nul_command)
        )
        .expect_err("NUL command"),
        AdapterError::McpServerCommandContainsNul
    );

    let nul_argument = McpStdioServerConfig {
        name: "valid".to_string(),
        command: "mcp".to_string(),
        args: vec!["bad\0argument".to_string()],
    };
    assert_eq!(
        build_launch_plan(
            &request,
            &AgentLaunchOptions::default().with_mcp_server(nul_argument)
        )
        .expect_err("NUL argument"),
        AdapterError::McpServerArgumentContainsNul
    );
    assert!(McpStdioServerConfig::new("bad.name", "mcp", Vec::new()).is_err());
}

#[test]
#[ignore = "opt-in host check for installed local agent CLIs"]
fn opt_in_probes_local_host_agent_clis() {
    let reports = probe_all_agents();
    assert_eq!(reports.len(), 5);
}

#[test]
fn launch_readiness_covers_native_prompt_modes_for_all_providers() {
    let prompt = Some("private prompt with token=do-not-emit".to_string());
    let cases = [
        (AgentKind::Codex, None),
        (AgentKind::Claude, None),
        (AgentKind::OpenCode, None),
        (AgentKind::Agy, None),
        (AgentKind::Custom, Some("custom-provider")),
    ];

    for (kind, command_override) in cases {
        let request = AgentLaunchRequest {
            kind,
            command_override: command_override.map(str::to_string),
            args: vec!["--safe".to_string()],
            system_prompt: None,
            task_prompt: prompt.clone(),
        };
        let options = AgentLaunchOptions::default()
            .with_prompt_delivery(PromptDelivery::ProviderCli)
            .with_ready_timeout_ms(1_000);
        let plan = build_launch_plan(&request, &options).expect("launch plan");
        let report = &plan.readiness;

        assert_eq!(report.kind, kind);
        assert!(!report.command_digest.is_empty());
        assert_eq!(report.ready_timeout_ms, Some(1_000));
        if kind == AgentKind::Custom {
            assert_eq!(report.status, LaunchReadinessStatus::ReadyWithWarnings);
            assert!(report.diagnostics.iter().any(|diagnostic| diagnostic.code
                == LaunchDiagnosticCode::ProviderNativePromptUnavailable));
        } else {
            assert_eq!(report.status, LaunchReadinessStatus::Ready);
            assert!(report.diagnostics.is_empty());
        }
    }
}

#[test]
fn launch_readiness_flags_pty_stdin_pipe_and_timeout_combinations() {
    let request = AgentLaunchRequest {
        kind: AgentKind::Codex,
        command_override: None,
        args: Vec::new(),
        system_prompt: None,
        task_prompt: Some("do not include this text in diagnostics".to_string()),
    };

    let stdin = build_launch_plan(
        &request,
        &AgentLaunchOptions::default().with_prompt_delivery(PromptDelivery::PtyStdin),
    )
    .expect("PTY plan");
    assert_eq!(
        stdin.readiness.status,
        LaunchReadinessStatus::ReadyWithWarnings
    );
    assert!(stdin
        .readiness
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == LaunchDiagnosticCode::PromptUsesPtyStdin));
    assert!(stdin
        .readiness
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == LaunchDiagnosticCode::ReadyTimeoutNotConfigured));

    let too_short = build_launch_plan(
        &request,
        &AgentLaunchOptions::default()
            .with_prompt_delivery(PromptDelivery::PtyStdin)
            .with_ready_timeout_ms(100),
    )
    .expect("short-timeout plan");
    assert_eq!(
        too_short.readiness.status,
        LaunchReadinessStatus::ReadyWithWarnings
    );
    assert!(too_short
        .readiness
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == LaunchDiagnosticCode::ReadyTimeoutTooShort));

    let pipe = build_launch_plan(
        &request,
        &AgentLaunchOptions::default()
            .with_launch_mode(LaunchMode::NonInteractivePipe)
            .with_prompt_delivery(PromptDelivery::PtyStdin)
            .with_ready_timeout_ms(1_000),
    )
    .expect("pipe plan is built for diagnostics");
    assert_eq!(pipe.readiness.status, LaunchReadinessStatus::Blocked);
    assert!(pipe
        .readiness
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == LaunchDiagnosticCode::PtyStdinRequiresPty));
}

#[test]
fn launch_readiness_reports_mcp_fallback_without_mount_data() {
    let server = McpStdioServerConfig::new(
        "private-server",
        "/absolute/private/mcp",
        vec!["--token".to_string(), "super-secret".to_string()],
    )
    .expect("valid MCP server");
    let request = AgentLaunchRequest {
        kind: AgentKind::OpenCode,
        command_override: None,
        args: Vec::new(),
        system_prompt: None,
        task_prompt: None,
    };
    let plan = build_launch_plan(
        &request,
        &AgentLaunchOptions::default().with_mcp_server(server),
    )
    .expect("MCP plan");
    assert_eq!(
        plan.readiness.status,
        LaunchReadinessStatus::ReadyWithWarnings
    );
    assert!(plan
        .readiness
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == LaunchDiagnosticCode::McpMountFallback));
    let json = plan.readiness.to_json();
    assert!(json.contains("mcp_mount_fallback"));
    assert!(!json.contains("private-server"));
    assert!(!json.contains("/absolute/private/mcp"));
    assert!(!json.contains("super-secret"));
}

#[test]
fn launch_readiness_keeps_invalid_mcp_and_disabled_prompt_safe() {
    let invalid_mcp = McpStdioServerConfig {
        name: "bad.name".to_string(),
        command: "/private/path".to_string(),
        args: vec!["secret".to_string()],
    };
    let request = AgentLaunchRequest {
        kind: AgentKind::Custom,
        command_override: Some("/private/custom-agent".to_string()),
        args: vec!["--api-key".to_string(), "secret-token".to_string()],
        system_prompt: None,
        task_prompt: Some("hidden prompt".to_string()),
    };
    let plan = build_launch_plan(
        &request,
        &AgentLaunchOptions::default()
            .with_prompt_delivery(PromptDelivery::Disabled)
            .with_mcp_server(invalid_mcp),
    )
    .expect_err("invalid MCP should fail normal launch validation");
    assert_eq!(plan, AdapterError::InvalidMcpServerName);

    let command = AgentCommand {
        program: "/private/custom-agent".to_string(),
        args: vec!["--api-key".to_string(), "secret-token".to_string()],
        initial_input: None,
        requires_pty: true,
    };
    let report = assess_launch_readiness(
        AgentKind::Custom,
        &AgentLaunchOptions::default().with_prompt_delivery(PromptDelivery::Disabled),
        &command,
        true,
    );
    assert_eq!(report.status, LaunchReadinessStatus::Blocked);
    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == LaunchDiagnosticCode::PromptDeliveryDisabled));
    let json = report.to_json();
    assert!(!json.contains("/private/custom-agent"));
    assert!(!json.contains("secret-token"));
    assert!(!json.contains("hidden prompt"));
}

#[test]
fn launch_readiness_digest_is_stable_and_excludes_prompt_input() {
    let first = AgentCommand {
        program: "/private/bin/agent".to_string(),
        args: vec!["--mode".to_string(), "safe".to_string()],
        initial_input: Some("first prompt".to_string()),
        requires_pty: true,
    };
    let second = AgentCommand {
        initial_input: Some("second prompt containing a secret".to_string()),
        ..first.clone()
    };
    assert_eq!(
        stable_command_digest(&first),
        stable_command_digest(&second)
    );
    assert_eq!(stable_command_digest(&first).len(), 22);
    assert!(!stable_command_digest(&first).contains("/private/bin/agent"));
}

#[test]
fn launch_profiles_are_declarative_and_safe_to_print() {
    let profiles = launch_profiles();
    assert_eq!(profiles.len(), 5);
    assert_eq!(
        profiles
            .iter()
            .map(|profile| profile.kind)
            .collect::<Vec<_>>(),
        supported_agent_kinds()
    );

    for profile in profiles {
        let printed = format!("{profile:?}");
        assert!(printed.contains("AgentLaunchProfile"));
        assert!(profile.to_json().contains("\"kind\":"));
        assert!(!printed.contains("private/path"));
        assert!(!printed.contains("prompt text"));
        assert!(!printed.contains("secret-token"));
        assert!(!printed.contains("AGENTD_MCP_SERVERS_JSON"));
        assert_eq!(profile.capabilities(), capabilities_for(profile.kind));
    }

    assert_eq!(
        launch_profile_for(AgentKind::Custom).model_injection_mode(),
        ModelInjectionMode::Environment("AGENTD_MODEL")
    );
    assert_eq!(
        launch_profile_for(AgentKind::Claude).mcp_injection_mode(),
        McpInjectionMode::ClaudeMcpConfigJson
    );
}

#[test]
fn profile_launch_golden_model_and_mcp_matrix_covers_all_providers() {
    let mcp = McpStdioServerConfig::new(
        "search",
        "mcp-search",
        vec!["--scope".to_string(), "repo".to_string()],
    )
    .expect("valid MCP config");
    let prompt = "Task:\ninspect";

    let cases = [
        (
            AgentKind::Codex,
            None,
            vec![
                "--model",
                "o4-mini",
                "-c",
                "mcp_servers.search.command=\"mcp-search\"",
                "-c",
                "mcp_servers.search.args=[\"--scope\",\"repo\"]",
                prompt,
            ],
            Vec::<(&str, &str)>::new(),
        ),
        (
            AgentKind::Claude,
            None,
            vec![
                "--model",
                "o4-mini",
                "--mcp-config",
                r#"{"mcpServers":{"search":{"command":"mcp-search","args":["--scope","repo"]}}}"#,
                prompt,
            ],
            Vec::<(&str, &str)>::new(),
        ),
        (
            AgentKind::OpenCode,
            None,
            vec!["--model", "o4-mini", "--prompt", prompt],
            vec![(
                "AGENTD_MCP_SERVERS_JSON",
                r#"{"mcpServers":{"search":{"command":"mcp-search","args":["--scope","repo"]}}}"#,
            )],
        ),
        (
            AgentKind::Agy,
            None,
            vec!["--model", "o4-mini", "--prompt-interactive", prompt],
            vec![(
                "AGENTD_MCP_SERVERS_JSON",
                r#"{"mcpServers":{"search":{"command":"mcp-search","args":["--scope","repo"]}}}"#,
            )],
        ),
        (
            AgentKind::Custom,
            Some("custom-agent"),
            Vec::new(),
            vec![
                ("AGENTD_MODEL", "o4-mini"),
                (
                    "AGENTD_MCP_SERVERS_JSON",
                    r#"{"mcpServers":{"search":{"command":"mcp-search","args":["--scope","repo"]}}}"#,
                ),
            ],
        ),
    ];

    for (kind, command_override, expected_args, expected_env) in cases {
        let request = AgentLaunchRequest {
            kind,
            command_override: command_override.map(str::to_string),
            args: Vec::new(),
            system_prompt: None,
            task_prompt: Some("inspect".to_string()),
        };
        let options = AgentLaunchOptions::default()
            .with_model("o4-mini")
            .with_mcp_server(mcp.clone())
            .with_prompt_delivery(PromptDelivery::ProviderCli)
            .with_ready_timeout_ms(1_000);
        let plan = build_launch_plan_with_profile(&request, launch_profile_for(kind), &options)
            .expect("strict profile plan");
        assert_eq!(plan.command.args, expected_args);
        for (key, value) in expected_env {
            assert!(plan
                .env
                .iter()
                .any(|(actual_key, actual_value)| actual_key == key && actual_value == value));
        }
        assert!(plan.readiness.is_ready());
    }
}

#[test]
fn strict_profile_launch_rejects_invalid_prompt_pty_and_timeout_combinations() {
    let request = AgentLaunchRequest {
        kind: AgentKind::Codex,
        command_override: None,
        args: Vec::new(),
        system_prompt: None,
        task_prompt: Some("inspect".to_string()),
    };

    let pipe_stdin = AgentLaunchOptions::default()
        .with_launch_mode(LaunchMode::NonInteractivePipe)
        .with_prompt_delivery(PromptDelivery::PtyStdin)
        .with_ready_timeout_ms(1_000);
    assert!(matches!(
        build_launch_plan_strict(&request, &pipe_stdin),
        Err(AdapterError::InvalidLaunchCombination { .. })
    ));

    let missing_timeout =
        AgentLaunchOptions::default().with_prompt_delivery(PromptDelivery::PtyStdin);
    assert!(matches!(
        build_launch_plan_strict(&request, &missing_timeout),
        Err(AdapterError::InvalidLaunchCombination { .. })
    ));

    let too_short = AgentLaunchOptions::default()
        .with_prompt_delivery(PromptDelivery::PtyStdin)
        .with_ready_timeout_ms(MIN_SAFE_READY_TIMEOUT_MS - 1);
    assert!(matches!(
        build_launch_plan_strict(&request, &too_short),
        Err(AdapterError::InvalidLaunchCombination { .. })
    ));
}

#[test]
fn portable_mcp_descriptor_contains_only_ids_and_scopes_for_all_profiles() {
    let descriptor = McpMountDescriptor::new(
        "project-tools",
        "project-123",
        "run-456",
        "bot-789",
        vec!["project:read".to_string(), "task:write".to_string()],
    )
    .expect("valid portable descriptor");
    let json = descriptor.to_json();
    assert!(json.contains("project-123"));
    assert!(json.contains("run-456"));
    assert!(json.contains("bot-789"));
    assert!(json.contains("project:read"));
    assert!(!json.contains("/private"));
    assert!(!json.contains("secret"));
    assert!(!json.contains("token"));
    assert_eq!(descriptor.name(), "project-tools");
    assert_eq!(descriptor.project_id(), "project-123");
    assert_eq!(descriptor.run_id(), "run-456");
    assert_eq!(descriptor.bot_id(), "bot-789");
    assert_eq!(descriptor.scopes(), ["project:read", "task:write"]);

    let invalid = McpMountDescriptor::new(
        "project-tools",
        "/private/project",
        "run-456",
        "bot-789",
        vec!["project:read".to_string()],
    )
    .expect_err("absolute paths are not portable descriptor IDs");
    assert_eq!(invalid, AdapterError::InvalidMcpDescriptorIdentifier);

    let config = descriptor.to_stdio_config().expect("fixed MCP launcher");
    assert_eq!(config.command, "agentd");
    assert!(config
        .args
        .windows(2)
        .any(|pair| pair == ["--project-id", "project-123"]));
    assert!(config
        .args
        .windows(2)
        .any(|pair| pair == ["--run-id", "run-456"]));
    assert!(config
        .args
        .windows(2)
        .any(|pair| pair == ["--bot-id", "bot-789"]));
    assert!(config
        .args
        .windows(2)
        .any(|pair| pair == ["--scope", "project:read"]));

    let request = AgentLaunchRequest {
        kind: AgentKind::Codex,
        command_override: None,
        args: Vec::new(),
        system_prompt: None,
        task_prompt: None,
    };
    let options = AgentLaunchOptions::default().with_model("o4-mini");
    for kind in supported_agent_kinds() {
        let request = AgentLaunchRequest {
            kind,
            command_override: (kind == AgentKind::Custom).then(|| "custom-agent".to_string()),
            ..request.clone()
        };
        let plan = build_launch_plan_with_mcp_descriptors(
            &request,
            std::slice::from_ref(&descriptor),
            &options,
        )
        .expect("portable MCP launch plan");
        let rendered = format!("{:?}", plan.profile());
        assert!(!rendered.contains("/private"));
        assert!(
            plan.command
                .args
                .iter()
                .any(|arg| arg.contains("project-123"))
                || plan
                    .env
                    .iter()
                    .any(|(_, value)| value.contains("project-123"))
        );
    }
}

#[test]
fn default_prompt_delivery_prefers_native_modes_and_keeps_custom_on_pty() {
    let expected = [
        (AgentKind::Codex, vec!["Task:\ninspect"], false),
        (AgentKind::Claude, vec!["Task:\ninspect"], false),
        (
            AgentKind::OpenCode,
            vec!["--prompt", "Task:\ninspect"],
            false,
        ),
        (
            AgentKind::Agy,
            vec!["--prompt-interactive", "Task:\ninspect"],
            false,
        ),
    ];
    for (kind, args, uses_stdin) in expected {
        let plan = build_launch_plan(
            &AgentLaunchRequest {
                kind,
                command_override: None,
                args: Vec::new(),
                system_prompt: None,
                task_prompt: Some("inspect".to_string()),
            },
            &AgentLaunchOptions::default(),
        )
        .expect("native prompt plan");
        assert_eq!(plan.command.args, args);
        assert_eq!(plan.command.initial_input.is_some(), uses_stdin);
    }

    let custom = build_launch_plan(
        &AgentLaunchRequest {
            kind: AgentKind::Custom,
            command_override: Some("custom-agent".to_string()),
            args: Vec::new(),
            system_prompt: None,
            task_prompt: Some("inspect".to_string()),
        },
        &AgentLaunchOptions::default(),
    )
    .expect("custom PTY prompt plan");
    assert!(custom.command.initial_input.is_some());
    assert!(custom
        .warnings
        .iter()
        .any(|warning| warning.contains("stdin")));
}

#[test]
fn handshake_timeout_fallback_is_explicit_and_warned() {
    let mut handshake = LaunchHandshake::new(Some("provider-ready".to_string()), Some(1_000));
    assert_eq!(handshake.state(), LaunchHandshakeState::Spawned);
    assert_eq!(
        handshake.begin_waiting().expect("waiting state"),
        LaunchHandshakeState::WaitingReady
    );
    assert_eq!(
        handshake
            .transition_with_fallback(ReadySignal::DeadlineElapsed, true)
            .expect("explicit fallback"),
        LaunchHandshakeState::Ready
    );
    assert!(handshake.fallback_used());
    assert!(handshake
        .fallback_warning()
        .is_some_and(|warning| warning.contains("explicit fallback")));
    assert_eq!(
        handshake
            .transition(ReadySignal::PromptOutput {
                digest: "output".to_string(),
            })
            .expect("prompt sent"),
        LaunchHandshakeState::PromptSent
    );
}

#[test]
fn provider_neutral_handshake_profile_golden_matrix_covers_all_adapters() {
    let expected = [
        (AgentKind::Codex, false, None),
        (AgentKind::Claude, false, None),
        (AgentKind::OpenCode, false, None),
        (AgentKind::Agy, false, None),
        (AgentKind::Custom, true, Some(DEFAULT_READY_TIMEOUT_MS)),
    ];

    for (kind, requires_handshake, default_timeout) in expected {
        let profile = launch_profile_for(kind);
        let handshake_profile = profile.ready_handshake();
        assert_eq!(handshake_profile.requires_handshake, requires_handshake);
        assert_eq!(handshake_profile.default_timeout_ms, default_timeout);
        assert!(handshake_profile.supports_marker);
        assert!(handshake_profile.supports_first_output);
        assert!(handshake_profile.allows_timeout_fallback);
        assert!(handshake_profile.to_json().contains("requires_handshake"));

        let mut handshake = ready_handshake_for(kind, Some("provider-ready".to_string()), None);
        assert_eq!(handshake.adapter_kind(), Some(kind));
        assert_eq!(
            handshake.profile_digest(),
            Some(profile.profile_digest().as_str())
        );
        assert_eq!(
            handshake.begin_waiting(),
            Ok(LaunchHandshakeState::WaitingReady)
        );
        assert_eq!(
            handshake.mark_ready(ReadySignal::provider_marker("provider-ready")),
            LaunchHandshakeResult::Ready
        );
        assert_eq!(handshake.result(), LaunchHandshakeResult::Ready);
    }
}

#[test]
fn handshake_negative_matrix_reports_invalid_timeout_fallback_and_cancel() {
    let mut handshake = LaunchHandshake::new(Some("provider-ready".to_string()), Some(1_000));
    assert_eq!(
        handshake.mark_ready(ReadySignal::prompt_output("private prompt")),
        LaunchHandshakeResult::InvalidTransition
    );
    assert_eq!(
        handshake.last_result(),
        Some(LaunchHandshakeResult::InvalidTransition)
    );
    assert!(handshake
        .safe_json()
        .contains("ready_handshake_invalid_transition"));
    assert_eq!(
        handshake.begin_waiting(),
        Ok(LaunchHandshakeState::WaitingReady)
    );
    assert_eq!(
        handshake.mark_ready(ReadySignal::provider_marker("wrong-marker")),
        LaunchHandshakeResult::InvalidTransition
    );
    assert_eq!(
        handshake.observe_output("first output cannot replace marker"),
        LaunchHandshakeResult::InvalidTransition
    );
    assert_eq!(handshake.on_timeout(false), LaunchHandshakeResult::Timeout);
    assert_eq!(
        handshake.timeout_code(),
        Some(ReadyTimeoutCode::DeadlineElapsed)
    );
    assert_eq!(handshake.fallback(), LaunchHandshakeResult::Fallback);
    assert_eq!(handshake.state(), LaunchHandshakeState::Ready);
    assert_eq!(
        handshake.send_prompt("private prompt"),
        LaunchHandshakeResult::PromptSent
    );
    assert_eq!(
        handshake.cancel_result(),
        LaunchHandshakeResult::InvalidTransition
    );

    let mut cancelled = LaunchHandshake::new(None, None);
    assert_eq!(cancelled.cancel_result(), LaunchHandshakeResult::Cancelled);
    assert_eq!(cancelled.cancel_result(), LaunchHandshakeResult::Cancelled);
    assert_eq!(cancelled.state(), LaunchHandshakeState::Cancelled);
    assert_eq!(cancelled.on_timeout(true), LaunchHandshakeResult::Cancelled);

    let mut unbounded = LaunchHandshake::new(None, None);
    assert_eq!(
        unbounded.begin_waiting(),
        Ok(LaunchHandshakeState::WaitingReady)
    );
    assert_eq!(
        unbounded.observe_output("first output"),
        LaunchHandshakeResult::Ready
    );
    assert_eq!(unbounded.state(), LaunchHandshakeState::Ready);

    let mut timeout_only = LaunchHandshake::new(None, None);
    assert_eq!(
        timeout_only.on_timeout(false),
        LaunchHandshakeResult::Timeout
    );
    assert_eq!(
        timeout_only.timeout_code(),
        Some(ReadyTimeoutCode::NotConfigured)
    );
}

#[test]
fn safe_launch_diagnostics_emit_only_digests_kind_timeout_and_scope_ids() {
    let request = AgentLaunchRequest {
        kind: AgentKind::Custom,
        command_override: Some("/private/agent".to_string()),
        args: vec!["--token".to_string(), "super-secret".to_string()],
        system_prompt: Some("private prompt".to_string()),
        task_prompt: Some("second secret".to_string()),
    };
    let descriptor = McpMountDescriptor::new(
        "tools",
        "project-1",
        "run-2",
        "bot-3",
        vec!["project:read".to_string(), "task:write".to_string()],
    )
    .expect("descriptor");
    let options = AgentLaunchOptions::default()
        .with_ready_timeout_ms(1_000)
        .with_mcp_descriptor(descriptor.clone())
        .expect("descriptor options");
    let plan = build_launch_plan(&request, &options).expect("plan");
    let safe = plan.safe_json();
    assert!(safe.contains("command_digest"));
    assert!(safe.contains("profile_digest"));
    assert!(safe.contains("custom"));
    assert!(!safe.contains("/private/agent"));
    assert!(!safe.contains("super-secret"));
    assert!(!safe.contains("private prompt"));
    assert!(!safe.contains("project-1"));
    assert!(!safe.contains("task:write"));

    let descriptor_safe = descriptor.safe_json();
    assert!(descriptor_safe.contains("project-1"));
    assert!(descriptor_safe.contains("run-2"));
    assert!(descriptor_safe.contains("bot-3"));
    assert!(descriptor_safe.contains("task:write"));
    assert!(!descriptor_safe.contains("secret"));
    assert!(!descriptor_safe.contains("/private"));
}

#[cfg(windows)]
#[test]
fn windows_cfg_golden_resolution_for_all_adapters() {
    for kind in supported_agent_kinds() {
        let profile = launch_profile_for(kind);
        let command = profile.default_program.unwrap_or("custom-agent");
        let candidates =
            expand_program_candidates(command, true, Some(OsString::from(".EXE;.CMD").as_os_str()));
        assert_eq!(candidates[0], command);
        assert!(candidates
            .iter()
            .any(|candidate| candidate.ends_with(".EXE")));
    }
}

#[cfg(not(windows))]
#[test]
fn non_windows_cfg_exercises_windows_resolution_for_all_adapters() {
    for kind in supported_agent_kinds() {
        let profile = launch_profile_for(kind);
        let command = profile.default_program.unwrap_or("custom-agent");
        let candidates =
            expand_program_candidates(command, true, Some(OsString::from(".EXE;.CMD").as_os_str()));
        assert_eq!(candidates[0], command);
        assert!(candidates
            .iter()
            .any(|candidate| candidate.ends_with(".EXE")));
    }
}
