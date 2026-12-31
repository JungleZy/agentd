use agentd_domain::AgentKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptDeliveryMode {
    PtyStdin,
    PositionalArg,
    FlagArg(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpInjectionMode {
    CodexConfigFlag,
    ClaudeMcpConfigJson,
    EnvJsonFallback,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCapabilities {
    pub kind: AgentKind,
    pub display_name: &'static str,
    pub default_program: Option<&'static str>,
    pub requires_command_override: bool,
    pub supports_pty: bool,
    pub prefers_pty: bool,
    pub supports_resize: bool,
    pub supports_stdin_prompt: bool,
    pub supports_cli_prompt: bool,
    pub interactive_prompt_mode: PromptDeliveryMode,
    pub non_interactive_prompt_mode: Option<PromptDeliveryMode>,
    pub supports_structured_protocol: bool,
    pub supports_model_flag: bool,
    pub model_flag: Option<&'static str>,
    pub mcp_injection_mode: McpInjectionMode,
    pub version_args: &'static [&'static str],
    pub recommended_env: &'static [(&'static str, &'static str)],
    pub install_hint: &'static str,
}

const DEFAULT_PTY_ENV: &[(&str, &str)] = &[("TERM", "xterm-256color")];
const VERSION_FLAG: &[&str] = &["--version"];
const NO_VERSION_ARGS: &[&str] = &[];

pub fn supported_agent_kinds() -> [AgentKind; 5] {
    [
        AgentKind::Codex,
        AgentKind::Claude,
        AgentKind::OpenCode,
        AgentKind::Agy,
        AgentKind::Custom,
    ]
}

pub fn capabilities_for(kind: AgentKind) -> AgentCapabilities {
    match kind {
        AgentKind::Codex => AgentCapabilities {
            kind,
            display_name: "Codex",
            default_program: Some("codex"),
            requires_command_override: false,
            supports_pty: true,
            prefers_pty: true,
            supports_resize: true,
            supports_stdin_prompt: true,
            supports_cli_prompt: true,
            interactive_prompt_mode: PromptDeliveryMode::PositionalArg,
            non_interactive_prompt_mode: Some(PromptDeliveryMode::PositionalArg),
            supports_structured_protocol: false,
            supports_model_flag: true,
            model_flag: Some("--model"),
            mcp_injection_mode: McpInjectionMode::CodexConfigFlag,
            version_args: VERSION_FLAG,
            recommended_env: DEFAULT_PTY_ENV,
            install_hint:
                "Install Codex CLI and ensure `codex` is on PATH, or pass command_override.",
        },
        AgentKind::Claude => AgentCapabilities {
            kind,
            display_name: "Claude Code",
            default_program: Some("claude"),
            requires_command_override: false,
            supports_pty: true,
            prefers_pty: true,
            supports_resize: true,
            supports_stdin_prompt: true,
            supports_cli_prompt: true,
            interactive_prompt_mode: PromptDeliveryMode::PositionalArg,
            non_interactive_prompt_mode: Some(PromptDeliveryMode::FlagArg("-p")),
            supports_structured_protocol: false,
            supports_model_flag: true,
            model_flag: Some("--model"),
            mcp_injection_mode: McpInjectionMode::ClaudeMcpConfigJson,
            version_args: VERSION_FLAG,
            recommended_env: DEFAULT_PTY_ENV,
            install_hint:
                "Install Claude Code CLI and ensure `claude` is on PATH, or pass command_override.",
        },
        AgentKind::OpenCode => AgentCapabilities {
            kind,
            display_name: "OpenCode",
            default_program: Some("opencode"),
            requires_command_override: false,
            supports_pty: true,
            prefers_pty: true,
            supports_resize: true,
            supports_stdin_prompt: true,
            supports_cli_prompt: true,
            interactive_prompt_mode: PromptDeliveryMode::FlagArg("--prompt"),
            non_interactive_prompt_mode: Some(PromptDeliveryMode::FlagArg("--prompt")),
            supports_structured_protocol: false,
            supports_model_flag: true,
            model_flag: Some("--model"),
            mcp_injection_mode: McpInjectionMode::EnvJsonFallback,
            version_args: VERSION_FLAG,
            recommended_env: DEFAULT_PTY_ENV,
            install_hint:
                "Install OpenCode CLI and ensure `opencode` is on PATH, or pass command_override.",
        },
        AgentKind::Agy => AgentCapabilities {
            kind,
            display_name: "Agy",
            default_program: Some("agy"),
            requires_command_override: false,
            supports_pty: true,
            prefers_pty: true,
            supports_resize: true,
            supports_stdin_prompt: true,
            supports_cli_prompt: true,
            interactive_prompt_mode: PromptDeliveryMode::FlagArg("--prompt-interactive"),
            non_interactive_prompt_mode: Some(PromptDeliveryMode::FlagArg("--print")),
            supports_structured_protocol: false,
            supports_model_flag: true,
            model_flag: Some("--model"),
            mcp_injection_mode: McpInjectionMode::EnvJsonFallback,
            version_args: VERSION_FLAG,
            recommended_env: DEFAULT_PTY_ENV,
            install_hint: "Install Agy CLI and ensure `agy` is on PATH, or pass command_override.",
        },
        AgentKind::Custom => AgentCapabilities {
            kind,
            display_name: "Custom CLI",
            default_program: None,
            requires_command_override: true,
            supports_pty: true,
            prefers_pty: true,
            supports_resize: true,
            supports_stdin_prompt: true,
            supports_cli_prompt: false,
            interactive_prompt_mode: PromptDeliveryMode::PtyStdin,
            non_interactive_prompt_mode: None,
            supports_structured_protocol: false,
            supports_model_flag: false,
            model_flag: None,
            mcp_injection_mode: McpInjectionMode::EnvJsonFallback,
            version_args: NO_VERSION_ARGS,
            recommended_env: DEFAULT_PTY_ENV,
            install_hint: "Provide an executable path or command name in command_override.",
        },
    }
}

pub fn all_capabilities() -> Vec<AgentCapabilities> {
    supported_agent_kinds()
        .into_iter()
        .map(capabilities_for)
        .collect()
}
