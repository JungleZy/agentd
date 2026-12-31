use agentd_domain::AgentKind;
use std::fmt;

use crate::readiness::DEFAULT_READY_TIMEOUT_MS;

/// How a provider accepts an initial prompt when the adapter uses its native
/// command-line interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptDeliveryMode {
    PtyStdin,
    PositionalArg,
    FlagArg(&'static str),
}

/// How an adapter adds stdio MCP servers to a provider launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpInjectionMode {
    CodexConfigFlag,
    ClaudeMcpConfigJson,
    EnvJsonFallback,
}

/// How an adapter passes an explicitly selected model to a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelInjectionMode {
    CliFlag(&'static str),
    Environment(&'static str),
    Unsupported,
}

/// Prompt capabilities declared by a provider launch profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptProfile {
    /// Whether PTY stdin is required because the provider has no native prompt
    /// argument. Providers with a native mode should use that mode by default.
    pub requires_stdin: bool,
    pub supports_stdin: bool,
    pub supports_cli: bool,
    pub interactive: PromptDeliveryMode,
    pub non_interactive: Option<PromptDeliveryMode>,
}

impl PromptProfile {
    pub const fn mode(self, interactive: bool) -> PromptDeliveryMode {
        if interactive {
            self.interactive
        } else {
            match self.non_interactive {
                Some(mode) => mode,
                None => self.interactive,
            }
        }
    }
}

/// PTY and readiness timeout policy declared by a provider launch profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtyProfile {
    pub supports_pty: bool,
    pub prefers_pty: bool,
    pub supports_resize: bool,
    pub min_ready_timeout_ms: u64,
    pub default_ready_timeout_ms: Option<u64>,
    pub requires_ready_timeout_for_stdin: bool,
}

/// Provider-neutral policy for the bounded readiness handshake.
///
/// The policy intentionally describes transport behaviour rather than a
/// provider protocol.  A caller may observe a stable provider marker, the
/// first bounded output signal, or choose the explicit deadline fallback.  No
/// marker text, prompt, command, environment value, credential, or path is
/// stored in this profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadyHandshakeProfile {
    /// Whether the launch can send an initial prompt through PTY stdin.
    pub requires_handshake: bool,
    /// Whether a caller may supply a stable marker digest as the ready signal.
    pub supports_marker: bool,
    /// Whether a bounded first-output signal can establish readiness.
    pub supports_first_output: bool,
    /// Whether an elapsed deadline can be explicitly selected as fallback.
    pub allows_timeout_fallback: bool,
    /// Minimum accepted timeout for a PTY stdin handshake.
    pub min_timeout_ms: u64,
    /// Suggested bounded timeout for callers that do not supply one.
    pub default_timeout_ms: Option<u64>,
}

impl ReadyHandshakeProfile {
    pub const fn new(requires_handshake: bool, default_timeout_ms: Option<u64>) -> Self {
        Self {
            requires_handshake,
            supports_marker: true,
            supports_first_output: true,
            allows_timeout_fallback: true,
            min_timeout_ms: MIN_SAFE_READY_TIMEOUT_MS,
            default_timeout_ms,
        }
    }

    pub const fn is_bounded(self) -> bool {
        !self.requires_handshake || self.default_timeout_ms.is_some()
    }

    pub const fn timeout_or_default(self, timeout_ms: Option<u64>) -> Option<u64> {
        match timeout_ms {
            Some(timeout_ms) => Some(timeout_ms),
            None => self.default_timeout_ms,
        }
    }

    /// Stable JSON containing only adapter-neutral policy values.
    pub fn to_json(self) -> String {
        let default_timeout = self
            .default_timeout_ms
            .map_or_else(|| "null".to_string(), |timeout| timeout.to_string());
        format!(
            "{{\"requires_handshake\":{},\"supports_marker\":{},\"supports_first_output\":{},\"allows_timeout_fallback\":{},\"min_timeout_ms\":{},\"default_timeout_ms\":{}}}",
            self.requires_handshake,
            self.supports_marker,
            self.supports_first_output,
            self.allows_timeout_fallback,
            self.min_timeout_ms,
            default_timeout,
        )
    }

    pub fn safe_json(self) -> String {
        self.to_json()
    }
}

/// Short alias for callers that name this policy a handshake capability.
pub type HandshakeProfile = ReadyHandshakeProfile;

/// Model argument policy declared by a provider launch profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelProfile {
    pub injection: ModelInjectionMode,
}

/// MCP argument policy declared by a provider launch profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpProfile {
    pub injection: McpInjectionMode,
}

/// Declarative, provider-specific launch metadata.
///
/// A profile contains only static adapter metadata. It intentionally has no
/// prompt, model value, MCP descriptor, environment value, credential, or path.
/// Dynamic launch data remains in `AgentLaunchRequest` and `AgentLaunchOptions`.
/// This makes the profile safe to log, display, or include in capability
/// responses.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AgentLaunchProfile {
    pub kind: AgentKind,
    pub display_name: &'static str,
    pub default_program: Option<&'static str>,
    pub requires_command_override: bool,
    pub prompt: PromptProfile,
    pub pty: PtyProfile,
    pub model: ModelProfile,
    pub mcp: McpProfile,
    pub supports_structured_protocol: bool,
    pub version_args: &'static [&'static str],
    pub recommended_env: &'static [(&'static str, &'static str)],
    pub install_hint: &'static str,
}

/// Short aliases for callers that use launch-profile terminology without the
/// provider prefix.
pub type LaunchProfile = AgentLaunchProfile;
pub type ProviderLaunchProfile = AgentLaunchProfile;

impl AgentLaunchProfile {
    /// Convert this profile to the compatibility capability shape used by
    /// existing callers.
    pub fn capabilities(self) -> AgentCapabilities {
        AgentCapabilities {
            kind: self.kind,
            display_name: self.display_name,
            default_program: self.default_program,
            requires_command_override: self.requires_command_override,
            supports_pty: self.pty.supports_pty,
            prefers_pty: self.pty.prefers_pty,
            supports_resize: self.pty.supports_resize,
            supports_stdin_prompt: self.prompt.supports_stdin,
            supports_cli_prompt: self.prompt.supports_cli,
            interactive_prompt_mode: self.prompt.interactive,
            non_interactive_prompt_mode: self.prompt.non_interactive,
            supports_structured_protocol: self.supports_structured_protocol,
            supports_model_flag: matches!(self.model.injection, ModelInjectionMode::CliFlag(_)),
            model_flag: match self.model.injection {
                ModelInjectionMode::CliFlag(flag) => Some(flag),
                ModelInjectionMode::Environment(_) | ModelInjectionMode::Unsupported => None,
            },
            mcp_injection_mode: self.mcp.injection,
            version_args: self.version_args,
            recommended_env: self.recommended_env,
            install_hint: self.install_hint,
        }
    }

    pub const fn model_injection_mode(self) -> ModelInjectionMode {
        self.model.injection
    }

    pub const fn model_flag(self) -> Option<&'static str> {
        match self.model.injection {
            ModelInjectionMode::CliFlag(flag) => Some(flag),
            ModelInjectionMode::Environment(_) | ModelInjectionMode::Unsupported => None,
        }
    }

    pub const fn model_environment_key(self) -> Option<&'static str> {
        match self.model.injection {
            ModelInjectionMode::Environment(key) => Some(key),
            ModelInjectionMode::CliFlag(_) | ModelInjectionMode::Unsupported => None,
        }
    }

    pub const fn mcp_injection_mode(self) -> McpInjectionMode {
        self.mcp.injection
    }

    pub const fn mcp_mode(self) -> McpInjectionMode {
        self.mcp.injection
    }

    pub const fn prompt_mode(self, interactive: bool) -> PromptDeliveryMode {
        self.prompt.mode(interactive)
    }

    pub const fn interactive_prompt_mode(self) -> PromptDeliveryMode {
        self.prompt.interactive
    }

    pub const fn non_interactive_prompt_mode(self) -> Option<PromptDeliveryMode> {
        self.prompt.non_interactive
    }

    pub const fn supports_pty(self) -> bool {
        self.pty.supports_pty
    }

    pub const fn min_ready_timeout_ms(self) -> u64 {
        self.pty.min_ready_timeout_ms
    }

    pub const fn default_ready_timeout_ms(self) -> Option<u64> {
        self.pty.default_ready_timeout_ms
    }

    /// Return the provider-neutral readiness policy for this profile.
    ///
    /// Profiles that use native CLI prompt delivery do not need to wait for a
    /// PTY before sending the prompt.  The custom CLI profile uses the bounded
    /// default window because it delivers through PTY stdin.
    pub const fn ready_handshake(self) -> ReadyHandshakeProfile {
        ReadyHandshakeProfile::new(
            self.prompt.requires_stdin,
            if self.prompt.requires_stdin {
                Some(DEFAULT_READY_TIMEOUT_MS)
            } else {
                None
            },
        )
    }

    pub const fn handshake_profile(self) -> ReadyHandshakeProfile {
        self.ready_handshake()
    }

    pub const fn readiness_profile(self) -> ReadyHandshakeProfile {
        self.ready_handshake()
    }

    /// Stable JSON containing profile metadata only. Values supplied by a
    /// launch request are deliberately absent.
    pub fn to_json(self) -> String {
        let model = model_injection_name(self.model.injection);
        let mcp = mcp_injection_name(self.mcp.injection);
        let interactive_prompt = prompt_mode_name(self.prompt.interactive);
        let non_interactive_prompt = self.prompt.non_interactive.map_or_else(
            || "null".to_string(),
            |mode| format!("\"{}\"", prompt_mode_name(mode)),
        );
        let default_timeout = self
            .pty
            .default_ready_timeout_ms
            .map_or_else(|| "null".to_string(), |timeout| timeout.to_string());
        format!(
            "{{\"kind\":\"{}\",\"display_name\":\"{}\",\"prompt\":{{\"interactive\":\"{}\",\"non_interactive\":{},\"requires_stdin\":{},\"supports_stdin\":{},\"supports_cli\":{}}},\"pty\":{{\"supports\":{},\"prefers\":{},\"resize\":{},\"min_ready_timeout_ms\":{},\"default_ready_timeout_ms\":{},\"requires_ready_timeout_for_stdin\":{}}},\"model\":\"{}\",\"mcp\":\"{}\",\"structured_protocol\":{}}}",
            agent_kind_as_str(self.kind),
            escape_json(self.display_name),
            interactive_prompt,
            non_interactive_prompt,
            self.prompt.requires_stdin,
            self.prompt.supports_stdin,
            self.prompt.supports_cli,
            self.pty.supports_pty,
            self.pty.prefers_pty,
            self.pty.supports_resize,
            self.pty.min_ready_timeout_ms,
            default_timeout,
            self.pty.requires_ready_timeout_for_stdin,
            model,
            mcp,
            self.supports_structured_protocol,
        )
    }

    pub fn safe_json(self) -> String {
        self.to_json()
    }

    pub fn safe_summary(self) -> String {
        self.to_json()
    }

    pub fn profile_digest(self) -> String {
        stable_profile_digest(self.to_json().as_str())
    }

    pub fn digest(self) -> String {
        self.profile_digest()
    }
}

impl fmt::Debug for AgentLaunchProfile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Keep this explicit rather than deriving Debug. In particular, a
        // future profile field must be deliberately classified as safe before
        // it can appear in logs or diagnostics.
        formatter
            .debug_struct("AgentLaunchProfile")
            .field("safe", &self.to_json())
            .finish()
    }
}

impl fmt::Display for AgentLaunchProfile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.to_json().as_str())
    }
}

/// Compatibility capability shape consumed by the server and existing
/// adapter callers. New code can use `launch_profile_for` for the complete
/// declarative profile.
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

impl AgentCapabilities {
    pub fn launch_profile(&self) -> AgentLaunchProfile {
        launch_profile_for(self.kind)
    }

    pub fn profile(&self) -> AgentLaunchProfile {
        self.launch_profile()
    }

    pub const fn model_injection_mode(&self) -> ModelInjectionMode {
        match self.model_flag {
            Some(flag) => ModelInjectionMode::CliFlag(flag),
            None if !self.supports_model_flag => ModelInjectionMode::Environment("AGENTD_MODEL"),
            None => ModelInjectionMode::Unsupported,
        }
    }

    pub const fn prompt_profile(&self) -> PromptProfile {
        PromptProfile {
            requires_stdin: matches!(self.kind, AgentKind::Custom),
            supports_stdin: self.supports_stdin_prompt,
            supports_cli: self.supports_cli_prompt,
            interactive: self.interactive_prompt_mode,
            non_interactive: self.non_interactive_prompt_mode,
        }
    }

    pub const fn pty_profile(&self) -> PtyProfile {
        PtyProfile {
            supports_pty: self.supports_pty,
            prefers_pty: self.prefers_pty,
            supports_resize: self.supports_resize,
            min_ready_timeout_ms: MIN_SAFE_READY_TIMEOUT_MS,
            default_ready_timeout_ms: None,
            requires_ready_timeout_for_stdin: true,
        }
    }

    pub const fn min_ready_timeout_ms(&self) -> u64 {
        MIN_SAFE_READY_TIMEOUT_MS
    }

    pub fn ready_handshake(&self) -> ReadyHandshakeProfile {
        self.launch_profile().ready_handshake()
    }

    pub fn handshake_profile(&self) -> ReadyHandshakeProfile {
        self.ready_handshake()
    }

    pub fn readiness_profile(&self) -> ReadyHandshakeProfile {
        self.ready_handshake()
    }
}

const DEFAULT_PTY_ENV: &[(&str, &str)] = &[("TERM", "xterm-256color")];
const VERSION_FLAG: &[&str] = &["--version"];
const NO_VERSION_ARGS: &[&str] = &[];
const MIN_SAFE_READY_TIMEOUT_MS: u64 = 250;

const fn pty_profile() -> PtyProfile {
    PtyProfile {
        supports_pty: true,
        prefers_pty: true,
        supports_resize: true,
        min_ready_timeout_ms: MIN_SAFE_READY_TIMEOUT_MS,
        default_ready_timeout_ms: None,
        requires_ready_timeout_for_stdin: true,
    }
}

const LAUNCH_PROFILES: [AgentLaunchProfile; 5] = [
    AgentLaunchProfile {
        kind: AgentKind::Codex,
        display_name: "Codex",
        default_program: Some("codex"),
        requires_command_override: false,
        prompt: PromptProfile {
            requires_stdin: false,
            supports_stdin: true,
            supports_cli: true,
            interactive: PromptDeliveryMode::PositionalArg,
            non_interactive: Some(PromptDeliveryMode::PositionalArg),
        },
        pty: pty_profile(),
        model: ModelProfile {
            injection: ModelInjectionMode::CliFlag("--model"),
        },
        mcp: McpProfile {
            injection: McpInjectionMode::CodexConfigFlag,
        },
        supports_structured_protocol: false,
        version_args: VERSION_FLAG,
        recommended_env: DEFAULT_PTY_ENV,
        install_hint: "Install Codex CLI and ensure `codex` is on PATH, or pass command_override.",
    },
    AgentLaunchProfile {
        kind: AgentKind::Claude,
        display_name: "Claude Code",
        default_program: Some("claude"),
        requires_command_override: false,
        prompt: PromptProfile {
            requires_stdin: false,
            supports_stdin: true,
            supports_cli: true,
            interactive: PromptDeliveryMode::PositionalArg,
            non_interactive: Some(PromptDeliveryMode::FlagArg("-p")),
        },
        pty: pty_profile(),
        model: ModelProfile {
            injection: ModelInjectionMode::CliFlag("--model"),
        },
        mcp: McpProfile {
            injection: McpInjectionMode::ClaudeMcpConfigJson,
        },
        supports_structured_protocol: false,
        version_args: VERSION_FLAG,
        recommended_env: DEFAULT_PTY_ENV,
        install_hint:
            "Install Claude Code CLI and ensure `claude` is on PATH, or pass command_override.",
    },
    AgentLaunchProfile {
        kind: AgentKind::OpenCode,
        display_name: "OpenCode",
        default_program: Some("opencode"),
        requires_command_override: false,
        prompt: PromptProfile {
            requires_stdin: false,
            supports_stdin: true,
            supports_cli: true,
            interactive: PromptDeliveryMode::FlagArg("--prompt"),
            non_interactive: Some(PromptDeliveryMode::FlagArg("--prompt")),
        },
        pty: pty_profile(),
        model: ModelProfile {
            injection: ModelInjectionMode::CliFlag("--model"),
        },
        mcp: McpProfile {
            injection: McpInjectionMode::EnvJsonFallback,
        },
        supports_structured_protocol: false,
        version_args: VERSION_FLAG,
        recommended_env: DEFAULT_PTY_ENV,
        install_hint:
            "Install OpenCode CLI and ensure `opencode` is on PATH, or pass command_override.",
    },
    AgentLaunchProfile {
        kind: AgentKind::Agy,
        display_name: "Agy",
        default_program: Some("agy"),
        requires_command_override: false,
        prompt: PromptProfile {
            requires_stdin: false,
            supports_stdin: true,
            supports_cli: true,
            interactive: PromptDeliveryMode::FlagArg("--prompt-interactive"),
            non_interactive: Some(PromptDeliveryMode::FlagArg("--print")),
        },
        pty: pty_profile(),
        model: ModelProfile {
            injection: ModelInjectionMode::CliFlag("--model"),
        },
        mcp: McpProfile {
            injection: McpInjectionMode::EnvJsonFallback,
        },
        supports_structured_protocol: false,
        version_args: VERSION_FLAG,
        recommended_env: DEFAULT_PTY_ENV,
        install_hint: "Install Agy CLI and ensure `agy` is on PATH, or pass command_override.",
    },
    AgentLaunchProfile {
        kind: AgentKind::Custom,
        display_name: "Custom CLI",
        default_program: None,
        requires_command_override: true,
        prompt: PromptProfile {
            requires_stdin: true,
            supports_stdin: true,
            supports_cli: false,
            interactive: PromptDeliveryMode::PtyStdin,
            non_interactive: None,
        },
        pty: pty_profile(),
        model: ModelProfile {
            injection: ModelInjectionMode::Environment("AGENTD_MODEL"),
        },
        mcp: McpProfile {
            injection: McpInjectionMode::EnvJsonFallback,
        },
        supports_structured_protocol: false,
        version_args: NO_VERSION_ARGS,
        recommended_env: DEFAULT_PTY_ENV,
        install_hint: "Provide an executable path or command name in command_override.",
    },
];

/// Return the immutable profile table used by all five built-in adapters.
pub fn launch_profiles() -> &'static [AgentLaunchProfile; 5] {
    &LAUNCH_PROFILES
}

/// Return the profile for one provider.
pub fn launch_profile_for(kind: AgentKind) -> AgentLaunchProfile {
    LAUNCH_PROFILES
        .iter()
        .find(|profile| profile.kind == kind)
        .copied()
        .unwrap_or(LAUNCH_PROFILES[4])
}

/// Alias for callers that use the shorter capability terminology.
pub fn profile_for(kind: AgentKind) -> AgentLaunchProfile {
    launch_profile_for(kind)
}

/// Alias for callers that refer to providers explicitly.
pub fn provider_launch_profile(kind: AgentKind) -> AgentLaunchProfile {
    launch_profile_for(kind)
}

pub fn provider_profile_for(kind: AgentKind) -> AgentLaunchProfile {
    launch_profile_for(kind)
}

pub fn all_launch_profiles() -> Vec<AgentLaunchProfile> {
    launch_profiles().to_vec()
}

pub fn supported_agent_kinds() -> [AgentKind; 5] {
    LAUNCH_PROFILES.map(|profile| profile.kind)
}

pub fn capabilities_for(kind: AgentKind) -> AgentCapabilities {
    launch_profile_for(kind).capabilities()
}

pub fn all_capabilities() -> Vec<AgentCapabilities> {
    launch_profiles()
        .iter()
        .copied()
        .map(AgentLaunchProfile::capabilities)
        .collect()
}

fn model_injection_name(mode: ModelInjectionMode) -> &'static str {
    match mode {
        ModelInjectionMode::CliFlag(flag) => flag,
        ModelInjectionMode::Environment(key) => key,
        ModelInjectionMode::Unsupported => "unsupported",
    }
}

fn mcp_injection_name(mode: McpInjectionMode) -> &'static str {
    match mode {
        McpInjectionMode::CodexConfigFlag => "codex_config_flag",
        McpInjectionMode::ClaudeMcpConfigJson => "claude_mcp_config_json",
        McpInjectionMode::EnvJsonFallback => "env_json_fallback",
    }
}

fn prompt_mode_name(mode: PromptDeliveryMode) -> &'static str {
    match mode {
        PromptDeliveryMode::PtyStdin => "pty_stdin",
        PromptDeliveryMode::PositionalArg => "positional_arg",
        PromptDeliveryMode::FlagArg(flag) => flag,
    }
}

fn agent_kind_as_str(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Codex => "codex",
        AgentKind::Claude => "claude",
        AgentKind::OpenCode => "open_code",
        AgentKind::Agy => "agy",
        AgentKind::Custom => "custom",
    }
}

fn escape_json(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            character if character.is_control() => {
                escaped.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => escaped.push(character),
        }
    }
    escaped
}

fn stable_profile_digest(value: &str) -> String {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in value.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("fnv1a:{hash:016x}")
}
