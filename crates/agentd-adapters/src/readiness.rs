//! Pure launch-readiness diagnostics.
//!
//! This module deliberately does not inspect the host, spawn a process, or read a
//! prompt.  It only combines the adapter's declared capabilities with an already
//! built command and launch options.  Diagnostic values contain stable codes and a
//! digest of the command shape.  They never include command text, arguments,
//! paths, environment values, MCP names, or prompt contents.

use std::fmt;

use agentd_domain::AgentKind;

use crate::adapter::{AgentCommand, AgentLaunchOptions, LaunchMode, PromptDelivery};
use crate::capabilities::{
    launch_profile_for, AgentCapabilities, AgentLaunchProfile, McpInjectionMode, PromptDeliveryMode,
};

/// The minimum useful timeout for waiting for a provider's PTY to become ready.
///
/// The value is intentionally conservative and is only used for diagnostics.  A
/// caller remains free to select a different timeout when it owns the handshake.
pub const MIN_SAFE_READY_TIMEOUT_MS: u64 = 250;

/// The default timeout a caller can use when it wants an explicit bounded PTY
/// readiness window.
pub const DEFAULT_READY_TIMEOUT_MS: u64 = 5_000;

/// Stable timeout codes shared by readiness diagnostics and the handshake
/// state machine.  These codes are safe to emit in events because they carry
/// no provider output, prompt, secret, or path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReadyTimeoutCode {
    NotConfigured,
    TooShort,
    DeadlineElapsed,
    FallbackSelected,
}

impl ReadyTimeoutCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotConfigured => "ready_timeout_not_configured",
            Self::TooShort => "ready_timeout_too_short",
            Self::DeadlineElapsed => "ready_timeout_elapsed",
            Self::FallbackSelected => "ready_timeout_fallback",
        }
    }
}

/// Compatibility aliases for callers that use handshake or launch terminology.
pub type HandshakeTimeoutCode = ReadyTimeoutCode;
pub type TimeoutCode = ReadyTimeoutCode;

/// A stable machine-readable diagnostic code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LaunchDiagnosticCode {
    /// A provider-native prompt mode was requested but the capability only has
    /// PTY stdin available.
    ProviderNativePromptUnavailable,
    /// The launch sends the initial prompt over PTY stdin.
    PromptUsesPtyStdin,
    /// PTY stdin was selected for a non-interactive pipe launch.
    PtyStdinRequiresPty,
    /// A prompt was supplied while prompt delivery was disabled.
    PromptDeliveryDisabled,
    /// MCP servers are being passed through the controlled environment fallback.
    McpMountFallback,
    /// An MCP server descriptor is invalid for a readiness assessment.
    McpMountInvalid,
    /// PTY stdin has no bounded ready timeout.
    ReadyTimeoutNotConfigured,
    /// The configured ready timeout is below the safe floor.
    ReadyTimeoutTooShort,
    /// The bounded ready timeout elapsed and the caller explicitly selected
    /// the documented fallback path.
    ReadyTimeoutFallback,
}

impl LaunchDiagnosticCode {
    /// Stable snake-case value suitable for JSON or event payloads.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProviderNativePromptUnavailable => "provider_native_prompt_unavailable",
            Self::PromptUsesPtyStdin => "prompt_uses_pty_stdin",
            Self::PtyStdinRequiresPty => "pty_stdin_requires_pty",
            Self::PromptDeliveryDisabled => "prompt_delivery_disabled",
            Self::McpMountFallback => "mcp_mount_fallback",
            Self::McpMountInvalid => "mcp_mount_invalid",
            Self::ReadyTimeoutNotConfigured => "ready_timeout_not_configured",
            Self::ReadyTimeoutTooShort => "ready_timeout_too_short",
            Self::ReadyTimeoutFallback => "ready_timeout_fallback",
        }
    }

    /// A short, stable summary safe to show to a user or put in an event.
    pub const fn summary(self) -> &'static str {
        match self {
            Self::ProviderNativePromptUnavailable => {
                "provider native prompt is unavailable; PTY stdin fallback is required"
            }
            Self::PromptUsesPtyStdin => "initial prompt will be delivered over PTY stdin",
            Self::PtyStdinRequiresPty => "PTY stdin delivery requires an interactive PTY",
            Self::PromptDeliveryDisabled => "initial prompt is disabled by launch options",
            Self::McpMountFallback => "MCP servers use the controlled environment fallback",
            Self::McpMountInvalid => "MCP mount descriptor failed validation",
            Self::ReadyTimeoutNotConfigured => "PTY prompt delivery has no bounded ready timeout",
            Self::ReadyTimeoutTooShort => "PTY ready timeout is below the safe minimum",
            Self::ReadyTimeoutFallback => {
                "PTY ready timeout elapsed; launch used the explicit fallback path"
            }
        }
    }

    pub const fn timeout_code(self) -> Option<ReadyTimeoutCode> {
        match self {
            Self::ReadyTimeoutNotConfigured => Some(ReadyTimeoutCode::NotConfigured),
            Self::ReadyTimeoutTooShort => Some(ReadyTimeoutCode::TooShort),
            Self::ReadyTimeoutFallback => Some(ReadyTimeoutCode::FallbackSelected),
            Self::ProviderNativePromptUnavailable
            | Self::PromptUsesPtyStdin
            | Self::PtyStdinRequiresPty
            | Self::PromptDeliveryDisabled
            | Self::McpMountFallback
            | Self::McpMountInvalid => None,
        }
    }
}

/// Severity of a launch diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LaunchDiagnosticSeverity {
    Warning,
    Error,
}

impl LaunchDiagnosticSeverity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

/// One safe launch diagnostic.  `command_digest` is a digest of the program and
/// argument shape only, never the full command or prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchDiagnostic {
    pub code: LaunchDiagnosticCode,
    pub severity: LaunchDiagnosticSeverity,
    pub command_digest: String,
}

impl LaunchDiagnostic {
    fn new(
        code: LaunchDiagnosticCode,
        severity: LaunchDiagnosticSeverity,
        command_digest: &str,
    ) -> Self {
        Self {
            code,
            severity,
            command_digest: command_digest.to_string(),
        }
    }

    pub const fn is_error(&self) -> bool {
        matches!(self.severity, LaunchDiagnosticSeverity::Error)
    }

    pub const fn is_warning(&self) -> bool {
        matches!(self.severity, LaunchDiagnosticSeverity::Warning)
    }

    /// Serialize this diagnostic to a small stable JSON object without exposing
    /// any launch input.  This is intentionally dependency-free because the
    /// adapter crate has no JSON dependency of its own.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"code\":\"{}\",\"severity\":\"{}\",\"command_digest\":\"{}\",\"summary\":\"{}\"}}",
            self.code.as_str(),
            self.severity.as_str(),
            escape_json(self.command_digest.as_str()),
            escape_json(self.code.summary()),
        )
    }

    pub fn safe_json(&self) -> String {
        format!(
            "{{\"code\":\"{}\",\"severity\":\"{}\",\"command_digest\":\"{}\"}}",
            self.code.as_str(),
            self.severity.as_str(),
            escape_json(self.command_digest.as_str()),
        )
    }
}

impl fmt::Display for LaunchDiagnostic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_json())
    }
}

/// Overall result of a pure launch-readiness assessment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchReadiness {
    pub kind: AgentKind,
    pub status: LaunchReadinessStatus,
    pub command_digest: String,
    pub ready_timeout_ms: Option<u64>,
    pub diagnostics: Vec<LaunchDiagnostic>,
}

impl LaunchReadiness {
    pub fn is_ready(&self) -> bool {
        !self.has_errors()
    }

    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(LaunchDiagnostic::is_error)
    }

    pub fn is_launchable(&self) -> bool {
        self.is_ready()
    }

    pub fn profile(&self) -> AgentLaunchProfile {
        launch_profile_for(self.kind)
    }

    pub fn profile_digest(&self) -> String {
        self.profile().profile_digest()
    }

    pub fn adapter_kind(&self) -> AgentKind {
        self.kind
    }

    pub fn timeout_code(&self) -> Option<ReadyTimeoutCode> {
        self.diagnostics
            .iter()
            .find_map(|diagnostic| diagnostic.code.timeout_code())
    }

    pub fn timeout_code_str(&self) -> Option<&'static str> {
        self.timeout_code().map(ReadyTimeoutCode::as_str)
    }

    /// Start the provider-neutral handshake described by this report.  The
    /// report contributes only its adapter kind and bounded timeout.
    pub fn handshake(&self, marker_digest: Option<String>) -> LaunchHandshake {
        LaunchHandshake::for_kind(self.kind, marker_digest, self.ready_timeout_ms)
    }

    pub fn with_fallback_warning(mut self) -> Self {
        self.add_fallback_warning();
        self
    }

    pub fn add_fallback_warning(&mut self) {
        if self
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == LaunchDiagnosticCode::ReadyTimeoutFallback)
        {
            return;
        }
        self.diagnostics.push(LaunchDiagnostic::new(
            LaunchDiagnosticCode::ReadyTimeoutFallback,
            LaunchDiagnosticSeverity::Warning,
            &self.command_digest,
        ));
        if self.status == LaunchReadinessStatus::Ready {
            self.status = LaunchReadinessStatus::ReadyWithWarnings;
        }
    }

    pub fn warnings(&self) -> impl Iterator<Item = &LaunchDiagnostic> {
        self.diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.is_warning())
    }

    pub fn errors(&self) -> impl Iterator<Item = &LaunchDiagnostic> {
        self.diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.is_error())
    }

    /// Serialize this report to a small stable JSON object.  Prompt text,
    /// environment values, MCP descriptors, and paths are not represented.
    pub fn to_json(&self) -> String {
        let diagnostics = self
            .diagnostics
            .iter()
            .map(LaunchDiagnostic::to_json)
            .collect::<Vec<_>>()
            .join(",");
        let timeout = self
            .ready_timeout_ms
            .map_or_else(|| "null".to_string(), |value| value.to_string());
        let timeout_code = self
            .timeout_code_str()
            .map_or_else(|| "null".to_string(), |value| format!("\"{value}\""));
        format!(
            "{{\"kind\":\"{}\",\"profile_digest\":\"{}\",\"status\":\"{}\",\"command_digest\":\"{}\",\"ready_timeout_ms\":{},\"timeout_code\":{},\"diagnostics\":[{}]}}",
            agent_kind_as_str(self.kind),
            escape_json(self.profile_digest().as_str()),
            self.status.as_str(),
            escape_json(self.command_digest.as_str()),
            timeout,
            timeout_code,
            diagnostics,
        )
    }

    pub fn safe_json(&self) -> String {
        self.to_json_with_diagnostics(true)
    }

    pub fn safe_summary(&self) -> String {
        self.safe_json()
    }

    fn to_json_with_diagnostics(&self, safe: bool) -> String {
        let diagnostics = self
            .diagnostics
            .iter()
            .map(|diagnostic| {
                if safe {
                    diagnostic.safe_json()
                } else {
                    diagnostic.to_json()
                }
            })
            .collect::<Vec<_>>()
            .join(",");
        let timeout = self
            .ready_timeout_ms
            .map_or_else(|| "null".to_string(), |value| value.to_string());
        let timeout_code = self
            .timeout_code_str()
            .map_or_else(|| "null".to_string(), |value| format!("\"{value}\""));
        format!(
            "{{\"kind\":\"{}\",\"profile_digest\":\"{}\",\"status\":\"{}\",\"command_digest\":\"{}\",\"ready_timeout_ms\":{},\"timeout_code\":{},\"diagnostics\":[{}]}}",
            agent_kind_as_str(self.kind),
            escape_json(self.profile_digest().as_str()),
            self.status.as_str(),
            escape_json(self.command_digest.as_str()),
            timeout,
            timeout_code,
            diagnostics,
        )
    }
}

impl fmt::Display for LaunchReadiness {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_json())
    }
}

/// Stable readiness state derived from the diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LaunchReadinessStatus {
    Ready,
    ReadyWithWarnings,
    Blocked,
}

impl LaunchReadinessStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::ReadyWithWarnings => "ready_with_warnings",
            Self::Blocked => "blocked",
        }
    }
}

/// A type alias that makes the intended use at an adapter boundary explicit.
pub type AgentLaunchReadiness = LaunchReadiness;

/// A type alias for callers that refer to these records as diagnostics.
pub type LaunchReadinessReport = LaunchReadiness;

/// Alias used by launch callers that treat readiness as a plan result.
pub type LaunchReadinessPlan = LaunchReadiness;

/// Assess the readiness of an already-built launch command.
///
/// The function is pure.  `prompt_present` should be the result of composing the
/// system and task prompts, and is only a boolean so prompt contents never enter
/// the diagnostic path.
pub fn diagnose_launch_readiness(
    capabilities: &AgentCapabilities,
    options: &AgentLaunchOptions,
    command: &AgentCommand,
    prompt_present: bool,
) -> LaunchReadiness {
    diagnose_launch_readiness_with_timeout(
        capabilities,
        options,
        command,
        prompt_present,
        options.ready_timeout_ms,
    )
}

/// Assess readiness while supplying a timeout independently of launch options.
/// This is useful for callers that keep transport policy outside
/// `AgentLaunchOptions`.
pub fn diagnose_launch_readiness_with_timeout(
    capabilities: &AgentCapabilities,
    options: &AgentLaunchOptions,
    command: &AgentCommand,
    prompt_present: bool,
    ready_timeout_ms: Option<u64>,
) -> LaunchReadiness {
    diagnose_launch_readiness_with_timeout_and_minimum(
        capabilities,
        options,
        command,
        prompt_present,
        ready_timeout_ms,
        capabilities.pty_profile().min_ready_timeout_ms,
    )
}

/// Assess readiness and record that the caller selected the explicit fallback
/// after the bounded ready timeout elapsed.
pub fn diagnose_launch_readiness_with_fallback(
    capabilities: &AgentCapabilities,
    options: &AgentLaunchOptions,
    command: &AgentCommand,
    prompt_present: bool,
    fallback_used: bool,
) -> LaunchReadiness {
    let mut readiness = diagnose_launch_readiness(capabilities, options, command, prompt_present);
    if fallback_used {
        readiness.add_fallback_warning();
    }
    readiness
}

fn diagnose_launch_readiness_with_timeout_and_minimum(
    capabilities: &AgentCapabilities,
    options: &AgentLaunchOptions,
    command: &AgentCommand,
    prompt_present: bool,
    ready_timeout_ms: Option<u64>,
    min_ready_timeout_ms: u64,
) -> LaunchReadiness {
    let command_digest = stable_command_digest(command);
    let mut diagnostics = Vec::new();

    if prompt_present {
        match &options.prompt_delivery {
            PromptDelivery::Disabled => diagnostics.push(LaunchDiagnostic::new(
                LaunchDiagnosticCode::PromptDeliveryDisabled,
                LaunchDiagnosticSeverity::Error,
                &command_digest,
            )),
            PromptDelivery::ProviderCli => {
                let provider_mode = match options.launch_mode {
                    LaunchMode::InteractivePty => capabilities.interactive_prompt_mode,
                    LaunchMode::NonInteractivePipe => capabilities
                        .non_interactive_prompt_mode
                        .unwrap_or(capabilities.interactive_prompt_mode),
                };
                if matches!(provider_mode, PromptDeliveryMode::PtyStdin)
                    || command.initial_input.is_some()
                {
                    diagnostics.push(LaunchDiagnostic::new(
                        LaunchDiagnosticCode::ProviderNativePromptUnavailable,
                        LaunchDiagnosticSeverity::Warning,
                        &command_digest,
                    ));
                }
            }
            PromptDelivery::PtyStdin => {
                diagnostics.push(LaunchDiagnostic::new(
                    LaunchDiagnosticCode::PromptUsesPtyStdin,
                    LaunchDiagnosticSeverity::Warning,
                    &command_digest,
                ));
            }
            PromptDelivery::CliArg { .. } => {}
        }

        let uses_pty_stdin = matches!(options.prompt_delivery, PromptDelivery::PtyStdin)
            || (matches!(options.prompt_delivery, PromptDelivery::ProviderCli)
                && command.initial_input.is_some());
        if uses_pty_stdin {
            if !command.requires_pty
                || matches!(options.launch_mode, LaunchMode::NonInteractivePipe)
            {
                diagnostics.push(LaunchDiagnostic::new(
                    LaunchDiagnosticCode::PtyStdinRequiresPty,
                    LaunchDiagnosticSeverity::Error,
                    &command_digest,
                ));
            }
            match ready_timeout_ms {
                None => diagnostics.push(LaunchDiagnostic::new(
                    LaunchDiagnosticCode::ReadyTimeoutNotConfigured,
                    LaunchDiagnosticSeverity::Warning,
                    &command_digest,
                )),
                Some(timeout_ms) if timeout_ms < min_ready_timeout_ms => {
                    diagnostics.push(LaunchDiagnostic::new(
                        LaunchDiagnosticCode::ReadyTimeoutTooShort,
                        if timeout_ms == 0 {
                            LaunchDiagnosticSeverity::Error
                        } else {
                            LaunchDiagnosticSeverity::Warning
                        },
                        &command_digest,
                    ));
                }
                Some(_) => {}
            }
        }
    }

    if !options.mcp_servers.is_empty() {
        if options
            .mcp_servers
            .iter()
            .any(|server| server.validate().is_err())
        {
            diagnostics.push(LaunchDiagnostic::new(
                LaunchDiagnosticCode::McpMountInvalid,
                LaunchDiagnosticSeverity::Error,
                &command_digest,
            ));
        } else if matches!(
            capabilities.mcp_injection_mode,
            McpInjectionMode::EnvJsonFallback
        ) {
            diagnostics.push(LaunchDiagnostic::new(
                LaunchDiagnosticCode::McpMountFallback,
                LaunchDiagnosticSeverity::Warning,
                &command_digest,
            ));
        }
    }

    let status = if diagnostics.iter().any(LaunchDiagnostic::is_error) {
        LaunchReadinessStatus::Blocked
    } else if diagnostics.iter().any(LaunchDiagnostic::is_warning) {
        LaunchReadinessStatus::ReadyWithWarnings
    } else {
        LaunchReadinessStatus::Ready
    };

    LaunchReadiness {
        kind: capabilities.kind,
        status,
        command_digest,
        ready_timeout_ms,
        diagnostics,
    }
}

/// Convenience wrapper for callers that start from an agent kind.
pub fn assess_launch_readiness(
    kind: AgentKind,
    options: &AgentLaunchOptions,
    command: &AgentCommand,
    prompt_present: bool,
) -> LaunchReadiness {
    let capabilities = crate::capabilities::capabilities_for(kind);
    diagnose_launch_readiness(&capabilities, options, command, prompt_present)
}

/// Alias with a verb that reads naturally at a launch boundary.
pub fn evaluate_launch_readiness(
    kind: AgentKind,
    options: &AgentLaunchOptions,
    command: &AgentCommand,
    prompt_present: bool,
) -> LaunchReadiness {
    assess_launch_readiness(kind, options, command, prompt_present)
}

/// Assess readiness using a declarative profile rather than a hand-built
/// capability record.  The resulting diagnostics stay safe because the
/// function accepts only prompt presence, not prompt text.
pub fn diagnose_profile_readiness(
    profile: &AgentLaunchProfile,
    options: &AgentLaunchOptions,
    command: &AgentCommand,
    prompt_present: bool,
) -> LaunchReadiness {
    let capabilities = profile.capabilities();
    diagnose_launch_readiness_with_timeout_and_minimum(
        &capabilities,
        options,
        command,
        prompt_present,
        options.ready_timeout_ms,
        profile.pty.min_ready_timeout_ms,
    )
}

/// Alias for callers that use the launch-plan terminology.
pub fn build_readiness_plan(
    profile: &AgentLaunchProfile,
    options: &AgentLaunchOptions,
    command: &AgentCommand,
    prompt_present: bool,
) -> LaunchReadiness {
    diagnose_profile_readiness(profile, options, command, prompt_present)
}

pub fn readiness_for_profile(
    profile: &AgentLaunchProfile,
    options: &AgentLaunchOptions,
    command: &AgentCommand,
    prompt_present: bool,
) -> LaunchReadiness {
    diagnose_profile_readiness(profile, options, command, prompt_present)
}

/// Build a readiness report directly from an agent kind and launch inputs.
pub fn readiness_plan_for(
    kind: AgentKind,
    options: &AgentLaunchOptions,
    command: &AgentCommand,
    prompt_present: bool,
) -> LaunchReadiness {
    let profile = launch_profile_for(kind);
    diagnose_profile_readiness(&profile, options, command, prompt_present)
}

/// Return a deterministic digest of a command's executable and arguments.
///
/// FNV-1a is implemented locally to keep this pure helper dependency-free.  The
/// digest is an identifier, not a security primitive, and is never used for
/// authorization or secret handling.
pub fn stable_command_digest(command: &AgentCommand) -> String {
    let mut hash = 0xcbf29ce484222325_u64;
    hash_bytes(&mut hash, command.program.as_bytes());
    hash_byte(&mut hash, 0xff);
    for argument in &command.args {
        hash_bytes(&mut hash, argument.as_bytes());
        hash_byte(&mut hash, 0xff);
    }
    format!("fnv1a:{hash:016x}")
}

fn hash_bytes(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        hash_byte(hash, *byte);
    }
}

fn hash_byte(hash: &mut u64, byte: u8) {
    *hash ^= u64::from(byte);
    *hash = hash.wrapping_mul(0x100000001b3);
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

/// Safe signals accepted by the launch handshake. Payloads are normalized to
/// bounded digests before they are retained or rendered.
#[derive(Clone, PartialEq, Eq)]
pub enum ReadySignal {
    ProviderMarker {
        digest: String,
    },
    /// A first bounded output observation can establish readiness when the
    /// provider does not expose a stable marker.
    FirstOutput {
        digest: String,
    },
    /// The initial prompt was written after readiness was established.
    PromptOutput {
        digest: String,
    },
    DeadlineElapsed,
}

impl ReadySignal {
    pub fn provider_marker(value: impl AsRef<str>) -> Self {
        Self::ProviderMarker {
            digest: normalize_digest(value.as_ref()),
        }
    }

    pub fn first_output(value: impl AsRef<str>) -> Self {
        Self::FirstOutput {
            digest: normalize_digest(value.as_ref()),
        }
    }

    pub fn prompt_output(value: impl AsRef<str>) -> Self {
        Self::PromptOutput {
            digest: normalize_digest(value.as_ref()),
        }
    }

    pub const fn deadline_elapsed() -> Self {
        Self::DeadlineElapsed
    }
}

impl fmt::Debug for ReadySignal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProviderMarker { digest } => formatter
                .debug_struct("ProviderMarker")
                .field("digest", &normalize_digest(digest))
                .finish(),
            Self::FirstOutput { digest } => formatter
                .debug_struct("FirstOutput")
                .field("digest", &normalize_digest(digest))
                .finish(),
            Self::PromptOutput { digest } => formatter
                .debug_struct("PromptOutput")
                .field("digest", &normalize_digest(digest))
                .finish(),
            Self::DeadlineElapsed => formatter.write_str("DeadlineElapsed"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LaunchHandshakeState {
    Spawned,
    WaitingReady,
    Ready,
    PromptSent,
    TimedOut,
    Cancelled,
    Failed,
}

impl LaunchHandshakeState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Spawned => "spawned",
            Self::WaitingReady => "waiting_ready",
            Self::Ready => "ready",
            Self::PromptSent => "prompt_sent",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::PromptSent | Self::TimedOut | Self::Cancelled | Self::Failed
        )
    }

    pub const fn is_ready(self) -> bool {
        matches!(self, Self::Ready | Self::PromptSent)
    }
}

/// Provider-neutral result values for handshake callers that do not want to
/// branch on a Rust error.  The timeout code is available separately through
/// `LaunchHandshake::timeout_code` and is safe to emit in diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LaunchHandshakeResult {
    Pending,
    Ready,
    Fallback,
    PromptSent,
    Timeout,
    InvalidTransition,
    Cancelled,
    Failed,
}

impl LaunchHandshakeResult {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Ready => "ready",
            Self::Fallback => "fallback",
            Self::PromptSent => "prompt_sent",
            Self::Timeout => "timeout",
            Self::InvalidTransition => "invalid_transition",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    pub const fn is_success(self) -> bool {
        matches!(self, Self::Ready | Self::Fallback | Self::PromptSent)
    }

    pub const fn is_terminal(self) -> bool {
        !matches!(self, Self::Pending)
    }
}

pub type HandshakeResult = LaunchHandshakeResult;
pub type HandshakeOutcome = LaunchHandshakeResult;
pub type ReadyHandshakeResult = LaunchHandshakeResult;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandshakeError {
    InvalidTransition,
    DuplicateReady,
    TimedOut,
    Cancelled,
    Failed,
}

impl HandshakeError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidTransition => "invalid_transition",
            Self::DuplicateReady => "duplicate_ready",
            Self::TimedOut => "timeout",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchHandshake {
    state: LaunchHandshakeState,
    marker_digest: Option<String>,
    deadline_ms: Option<u64>,
    fallback_used: bool,
    adapter_kind: Option<AgentKind>,
    profile_digest: Option<String>,
    timeout_code: Option<ReadyTimeoutCode>,
    last_result: Option<LaunchHandshakeResult>,
}

impl LaunchHandshake {
    pub fn new(marker_digest: Option<String>, deadline_ms: Option<u64>) -> Self {
        Self::from_parts(None, None, marker_digest, deadline_ms)
    }

    pub fn for_profile(
        profile: AgentLaunchProfile,
        marker_digest: Option<String>,
        deadline_ms: Option<u64>,
    ) -> Self {
        Self::from_parts(
            Some(profile.kind),
            Some(profile.profile_digest()),
            marker_digest,
            deadline_ms.or(profile.ready_handshake().default_timeout_ms),
        )
    }

    pub fn from_profile(
        profile: AgentLaunchProfile,
        marker_digest: Option<String>,
        deadline_ms: Option<u64>,
    ) -> Self {
        Self::for_profile(profile, marker_digest, deadline_ms)
    }

    pub fn for_kind(
        kind: AgentKind,
        marker_digest: Option<String>,
        deadline_ms: Option<u64>,
    ) -> Self {
        Self::for_profile(launch_profile_for(kind), marker_digest, deadline_ms)
    }

    pub fn from_kind(
        kind: AgentKind,
        marker_digest: Option<String>,
        deadline_ms: Option<u64>,
    ) -> Self {
        Self::for_kind(kind, marker_digest, deadline_ms)
    }

    fn from_parts(
        adapter_kind: Option<AgentKind>,
        profile_digest: Option<String>,
        marker_digest: Option<String>,
        deadline_ms: Option<u64>,
    ) -> Self {
        Self {
            state: LaunchHandshakeState::Spawned,
            marker_digest: marker_digest.map(|value| normalize_digest(value.as_str())),
            deadline_ms,
            fallback_used: false,
            adapter_kind,
            profile_digest,
            timeout_code: None,
            last_result: None,
        }
    }

    pub fn begin_waiting(&mut self) -> Result<LaunchHandshakeState, HandshakeError> {
        if self.state != LaunchHandshakeState::Spawned {
            return Err(HandshakeError::InvalidTransition);
        }
        self.state = LaunchHandshakeState::WaitingReady;
        Ok(self.state)
    }

    pub fn state(&self) -> LaunchHandshakeState {
        self.state
    }

    pub fn result(&self) -> LaunchHandshakeResult {
        match self.state {
            LaunchHandshakeState::Spawned | LaunchHandshakeState::WaitingReady => {
                LaunchHandshakeResult::Pending
            }
            LaunchHandshakeState::Ready => {
                if self.fallback_used {
                    LaunchHandshakeResult::Fallback
                } else {
                    LaunchHandshakeResult::Ready
                }
            }
            LaunchHandshakeState::PromptSent => LaunchHandshakeResult::PromptSent,
            LaunchHandshakeState::TimedOut => LaunchHandshakeResult::Timeout,
            LaunchHandshakeState::Cancelled => LaunchHandshakeResult::Cancelled,
            LaunchHandshakeState::Failed => LaunchHandshakeResult::Failed,
        }
    }

    pub fn last_result(&self) -> Option<LaunchHandshakeResult> {
        self.last_result
    }

    pub fn outcome(&self) -> LaunchHandshakeResult {
        self.last_result.unwrap_or_else(|| self.result())
    }

    pub fn deadline_ms(&self) -> Option<u64> {
        self.deadline_ms
    }

    pub fn adapter_kind(&self) -> Option<AgentKind> {
        self.adapter_kind
    }

    pub fn profile_digest(&self) -> Option<&str> {
        self.profile_digest.as_deref()
    }

    pub fn marker_digest(&self) -> Option<&str> {
        self.marker_digest.as_deref()
    }

    pub fn timeout_code(&self) -> Option<ReadyTimeoutCode> {
        self.timeout_code
    }

    pub fn timeout_code_str(&self) -> Option<&'static str> {
        self.timeout_code.map(ReadyTimeoutCode::as_str)
    }

    pub fn diagnostic_code(&self) -> Option<&'static str> {
        match self.last_result.unwrap_or_else(|| self.result()) {
            LaunchHandshakeResult::Fallback => Some(ReadyTimeoutCode::FallbackSelected.as_str()),
            LaunchHandshakeResult::Timeout => self.timeout_code_str(),
            LaunchHandshakeResult::InvalidTransition => Some("ready_handshake_invalid_transition"),
            LaunchHandshakeResult::Cancelled => Some("ready_handshake_cancelled"),
            LaunchHandshakeResult::Pending
            | LaunchHandshakeResult::Ready
            | LaunchHandshakeResult::PromptSent
            | LaunchHandshakeResult::Failed => None,
        }
    }

    pub fn fallback_used(&self) -> bool {
        self.fallback_used
    }

    pub fn fallback_warning(&self) -> Option<&'static str> {
        self.fallback_used
            .then_some(LaunchDiagnosticCode::ReadyTimeoutFallback.summary())
    }

    /// Select the explicit timeout fallback. This keeps the public state
    /// sequence at `spawned → waiting_ready → ready → prompt_sent` while
    /// retaining a machine-readable warning that readiness was inferred from
    /// the bounded deadline.
    pub fn fallback_after_deadline(&mut self) -> Result<LaunchHandshakeState, HandshakeError> {
        match self.state {
            LaunchHandshakeState::WaitingReady | LaunchHandshakeState::TimedOut => {
                self.state = LaunchHandshakeState::Ready;
                self.fallback_used = true;
                self.timeout_code = Some(ReadyTimeoutCode::FallbackSelected);
                Ok(self.state)
            }
            LaunchHandshakeState::Spawned => Err(HandshakeError::InvalidTransition),
            LaunchHandshakeState::Ready | LaunchHandshakeState::PromptSent => {
                Err(HandshakeError::DuplicateReady)
            }
            LaunchHandshakeState::Cancelled => Err(HandshakeError::Cancelled),
            LaunchHandshakeState::Failed => Err(HandshakeError::Failed),
        }
    }

    pub fn transition_with_fallback(
        &mut self,
        signal: ReadySignal,
        allow_fallback: bool,
    ) -> Result<LaunchHandshakeState, HandshakeError> {
        if matches!(signal, ReadySignal::DeadlineElapsed) && allow_fallback {
            self.fallback_after_deadline()
        } else {
            self.transition(signal)
        }
    }

    /// Apply a signal and return a provider-neutral result code.  This helper
    /// preserves the older `transition` API while making timeout, fallback,
    /// invalid transition, and cancellation outcomes explicit.
    pub fn transition_result(
        &mut self,
        signal: ReadySignal,
        allow_fallback: bool,
    ) -> LaunchHandshakeResult {
        let result = match self.transition_with_fallback(signal, allow_fallback) {
            Ok(_) => self.result(),
            Err(HandshakeError::TimedOut) => LaunchHandshakeResult::Timeout,
            Err(HandshakeError::Cancelled) => LaunchHandshakeResult::Cancelled,
            Err(HandshakeError::Failed) => LaunchHandshakeResult::Failed,
            Err(HandshakeError::InvalidTransition | HandshakeError::DuplicateReady) => {
                LaunchHandshakeResult::InvalidTransition
            }
        };
        self.last_result = Some(result);
        result
    }

    pub fn on_signal(
        &mut self,
        signal: ReadySignal,
        allow_fallback: bool,
    ) -> LaunchHandshakeResult {
        self.transition_result(signal, allow_fallback)
    }

    pub fn mark_ready(&mut self, signal: ReadySignal) -> LaunchHandshakeResult {
        self.transition_result(signal, false)
    }

    pub fn provider_ready(&mut self, digest: impl AsRef<str>) -> LaunchHandshakeResult {
        self.mark_ready(ReadySignal::provider_marker(digest))
    }

    pub fn observe_output(&mut self, digest: impl AsRef<str>) -> LaunchHandshakeResult {
        self.mark_ready(ReadySignal::first_output(digest))
    }

    pub fn send_prompt(&mut self, digest: impl AsRef<str>) -> LaunchHandshakeResult {
        self.transition_result(ReadySignal::prompt_output(digest), false)
    }

    pub fn on_timeout(&mut self, allow_fallback: bool) -> LaunchHandshakeResult {
        self.transition_result(ReadySignal::DeadlineElapsed, allow_fallback)
    }

    pub fn timeout(&mut self) -> LaunchHandshakeResult {
        self.on_timeout(false)
    }

    pub fn fallback(&mut self) -> LaunchHandshakeResult {
        let result = match self.fallback_after_deadline() {
            Ok(_) => LaunchHandshakeResult::Fallback,
            Err(HandshakeError::TimedOut) => LaunchHandshakeResult::Timeout,
            Err(HandshakeError::Cancelled) => LaunchHandshakeResult::Cancelled,
            Err(HandshakeError::Failed) => LaunchHandshakeResult::Failed,
            Err(HandshakeError::InvalidTransition | HandshakeError::DuplicateReady) => {
                LaunchHandshakeResult::InvalidTransition
            }
        };
        self.last_result = Some(result);
        result
    }

    pub fn transition(
        &mut self,
        signal: ReadySignal,
    ) -> Result<LaunchHandshakeState, HandshakeError> {
        use LaunchHandshakeState::*;
        match (&self.state, signal) {
            (Spawned, ReadySignal::DeadlineElapsed)
            | (WaitingReady, ReadySignal::DeadlineElapsed) => {
                self.state = TimedOut;
                self.timeout_code = Some(if self.deadline_ms.is_some() {
                    ReadyTimeoutCode::DeadlineElapsed
                } else {
                    ReadyTimeoutCode::NotConfigured
                });
                Err(HandshakeError::TimedOut)
            }
            (Spawned, ReadySignal::ProviderMarker { digest }) => {
                self.state = WaitingReady;
                if self.marker_matches(&digest) {
                    self.state = Ready;
                    Ok(self.state)
                } else {
                    Err(HandshakeError::InvalidTransition)
                }
            }
            (WaitingReady, ReadySignal::ProviderMarker { digest }) => {
                if self.marker_matches(&digest) {
                    self.state = Ready;
                    Ok(Ready)
                } else {
                    Err(HandshakeError::InvalidTransition)
                }
            }
            (Spawned, ReadySignal::FirstOutput { .. })
            | (WaitingReady, ReadySignal::FirstOutput { .. }) => {
                if self.marker_digest.is_none() {
                    self.state = Ready;
                    Ok(Ready)
                } else {
                    Err(HandshakeError::InvalidTransition)
                }
            }
            (Ready, ReadySignal::PromptOutput { .. }) => {
                self.state = PromptSent;
                Ok(PromptSent)
            }
            (Ready, ReadySignal::ProviderMarker { .. } | ReadySignal::FirstOutput { .. }) => {
                Err(HandshakeError::DuplicateReady)
            }
            (Ready, ReadySignal::DeadlineElapsed) => Err(HandshakeError::InvalidTransition),
            (Spawned, ReadySignal::PromptOutput { .. })
            | (WaitingReady, ReadySignal::PromptOutput { .. }) => {
                Err(HandshakeError::InvalidTransition)
            }
            (TimedOut, _) => Err(HandshakeError::TimedOut),
            (Cancelled, _) => Err(HandshakeError::Cancelled),
            (Failed, _) => Err(HandshakeError::Failed),
            (PromptSent, _) => Err(HandshakeError::InvalidTransition),
        }
    }

    fn marker_matches(&self, value: &str) -> bool {
        self.marker_digest
            .as_deref()
            .is_some_and(|expected| expected == normalize_digest(value))
    }

    pub fn cancel(&mut self) -> Result<LaunchHandshakeState, HandshakeError> {
        match self.state {
            LaunchHandshakeState::Spawned
            | LaunchHandshakeState::WaitingReady
            | LaunchHandshakeState::Ready => {
                self.state = LaunchHandshakeState::Cancelled;
                Ok(self.state)
            }
            LaunchHandshakeState::Cancelled => Ok(LaunchHandshakeState::Cancelled),
            LaunchHandshakeState::TimedOut => Err(HandshakeError::TimedOut),
            LaunchHandshakeState::PromptSent => Err(HandshakeError::InvalidTransition),
            LaunchHandshakeState::Failed => Err(HandshakeError::Failed),
        }
    }

    pub fn cancel_result(&mut self) -> LaunchHandshakeResult {
        let result = match self.cancel() {
            Ok(_) => LaunchHandshakeResult::Cancelled,
            Err(HandshakeError::TimedOut) => LaunchHandshakeResult::Timeout,
            Err(HandshakeError::Cancelled) => LaunchHandshakeResult::Cancelled,
            Err(HandshakeError::Failed) => LaunchHandshakeResult::Failed,
            Err(HandshakeError::InvalidTransition | HandshakeError::DuplicateReady) => {
                LaunchHandshakeResult::InvalidTransition
            }
        };
        self.last_result = Some(result);
        result
    }

    pub fn fail(&mut self) -> Result<LaunchHandshakeState, HandshakeError> {
        if matches!(
            self.state,
            LaunchHandshakeState::TimedOut
                | LaunchHandshakeState::PromptSent
                | LaunchHandshakeState::Cancelled
                | LaunchHandshakeState::Failed
        ) {
            return Err(match self.state {
                LaunchHandshakeState::TimedOut => HandshakeError::TimedOut,
                LaunchHandshakeState::Cancelled => HandshakeError::Cancelled,
                _ => HandshakeError::InvalidTransition,
            });
        }
        self.state = LaunchHandshakeState::Failed;
        Ok(self.state)
    }

    pub fn safe_json(&self) -> String {
        let kind = self.adapter_kind.map_or_else(
            || "null".to_string(),
            |kind| format!("\"{}\"", agent_kind_as_str(kind)),
        );
        let profile = self.profile_digest.as_deref().map_or_else(
            || "null".to_string(),
            |digest| format!("\"{}\"", escape_json(digest)),
        );
        let timeout_code = self
            .timeout_code_str()
            .map_or_else(|| "null".to_string(), |code| format!("\"{code}\""));
        let diagnostic_code = self
            .diagnostic_code()
            .map_or_else(|| "null".to_string(), |code| format!("\"{code}\""));
        let result = self.last_result.unwrap_or_else(|| self.result());
        format!(
            "{{\"adapter_kind\":{},\"profile_digest\":{},\"state\":\"{}\",\"result\":\"{}\",\"command_digest\":null,\"timeout_code\":{},\"diagnostic_code\":{},\"fallback\":{}}}",
            kind,
            profile,
            self.state.as_str(),
            result.as_str(),
            timeout_code,
            diagnostic_code,
            self.fallback_used,
        )
    }

    pub fn to_json(&self) -> String {
        self.safe_json()
    }
}

impl fmt::Display for LaunchHandshake {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.safe_json())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadyPlanMode {
    NativePrompt,
    PtyStdin,
    CliArg,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyPlan {
    pub mode: ReadyPlanMode,
    pub timeout_ms: Option<u64>,
    pub blocked: bool,
    pub warning: bool,
}

pub fn ready_plan(
    capabilities: &AgentCapabilities,
    delivery: &PromptDelivery,
    timeout_ms: Option<u64>,
) -> ReadyPlan {
    let mode = match delivery {
        PromptDelivery::ProviderCli if capabilities.supports_cli_prompt => {
            ReadyPlanMode::NativePrompt
        }
        PromptDelivery::CliArg { .. } if capabilities.supports_cli_prompt => ReadyPlanMode::CliArg,
        PromptDelivery::Disabled => ReadyPlanMode::Disabled,
        _ => ReadyPlanMode::PtyStdin,
    };
    let min_timeout = capabilities.pty_profile().min_ready_timeout_ms;
    let missing = matches!(mode, ReadyPlanMode::PtyStdin) && timeout_ms.is_none();
    ReadyPlan {
        mode,
        timeout_ms,
        blocked: matches!(mode, ReadyPlanMode::PtyStdin)
            && timeout_ms.is_some_and(|value| value < min_timeout),
        warning: missing || timeout_ms.is_some_and(|value| value < min_timeout),
    }
}

/// Readiness plan helper backed by a provider profile.
pub fn ready_plan_for_profile(
    profile: &AgentLaunchProfile,
    delivery: &PromptDelivery,
    launch_mode: LaunchMode,
    timeout_ms: Option<u64>,
) -> ReadyPlan {
    let capabilities = profile.capabilities();
    let mut plan = ready_plan(&capabilities, delivery, timeout_ms);
    if matches!(launch_mode, LaunchMode::NonInteractivePipe)
        && matches!(plan.mode, ReadyPlanMode::PtyStdin)
    {
        plan.blocked = true;
    }
    plan
}

/// Construct a bounded provider-neutral handshake from a declarative profile.
/// Native prompt profiles still return the same state machine so callers can
/// keep one control path for all adapters.
pub fn ready_handshake_for_profile(
    profile: AgentLaunchProfile,
    marker_digest: Option<String>,
    timeout_ms: Option<u64>,
) -> LaunchHandshake {
    LaunchHandshake::for_profile(profile, marker_digest, timeout_ms)
}

pub fn handshake_for_profile(
    profile: AgentLaunchProfile,
    marker_digest: Option<String>,
    timeout_ms: Option<u64>,
) -> LaunchHandshake {
    ready_handshake_for_profile(profile, marker_digest, timeout_ms)
}

pub fn ready_handshake_for(
    kind: AgentKind,
    marker_digest: Option<String>,
    timeout_ms: Option<u64>,
) -> LaunchHandshake {
    LaunchHandshake::for_kind(kind, marker_digest, timeout_ms)
}

fn bounded_digest(value: &str) -> String {
    let mut hash = 0xcbf29ce484222325_u64;
    hash_bytes(&mut hash, value.as_bytes());
    format!("fnv1a:{hash:016x}")
}

fn normalize_digest(value: &str) -> String {
    if value.len() == 22
        && value.starts_with("fnv1a:")
        && value[6..].bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        value.to_string()
    } else {
        bounded_digest(value)
    }
}
