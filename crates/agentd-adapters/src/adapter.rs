use agentd_domain::AgentKind;
use std::time::Duration;
use thiserror::Error;

use crate::capabilities::{
    capabilities_for, launch_profile_for, AgentCapabilities, AgentLaunchProfile,
    ModelInjectionMode, PromptDeliveryMode, ReadyHandshakeProfile,
};
use crate::probe::{probe_agent_with_options, AgentProbeOptions, AgentProbeReport, ProbeStatus};
use crate::readiness::{
    diagnose_launch_readiness, ready_handshake_for, ready_handshake_for_profile, LaunchHandshake,
    LaunchReadiness,
};

#[derive(Clone, PartialEq, Eq)]
pub struct McpStdioServerConfig {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
}

impl std::fmt::Debug for McpStdioServerConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpStdioServerConfig")
            .field("name", &self.name)
            .field("args_count", &self.args.len())
            .field("command_digest", &stable_text_digest(&self.command))
            .finish()
    }
}

impl McpStdioServerConfig {
    pub fn new(
        name: impl Into<String>,
        command: impl Into<String>,
        args: Vec<String>,
    ) -> Result<Self, AdapterError> {
        let config = Self {
            name: name.into(),
            command: command.into(),
            args,
        };
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), AdapterError> {
        validate_mcp_server_config(self)
    }
}

/// Portable MCP launch metadata.  A descriptor carries entity identifiers and
/// granted scopes only.  It never contains a provider command, host path,
/// token, credential reference, or secret.
#[derive(Clone, PartialEq, Eq)]
pub struct McpMountDescriptor {
    name: String,
    project_id: String,
    run_id: String,
    bot_id: String,
    scopes: Vec<String>,
}

pub type McpLaunchDescriptor = McpMountDescriptor;
pub type McpDescriptor = McpMountDescriptor;

impl McpMountDescriptor {
    pub fn new(
        name: impl Into<String>,
        project_id: impl Into<String>,
        run_id: impl Into<String>,
        bot_id: impl Into<String>,
        scopes: Vec<String>,
    ) -> Result<Self, AdapterError> {
        let descriptor = Self {
            name: name.into(),
            project_id: project_id.into(),
            run_id: run_id.into(),
            bot_id: bot_id.into(),
            scopes,
        };
        descriptor.validate()?;
        Ok(descriptor)
    }

    pub fn validate(&self) -> Result<(), AdapterError> {
        validate_mcp_descriptor(self)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    pub fn bot_id(&self) -> &str {
        &self.bot_id
    }

    pub fn scopes(&self) -> &[String] {
        &self.scopes
    }

    /// Convert the portable descriptor to the fixed `agentd mcp` stdio
    /// launcher.  The command is a bare executable name and all arguments are
    /// identifiers or scopes from this descriptor.
    pub fn to_stdio_config(&self) -> Result<McpStdioServerConfig, AdapterError> {
        self.validate()?;
        let mut args = vec![
            "mcp".to_string(),
            "--project-id".to_string(),
            self.project_id.clone(),
            "--run-id".to_string(),
            self.run_id.clone(),
            "--role".to_string(),
            "worker".to_string(),
            "--bot-id".to_string(),
            self.bot_id.clone(),
        ];
        for scope in &self.scopes {
            args.push("--scope".to_string());
            args.push(scope.clone());
        }
        McpStdioServerConfig::new(self.name.clone(), "agentd", args)
    }

    pub fn to_launch_config(&self) -> Result<McpStdioServerConfig, AdapterError> {
        self.to_stdio_config()
    }

    /// Stable JSON containing only portable IDs and scopes.
    pub fn to_json(&self) -> String {
        if self.validate().is_err() {
            return r#"{"redacted":true,"reason":"invalid_mcp_descriptor"}"#.to_string();
        }
        let scopes = self
            .scopes
            .iter()
            .map(|scope| format!("\"{}\"", escape_json_string(scope)))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"name\":\"{}\",\"project_id\":\"{}\",\"run_id\":\"{}\",\"bot_id\":\"{}\",\"scopes\":[{}]}}",
            escape_json_string(&self.name),
            escape_json_string(&self.project_id),
            escape_json_string(&self.run_id),
            escape_json_string(&self.bot_id),
            scopes,
        )
    }

    pub fn safe_json(&self) -> String {
        self.to_json()
    }
}

impl std::fmt::Debug for McpMountDescriptor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpMountDescriptor")
            .field("safe", &self.to_json())
            .finish()
    }
}

impl std::fmt::Display for McpMountDescriptor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.to_json().as_str())
    }
}

#[derive(Clone)]
pub struct AgentLaunchRequest {
    pub kind: AgentKind,
    pub command_override: Option<String>,
    pub args: Vec<String>,
    pub system_prompt: Option<String>,
    pub task_prompt: Option<String>,
}

impl std::fmt::Debug for AgentLaunchRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentLaunchRequest")
            .field("kind", &self.kind)
            .field("argument_count", &self.args.len())
            .field("has_system_prompt", &self.system_prompt.is_some())
            .field("has_task_prompt", &self.task_prompt.is_some())
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct AgentCommand {
    pub program: String,
    pub args: Vec<String>,
    pub initial_input: Option<String>,
    pub requires_pty: bool,
}

impl std::fmt::Debug for AgentCommand {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentCommand")
            .field(
                "command_digest",
                &crate::readiness::stable_command_digest(self),
            )
            .field("requires_pty", &self.requires_pty)
            .field("has_initial_input", &self.initial_input.is_some())
            .finish()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LaunchMode {
    #[default]
    InteractivePty,
    NonInteractivePipe,
}

impl LaunchMode {
    pub const fn is_interactive(self) -> bool {
        matches!(self, Self::InteractivePty)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PromptDelivery {
    #[default]
    ProviderCli,
    PtyStdin,
    CliArg {
        flag: Option<String>,
    },
    Disabled,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct AgentLaunchOptions {
    pub launch_mode: LaunchMode,
    pub prompt_delivery: PromptDelivery,
    pub extra_env: Vec<(String, String)>,
    pub model: Option<String>,
    pub mcp_servers: Vec<McpStdioServerConfig>,
    pub preflight_probe: bool,
    pub resolve_program_path: bool,
    pub probe_options: Option<AgentProbeOptions>,
    /// Optional bounded timeout for a PTY readiness handshake, in milliseconds.
    /// A missing timeout is surfaced as a safe launch diagnostic when prompt
    /// delivery falls back to PTY stdin.
    pub ready_timeout_ms: Option<u64>,
}

impl std::fmt::Debug for AgentLaunchOptions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentLaunchOptions")
            .field("launch_mode", &self.launch_mode)
            .field("prompt_delivery", &self.prompt_delivery)
            .field("extra_env_count", &self.extra_env.len())
            .field("has_model", &self.model.is_some())
            .field("mcp_server_count", &self.mcp_servers.len())
            .field("preflight_probe", &self.preflight_probe)
            .field("resolve_program_path", &self.resolve_program_path)
            .field("ready_timeout_ms", &self.ready_timeout_ms)
            .finish()
    }
}

impl AgentLaunchOptions {
    pub fn with_launch_mode(mut self, mode: LaunchMode) -> Self {
        self.launch_mode = mode;
        self
    }

    pub fn with_prompt_delivery(mut self, delivery: PromptDelivery) -> Self {
        self.prompt_delivery = delivery;
        self
    }

    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_env.push((key.into(), value.into()));
        self
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    pub fn try_with_model(mut self, model: impl Into<String>) -> Result<Self, AdapterError> {
        let model = model.into();
        validate_model(&model)?;
        self.model = Some(model);
        Ok(self)
    }

    pub fn with_mcp_server(mut self, server: McpStdioServerConfig) -> Self {
        self.mcp_servers.push(server);
        self
    }

    pub fn try_with_mcp_server(
        mut self,
        server: McpStdioServerConfig,
    ) -> Result<Self, AdapterError> {
        server.validate()?;
        self.mcp_servers.push(server);
        Ok(self)
    }

    pub fn try_with_mcp_descriptor(
        self,
        descriptor: McpMountDescriptor,
    ) -> Result<Self, AdapterError> {
        let server = descriptor.to_stdio_config()?;
        self.try_with_mcp_server(server)
    }

    pub fn with_mcp_descriptor(self, descriptor: McpMountDescriptor) -> Result<Self, AdapterError> {
        self.try_with_mcp_descriptor(descriptor)
    }

    pub fn with_preflight_probe(mut self, enabled: bool) -> Self {
        self.preflight_probe = enabled;
        self
    }

    pub fn with_resolve_program_path(mut self, enabled: bool) -> Self {
        self.resolve_program_path = enabled;
        self
    }

    pub fn with_probe_options(mut self, options: AgentProbeOptions) -> Self {
        self.probe_options = Some(options);
        self
    }

    pub fn with_ready_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.ready_timeout_ms = Some(timeout_ms);
        self
    }

    pub fn with_ready_timeout(self, timeout: Duration) -> Self {
        let timeout_ms = timeout.as_millis().min(u128::from(u64::MAX)) as u64;
        self.with_ready_timeout_ms(timeout_ms)
    }

    pub fn without_ready_timeout(mut self) -> Self {
        self.ready_timeout_ms = None;
        self
    }

    /// Validate these options against a static provider profile.  This method
    /// does not inspect prompt contents and does not spawn a process.
    pub fn validate_for_profile(
        &self,
        profile: &AgentLaunchProfile,
        prompt_present: bool,
    ) -> Result<(), AdapterError> {
        validate_profile_options(profile, self, prompt_present)
    }

    /// Validate these options against the profile selected by an agent kind.
    pub fn validate_for(&self, kind: AgentKind, prompt_present: bool) -> Result<(), AdapterError> {
        let profile = launch_profile_for(kind);
        self.validate_for_profile(&profile, prompt_present)
    }

    pub fn validate_for_kind(
        &self,
        kind: AgentKind,
        prompt_present: bool,
    ) -> Result<(), AdapterError> {
        self.validate_for(kind, prompt_present)
    }

    /// Return the configured timeout, or the profile's bounded default when
    /// one exists.  Native prompt profiles return `None` because they do not
    /// need a PTY stdin handshake.
    pub fn ready_timeout_for(&self, profile: AgentLaunchProfile) -> Option<u64> {
        profile
            .ready_handshake()
            .timeout_or_default(self.ready_timeout_ms)
    }

    pub fn ready_timeout_for_kind(&self, kind: AgentKind) -> Option<u64> {
        self.ready_timeout_for(launch_profile_for(kind))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct AgentLaunchPlan {
    pub kind: AgentKind,
    pub command: AgentCommand,
    pub capabilities: AgentCapabilities,
    pub env: Vec<(String, String)>,
    pub probe: Option<AgentProbeReport>,
    /// Pure, safe diagnostics for prompt, PTY, MCP, and ready-timeout choices.
    pub readiness: LaunchReadiness,
    pub warnings: Vec<String>,
}

impl AgentLaunchPlan {
    /// Return the static profile that produced this plan.  Dynamic launch
    /// values remain in the command and options and are never part of a
    /// profile.
    pub fn profile(&self) -> AgentLaunchProfile {
        launch_profile_for(self.kind)
    }

    pub fn is_ready(&self) -> bool {
        self.readiness.is_ready()
    }

    pub fn profile_digest(&self) -> String {
        self.profile().profile_digest()
    }

    pub fn command_digest(&self) -> String {
        crate::readiness::stable_command_digest(&self.command)
    }

    /// Build the provider-neutral handshake for this plan.  The returned
    /// state machine retains only adapter kind, profile digest, marker digest,
    /// and a bounded timeout.
    pub fn ready_handshake(&self, marker_digest: Option<String>) -> LaunchHandshake {
        ready_handshake_for_profile(
            self.profile(),
            marker_digest,
            self.readiness.ready_timeout_ms,
        )
    }

    pub fn handshake(&self, marker_digest: Option<String>) -> LaunchHandshake {
        self.ready_handshake(marker_digest)
    }

    /// Safe launch diagnostics for logs and protocol events.  Dynamic command
    /// arguments, prompt text, environment values, MCP commands, credentials,
    /// and paths are excluded.
    pub fn safe_json(&self) -> String {
        let probe_status = self.probe.as_ref().map_or_else(
            || "null".to_string(),
            |probe| format!("\"{:?}\"", probe.status),
        );
        let warnings = self
            .safe_warning_codes()
            .into_iter()
            .map(|code| format!("\"{code}\""))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"adapter_kind\":\"{}\",\"profile_digest\":\"{}\",\"command_digest\":\"{}\",\"readiness\":{},\"probe_status\":{},\"warning_codes\":[{}]}}",
            adapter_kind_as_str(self.kind),
            escape_json(self.profile_digest().as_str()),
            escape_json(self.command_digest().as_str()),
            self.readiness.safe_json(),
            probe_status,
            warnings,
        )
    }

    pub fn diagnostics_json(&self) -> String {
        self.safe_json()
    }

    pub fn safe_warning_codes(&self) -> Vec<&'static str> {
        self.readiness
            .warnings()
            .map(|diagnostic| diagnostic.code.as_str())
            .collect()
    }
}

impl std::fmt::Debug for AgentLaunchPlan {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentLaunchPlan")
            .field("safe", &self.safe_json())
            .finish()
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AdapterError {
    #[error("agent command is empty")]
    EmptyCommand,
    #[error("custom agent requires command_override")]
    CustomCommandRequired,
    #[error("agent command contains a NUL byte")]
    CommandContainsNul,
    #[error("agent command contains a newline or control character")]
    InvalidCommand,
    #[error("agent argument contains a NUL byte")]
    ArgumentContainsNul,
    #[error("agent prompt contains a NUL byte")]
    PromptContainsNul,
    #[error("agent model is empty")]
    EmptyModel,
    #[error("agent model contains a NUL byte")]
    ModelContainsNul,
    #[error("agent model contains a control character")]
    InvalidModel,
    #[error("MCP server name is empty")]
    EmptyMcpServerName,
    #[error("MCP server name is invalid")]
    InvalidMcpServerName,
    #[error("MCP server name is too long")]
    McpServerNameTooLong,
    #[error("MCP server command is empty")]
    EmptyMcpServerCommand,
    #[error("MCP server command contains a NUL byte")]
    McpServerCommandContainsNul,
    #[error("MCP server command contains a control character")]
    InvalidMcpServerCommand,
    #[error("MCP server argument contains a NUL byte")]
    McpServerArgumentContainsNul,
    #[error("MCP descriptor project ID is empty")]
    EmptyMcpProjectId,
    #[error("MCP descriptor run ID is empty")]
    EmptyMcpRunId,
    #[error("MCP descriptor bot ID is empty")]
    EmptyMcpBotId,
    #[error("MCP descriptor identifier is invalid")]
    InvalidMcpDescriptorIdentifier,
    #[error("MCP descriptor scopes are empty")]
    EmptyMcpScopes,
    #[error("MCP descriptor scope is invalid")]
    InvalidMcpScope,
    #[error("environment variable key is invalid")]
    InvalidEnvironmentKey,
    #[error("environment variable {0} contains a NUL byte")]
    EnvironmentValueContainsNul(String),
    #[error("launch profile kind does not match request kind")]
    LaunchProfileKindMismatch,
    #[error("invalid launch combination: {reason}")]
    InvalidLaunchCombination { reason: &'static str },
    #[error("agent launch unavailable: adapter={kind:?} code=program_not_available")]
    ProgramNotAvailable {
        kind: AgentKind,
        program: String,
        detail: String,
    },
}

pub trait AgentAdapter: Send + Sync {
    fn build_command(&self, request: &AgentLaunchRequest) -> Result<AgentCommand, AdapterError>;

    fn capabilities(&self, kind: AgentKind) -> AgentCapabilities {
        capabilities_for(kind)
    }

    fn handshake_profile(&self, kind: AgentKind) -> ReadyHandshakeProfile {
        self.capabilities(kind).ready_handshake()
    }

    fn ready_profile(&self, kind: AgentKind) -> ReadyHandshakeProfile {
        self.handshake_profile(kind)
    }

    fn probe(&self, kind: AgentKind, options: &AgentProbeOptions) -> AgentProbeReport {
        probe_agent_with_options(kind, options)
    }

    /// Construct the provider-neutral bounded readiness handshake. Adapter
    /// implementations may override this policy, but callers never need to
    /// branch on provider names.
    fn ready_handshake(
        &self,
        kind: AgentKind,
        marker_digest: Option<String>,
        timeout_ms: Option<u64>,
    ) -> LaunchHandshake {
        ready_handshake_for(kind, marker_digest, timeout_ms)
    }

    fn handshake(
        &self,
        kind: AgentKind,
        marker_digest: Option<String>,
        timeout_ms: Option<u64>,
    ) -> LaunchHandshake {
        self.ready_handshake(kind, marker_digest, timeout_ms)
    }

    fn safe_launch_diagnostics(&self, plan: &AgentLaunchPlan) -> String {
        plan.safe_json()
    }

    fn build_launch_plan(
        &self,
        request: &AgentLaunchRequest,
        options: &AgentLaunchOptions,
    ) -> Result<AgentLaunchPlan, AdapterError> {
        DefaultAgentAdapter.build_launch_plan(request, options)
    }

    /// Build a launch plan through a declarative profile and reject capability
    /// mismatches before command construction.  The existing
    /// `build_launch_plan` method remains diagnostic-first for source
    /// compatibility with callers that intentionally inspect blocked plans.
    fn build_launch_plan_with_profile(
        &self,
        request: &AgentLaunchRequest,
        profile: AgentLaunchProfile,
        options: &AgentLaunchOptions,
    ) -> Result<AgentLaunchPlan, AdapterError> {
        DefaultAgentAdapter.build_launch_plan_with_profile(request, profile, options)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultAgentAdapter;

impl AgentAdapter for DefaultAgentAdapter {
    fn build_command(&self, request: &AgentLaunchRequest) -> Result<AgentCommand, AdapterError> {
        let program = resolve_command_program(request)?;
        validate_args_and_prompts(request)?;
        Ok(AgentCommand {
            program,
            args: request.args.clone(),
            initial_input: compose_prompt(
                request.system_prompt.as_deref(),
                request.task_prompt.as_deref(),
            ),
            requires_pty: true,
        })
    }

    fn build_launch_plan(
        &self,
        request: &AgentLaunchRequest,
        options: &AgentLaunchOptions,
    ) -> Result<AgentLaunchPlan, AdapterError> {
        let capabilities = self.capabilities(request.kind);
        let mut program = resolve_command_program(request)?;
        validate_args_and_prompts(request)?;
        validate_launch_options(options)?;
        let mut warnings = Vec::new();

        let probe = if options.preflight_probe || options.resolve_program_path {
            let mut probe_options = options.probe_options.clone().unwrap_or_default();
            if probe_options.command_override.is_none() {
                probe_options.command_override = request.command_override.clone();
            }
            if !options.preflight_probe {
                probe_options.run_version_check = false;
            }
            let report = self.probe(request.kind, &probe_options);
            if !report.is_ready() {
                return Err(AdapterError::ProgramNotAvailable {
                    kind: request.kind,
                    program,
                    detail: report
                        .diagnostic
                        .unwrap_or_else(|| format!("probe status {:?}", report.status)),
                });
            }
            if report.status == ProbeStatus::AvailableUnverified {
                if let Some(diagnostic) = &report.diagnostic {
                    warnings.push(diagnostic.clone());
                }
            }
            if options.resolve_program_path {
                if let Some(resolved) = &report.resolved_path {
                    program = resolved.to_string_lossy().into_owned();
                }
            }
            Some(report)
        } else {
            None
        };

        let requires_pty = matches!(options.launch_mode, LaunchMode::InteractivePty);
        if !requires_pty && capabilities.prefers_pty && request.kind != AgentKind::Custom {
            warnings.push(format!(
                "{} prefers a PTY; non-interactive pipe mode may limit interactive features.",
                capabilities.display_name
            ));
        }

        let mut args = request.args.clone();
        let mut generated_env = Vec::new();
        apply_model_option(
            &capabilities,
            options,
            &mut args,
            &mut generated_env,
            &mut warnings,
        );
        apply_mcp_options(
            &capabilities,
            &options.mcp_servers,
            &mut args,
            &mut generated_env,
            &mut warnings,
        );
        let prompt = compose_prompt(
            request.system_prompt.as_deref(),
            request.task_prompt.as_deref(),
        );
        let prompt_present = prompt.is_some();
        let initial_input = apply_prompt_delivery(
            &capabilities,
            options.launch_mode,
            &options.prompt_delivery,
            prompt,
            &mut args,
            &mut warnings,
        )?;

        generated_env.extend(options.extra_env.iter().cloned());
        let env = build_launch_env(&capabilities, requires_pty, &generated_env)?;
        let command = AgentCommand {
            program,
            args,
            initial_input,
            requires_pty,
        };
        let readiness = diagnose_launch_readiness(&capabilities, options, &command, prompt_present);

        Ok(AgentLaunchPlan {
            kind: request.kind,
            command,
            capabilities,
            env,
            probe,
            readiness,
            warnings,
        })
    }

    fn build_launch_plan_with_profile(
        &self,
        request: &AgentLaunchRequest,
        profile: AgentLaunchProfile,
        options: &AgentLaunchOptions,
    ) -> Result<AgentLaunchPlan, AdapterError> {
        if profile.kind != request.kind {
            return Err(AdapterError::LaunchProfileKindMismatch);
        }
        validate_profile_launch_options(&profile, request, options)?;
        let plan = self.build_launch_plan(request, options)?;
        if !plan.readiness.is_ready() {
            return Err(AdapterError::InvalidLaunchCombination {
                reason: "launch readiness is blocked",
            });
        }
        Ok(plan)
    }
}

pub fn build_command(request: &AgentLaunchRequest) -> Result<AgentCommand, AdapterError> {
    DefaultAgentAdapter.build_command(request)
}

pub fn ready_handshake_for_kind(
    kind: AgentKind,
    marker_digest: Option<String>,
    timeout_ms: Option<u64>,
) -> LaunchHandshake {
    ready_handshake_for(kind, marker_digest, timeout_ms)
}

pub fn handshake_for_kind(
    kind: AgentKind,
    marker_digest: Option<String>,
    timeout_ms: Option<u64>,
) -> LaunchHandshake {
    ready_handshake_for_kind(kind, marker_digest, timeout_ms)
}

pub fn build_launch_plan(
    request: &AgentLaunchRequest,
    options: &AgentLaunchOptions,
) -> Result<AgentLaunchPlan, AdapterError> {
    DefaultAgentAdapter.build_launch_plan(request, options)
}

/// Build a launch plan from the provider's declarative profile.  This is the
/// strict launch boundary for callers that are ready to spawn a process.
pub fn build_launch_plan_with_profile(
    request: &AgentLaunchRequest,
    profile: AgentLaunchProfile,
    options: &AgentLaunchOptions,
) -> Result<AgentLaunchPlan, AdapterError> {
    DefaultAgentAdapter.build_launch_plan_with_profile(request, profile, options)
}

/// Alias with an explicit source-of-truth name for callers migrating from
/// provider-specific launch code.
pub fn build_launch_plan_from_profile(
    request: &AgentLaunchRequest,
    profile: AgentLaunchProfile,
    options: &AgentLaunchOptions,
) -> Result<AgentLaunchPlan, AdapterError> {
    build_launch_plan_with_profile(request, profile, options)
}

/// Strict profile-backed launch plan using the profile selected by `kind`.
pub fn build_launch_plan_strict(
    request: &AgentLaunchRequest,
    options: &AgentLaunchOptions,
) -> Result<AgentLaunchPlan, AdapterError> {
    build_launch_plan_with_profile(request, launch_profile_for(request.kind), options)
}

/// Build a strict plan from portable MCP descriptors.  The descriptors are
/// converted to the fixed `agentd mcp` launcher before any provider-specific
/// command or environment values are produced.
pub fn build_launch_plan_with_mcp_descriptors(
    request: &AgentLaunchRequest,
    descriptors: &[McpMountDescriptor],
    options: &AgentLaunchOptions,
) -> Result<AgentLaunchPlan, AdapterError> {
    let mut options = options.clone();
    for descriptor in descriptors {
        options = options.try_with_mcp_descriptor(descriptor.clone())?;
    }
    build_launch_plan_strict(request, &options)
}

pub fn build_launch_plan_with_descriptors(
    request: &AgentLaunchRequest,
    descriptors: &[McpMountDescriptor],
    options: &AgentLaunchOptions,
) -> Result<AgentLaunchPlan, AdapterError> {
    build_launch_plan_with_mcp_descriptors(request, descriptors, options)
}

/// Validate a launch request and options without spawning or probing a process.
/// Prompt text is represented by a boolean to keep diagnostics and errors safe.
pub fn validate_launch_profile(
    request: &AgentLaunchRequest,
    options: &AgentLaunchOptions,
    prompt_present: bool,
) -> Result<(), AdapterError> {
    let profile = launch_profile_for(request.kind);
    validate_profile_options(&profile, options, prompt_present)
}

pub fn validate_launch_options_for_profile(
    profile: &AgentLaunchProfile,
    options: &AgentLaunchOptions,
    prompt_present: bool,
) -> Result<(), AdapterError> {
    validate_profile_options(profile, options, prompt_present)
}

pub fn prepare_launch(
    request: &AgentLaunchRequest,
    probe_options: &AgentProbeOptions,
) -> Result<AgentLaunchPlan, AdapterError> {
    let options = AgentLaunchOptions::default()
        .with_preflight_probe(true)
        .with_resolve_program_path(true)
        .with_probe_options(probe_options.clone());
    DefaultAgentAdapter.build_launch_plan(request, &options)
}

pub fn default_command_for(kind: AgentKind) -> Option<&'static str> {
    default_program(kind)
}

fn default_program(kind: AgentKind) -> Option<&'static str> {
    capabilities_for(kind).default_program
}

fn resolve_command_program(request: &AgentLaunchRequest) -> Result<String, AdapterError> {
    if let Some(raw) = request.command_override.as_deref() {
        if raw.contains('\0') {
            return Err(AdapterError::CommandContainsNul);
        }
    }

    let program = request
        .command_override
        .as_deref()
        .map(str::trim)
        .filter(|program| !program.is_empty())
        .map(str::to_owned)
        .or_else(|| default_program(request.kind).map(str::to_string))
        .ok_or(AdapterError::CustomCommandRequired)?;

    if program.is_empty() {
        return Err(AdapterError::EmptyCommand);
    }
    if program.contains('\0') {
        return Err(AdapterError::CommandContainsNul);
    }
    if program.chars().any(char::is_control) {
        return Err(AdapterError::InvalidCommand);
    }
    Ok(program)
}

fn validate_args_and_prompts(request: &AgentLaunchRequest) -> Result<(), AdapterError> {
    if request.args.iter().any(|argument| argument.contains('\0')) {
        return Err(AdapterError::ArgumentContainsNul);
    }
    if request
        .system_prompt
        .as_deref()
        .is_some_and(|prompt| prompt.contains('\0'))
        || request
            .task_prompt
            .as_deref()
            .is_some_and(|prompt| prompt.contains('\0'))
    {
        return Err(AdapterError::PromptContainsNul);
    }
    Ok(())
}

fn apply_prompt_delivery(
    capabilities: &AgentCapabilities,
    launch_mode: LaunchMode,
    delivery: &PromptDelivery,
    prompt: Option<String>,
    args: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> Result<Option<String>, AdapterError> {
    let Some(prompt) = prompt else {
        return Ok(None);
    };

    match delivery {
        PromptDelivery::Disabled => Ok(None),
        PromptDelivery::PtyStdin => Ok(Some(prompt)),
        PromptDelivery::CliArg { flag } => {
            if let Some(flag_name) = flag {
                if flag_name.contains('\0') {
                    return Err(AdapterError::ArgumentContainsNul);
                }
            }
            let normalized_flag = flag
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty());
            if let Some(flag_name) = normalized_flag {
                args.push(flag_name.to_string());
            }
            push_cli_prompt(args, &prompt, normalized_flag.is_none());
            Ok(None)
        }
        PromptDelivery::ProviderCli => {
            let mode = match launch_mode {
                LaunchMode::InteractivePty => capabilities.interactive_prompt_mode,
                LaunchMode::NonInteractivePipe => capabilities
                    .non_interactive_prompt_mode
                    .unwrap_or(capabilities.interactive_prompt_mode),
            };
            match mode {
                PromptDeliveryMode::PtyStdin => {
                    warnings.push(format!(
                        "{} has no built-in CLI prompt flag; delivering prompt via stdin.",
                        capabilities.display_name
                    ));
                    Ok(Some(prompt))
                }
                PromptDeliveryMode::PositionalArg => {
                    push_cli_prompt(args, &prompt, true);
                    Ok(None)
                }
                PromptDeliveryMode::FlagArg(flag) => {
                    args.push(flag.to_string());
                    push_cli_prompt(args, &prompt, false);
                    Ok(None)
                }
            }
        }
    }
}

fn push_cli_prompt(args: &mut Vec<String>, prompt: &str, positional: bool) {
    let cli_prompt = prompt.trim_end_matches('\n');
    if positional && cli_prompt.starts_with('-') && !args.iter().any(|arg| arg == "--") {
        args.push("--".to_string());
    }
    args.push(cli_prompt.to_string());
}

fn validate_launch_options(options: &AgentLaunchOptions) -> Result<(), AdapterError> {
    if let Some(model) = options.model.as_deref() {
        validate_model(model)?;
    }
    for server in &options.mcp_servers {
        server.validate()?;
    }
    Ok(())
}

fn validate_profile_launch_options(
    profile: &AgentLaunchProfile,
    request: &AgentLaunchRequest,
    options: &AgentLaunchOptions,
) -> Result<(), AdapterError> {
    validate_args_and_prompts(request)?;
    let prompt_present = compose_prompt(
        request.system_prompt.as_deref(),
        request.task_prompt.as_deref(),
    )
    .is_some();
    validate_profile_options(profile, options, prompt_present)
}

fn validate_profile_options(
    profile: &AgentLaunchProfile,
    options: &AgentLaunchOptions,
    prompt_present: bool,
) -> Result<(), AdapterError> {
    validate_launch_options(options)?;

    if matches!(
        (&options.launch_mode, &options.prompt_delivery),
        (LaunchMode::NonInteractivePipe, PromptDelivery::PtyStdin)
    ) {
        return Err(AdapterError::InvalidLaunchCombination {
            reason: "PTY stdin prompt delivery requires an interactive PTY",
        });
    }

    if matches!(
        profile.model_injection_mode(),
        ModelInjectionMode::Unsupported
    ) && options.model.is_some()
    {
        return Err(AdapterError::InvalidLaunchCombination {
            reason: "the selected profile does not support model selection",
        });
    }

    if matches!(options.launch_mode, LaunchMode::InteractivePty) && !profile.pty.supports_pty {
        return Err(AdapterError::InvalidLaunchCombination {
            reason: "the selected profile does not support PTY launches",
        });
    }

    if matches!(options.prompt_delivery, PromptDelivery::ProviderCli)
        && matches!(
            profile.prompt_mode(options.launch_mode.is_interactive()),
            PromptDeliveryMode::PtyStdin
        )
        && matches!(options.launch_mode, LaunchMode::NonInteractivePipe)
    {
        return Err(AdapterError::InvalidLaunchCombination {
            reason: "provider prompt fallback requires an interactive PTY",
        });
    }

    let uses_pty_stdin = match &options.prompt_delivery {
        PromptDelivery::PtyStdin => prompt_present,
        PromptDelivery::ProviderCli => {
            prompt_present
                && matches!(
                    profile.prompt_mode(options.launch_mode.is_interactive()),
                    PromptDeliveryMode::PtyStdin
                )
        }
        PromptDelivery::CliArg { flag } => {
            if let Some(flag) = flag {
                if flag.contains('\0') {
                    return Err(AdapterError::ArgumentContainsNul);
                }
            }
            false
        }
        PromptDelivery::Disabled => {
            if prompt_present {
                return Err(AdapterError::InvalidLaunchCombination {
                    reason: "prompt delivery is disabled while a prompt is present",
                });
            }
            false
        }
    };

    if uses_pty_stdin {
        if !profile.prompt.requires_stdin
            && matches!(options.prompt_delivery, PromptDelivery::PtyStdin)
        {
            return Err(AdapterError::InvalidLaunchCombination {
                reason: "the selected profile has a native prompt mode",
            });
        }
        if !profile.prompt.supports_stdin {
            return Err(AdapterError::InvalidLaunchCombination {
                reason: "the selected profile does not support stdin prompt delivery",
            });
        }
        if matches!(options.launch_mode, LaunchMode::NonInteractivePipe) {
            return Err(AdapterError::InvalidLaunchCombination {
                reason: "PTY stdin prompt delivery requires an interactive PTY",
            });
        }
        if profile.pty.requires_ready_timeout_for_stdin {
            match options.ready_timeout_ms {
                None => {
                    return Err(AdapterError::InvalidLaunchCombination {
                        reason: "PTY stdin prompt delivery requires a ready timeout",
                    });
                }
                Some(timeout_ms) if timeout_ms < profile.pty.min_ready_timeout_ms => {
                    return Err(AdapterError::InvalidLaunchCombination {
                        reason: "ready timeout is below the profile minimum",
                    });
                }
                Some(_) => {}
            }
        }
    }

    if matches!(
        options.prompt_delivery,
        PromptDelivery::CliArg { flag: None }
    ) && !profile.prompt.supports_cli
        && prompt_present
    {
        return Err(AdapterError::InvalidLaunchCombination {
            reason: "the selected profile has no native CLI prompt mode",
        });
    }

    Ok(())
}

fn validate_model(model: &str) -> Result<(), AdapterError> {
    if model.is_empty() || model.trim().is_empty() {
        return Err(AdapterError::EmptyModel);
    }
    if model.contains('\0') {
        return Err(AdapterError::ModelContainsNul);
    }
    if model.chars().any(char::is_control) {
        return Err(AdapterError::InvalidModel);
    }
    Ok(())
}

fn validate_mcp_server_config(server: &McpStdioServerConfig) -> Result<(), AdapterError> {
    if server.name.is_empty() {
        return Err(AdapterError::EmptyMcpServerName);
    }
    if server.name.len() > 64 {
        return Err(AdapterError::McpServerNameTooLong);
    }
    if !server
        .name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err(AdapterError::InvalidMcpServerName);
    }

    if server.command.is_empty() || server.command.trim().is_empty() {
        return Err(AdapterError::EmptyMcpServerCommand);
    }
    if server.command.contains('\0') {
        return Err(AdapterError::McpServerCommandContainsNul);
    }
    if server.command.chars().any(char::is_control) {
        return Err(AdapterError::InvalidMcpServerCommand);
    }
    if server.args.iter().any(|argument| argument.contains('\0')) {
        return Err(AdapterError::McpServerArgumentContainsNul);
    }
    Ok(())
}

fn validate_mcp_descriptor(descriptor: &McpMountDescriptor) -> Result<(), AdapterError> {
    validate_mcp_name(&descriptor.name)?;
    validate_mcp_identifier(&descriptor.project_id, AdapterError::EmptyMcpProjectId)?;
    validate_mcp_identifier(&descriptor.run_id, AdapterError::EmptyMcpRunId)?;
    validate_mcp_identifier(&descriptor.bot_id, AdapterError::EmptyMcpBotId)?;
    if descriptor.scopes.is_empty() {
        return Err(AdapterError::EmptyMcpScopes);
    }
    for scope in &descriptor.scopes {
        if scope.is_empty()
            || scope.len() > 128
            || !scope.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'_' | b'-' | b'.')
            })
        {
            return Err(AdapterError::InvalidMcpScope);
        }
    }
    Ok(())
}

fn validate_mcp_name(name: &str) -> Result<(), AdapterError> {
    if name.is_empty() {
        return Err(AdapterError::EmptyMcpServerName);
    }
    if name.len() > 64 {
        return Err(AdapterError::McpServerNameTooLong);
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err(AdapterError::InvalidMcpServerName);
    }
    Ok(())
}

fn validate_mcp_identifier(value: &str, empty: AdapterError) -> Result<(), AdapterError> {
    if value.is_empty() {
        return Err(empty);
    }
    if value.len() > 128
        || value.chars().any(char::is_control)
        || value.contains('/')
        || value.contains('\\')
        || value.chars().any(char::is_whitespace)
    {
        return Err(AdapterError::InvalidMcpDescriptorIdentifier);
    }
    Ok(())
}

fn apply_model_option(
    capabilities: &AgentCapabilities,
    options: &AgentLaunchOptions,
    args: &mut Vec<String>,
    generated_env: &mut Vec<(String, String)>,
    warnings: &mut Vec<String>,
) {
    let Some(model) = options.model.as_deref() else {
        return;
    };

    match capabilities.model_injection_mode() {
        ModelInjectionMode::CliFlag(flag) => {
            args.insert(0, model.to_string());
            args.insert(0, flag.to_string());
        }
        ModelInjectionMode::Environment(key) => {
            generated_env.push((key.to_string(), model.to_string()));
            warnings.push(format!(
                "{} has no native model flag; passing the selected model through {key}.",
                capabilities.display_name
            ));
        }
        ModelInjectionMode::Unsupported => {
            warnings.push(format!(
                "{} does not declare model selection support; ignoring the selected model.",
                capabilities.display_name
            ));
        }
    }
}

fn apply_mcp_options(
    capabilities: &AgentCapabilities,
    servers: &[McpStdioServerConfig],
    args: &mut Vec<String>,
    generated_env: &mut Vec<(String, String)>,
    warnings: &mut Vec<String>,
) {
    if servers.is_empty() {
        return;
    }

    match capabilities.mcp_injection_mode {
        crate::capabilities::McpInjectionMode::CodexConfigFlag => {
            for server in servers {
                args.push("-c".to_string());
                args.push(format!(
                    "mcp_servers.{}.command=\"{}\"",
                    server.name,
                    escape_toml_basic(&server.command)
                ));
                args.push("-c".to_string());
                let encoded_args = server
                    .args
                    .iter()
                    .map(|argument| format!("\"{}\"", escape_toml_basic(argument)))
                    .collect::<Vec<_>>()
                    .join(",");
                args.push(format!(
                    "mcp_servers.{}.args=[{}]",
                    server.name, encoded_args
                ));
            }
        }
        crate::capabilities::McpInjectionMode::ClaudeMcpConfigJson => {
            args.push("--mcp-config".to_string());
            args.push(build_mcp_json(servers));
        }
        crate::capabilities::McpInjectionMode::EnvJsonFallback => {
            generated_env.push((
                "AGENTD_MCP_SERVERS_JSON".to_string(),
                build_mcp_json(servers),
            ));
            warnings.push(format!(
                "{} has no native MCP CLI flag; passing stdio MCP servers through AGENTD_MCP_SERVERS_JSON.",
                capabilities.display_name
            ));
        }
    }
}

fn build_mcp_json(servers: &[McpStdioServerConfig]) -> String {
    let mut output = String::from("{\"mcpServers\":{");
    for (index, server) in servers.iter().enumerate() {
        if index > 0 {
            output.push(',');
        }
        output.push('"');
        output.push_str(&escape_json_string(&server.name));
        output.push_str("\":{\"command\":\"");
        output.push_str(&escape_json_string(&server.command));
        output.push_str("\",\"args\":[");
        for (argument_index, argument) in server.args.iter().enumerate() {
            if argument_index > 0 {
                output.push(',');
            }
            output.push('"');
            output.push_str(&escape_json_string(argument));
            output.push('"');
        }
        output.push_str("]}");
    }
    output.push_str("}}");
    output
}

fn escape_json_string(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\u{08}' => escaped.push_str("\\b"),
            '\u{0c}' => escaped.push_str("\\f"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            character if character.is_control() => push_unicode_escape(&mut escaped, character),
            character => escaped.push(character),
        }
    }
    escaped
}

fn adapter_kind_as_str(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Codex => "codex",
        AgentKind::Claude => "claude",
        AgentKind::OpenCode => "open_code",
        AgentKind::Agy => "agy",
        AgentKind::Custom => "custom",
    }
}

fn escape_json(value: &str) -> String {
    escape_json_string(value)
}

fn stable_text_digest(value: &str) -> String {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in value.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("fnv1a:{hash:016x}")
}

fn escape_toml_basic(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\u{08}' => escaped.push_str("\\b"),
            '\u{0c}' => escaped.push_str("\\f"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            character if character.is_control() => push_unicode_escape(&mut escaped, character),
            character => escaped.push(character),
        }
    }
    escaped
}

fn push_unicode_escape(output: &mut String, character: char) {
    let code = character as u32;
    if code <= 0xffff {
        output.push_str(&format!("\\u{code:04x}"));
    } else {
        output.push_str(&format!("\\U{code:08x}"));
    }
}

fn build_launch_env(
    capabilities: &AgentCapabilities,
    requires_pty: bool,
    extra_env: &[(String, String)],
) -> Result<Vec<(String, String)>, AdapterError> {
    let mut env = Vec::new();
    if requires_pty {
        for (key, value) in capabilities.recommended_env {
            env.push(((*key).to_string(), (*value).to_string()));
        }
    }

    for (key, value) in extra_env {
        let trimmed_key = key.trim();
        if trimmed_key.is_empty()
            || trimmed_key.contains('=')
            || trimmed_key.contains('\0')
            || trimmed_key.chars().any(char::is_control)
        {
            return Err(AdapterError::InvalidEnvironmentKey);
        }
        if value.contains('\0') {
            return Err(AdapterError::EnvironmentValueContainsNul(
                trimmed_key.to_string(),
            ));
        }
        if let Some((_, existing_value)) = env.iter_mut().find(|(k, _)| k == trimmed_key) {
            *existing_value = value.clone();
        } else {
            env.push((trimmed_key.to_string(), value.clone()));
        }
    }

    Ok(env)
}

fn compose_prompt(system_prompt: Option<&str>, task_prompt: Option<&str>) -> Option<String> {
    let mut sections = Vec::new();
    if let Some(prompt) = system_prompt
        .map(normalize_prompt)
        .filter(|p| !p.is_empty())
    {
        sections.push(format!("System instructions:\n{prompt}"));
    }
    if let Some(prompt) = task_prompt.map(normalize_prompt).filter(|p| !p.is_empty()) {
        sections.push(format!("Task:\n{prompt}"));
    }
    (!sections.is_empty()).then(|| format!("{}\n", sections.join("\n\n")))
}

fn normalize_prompt(raw: &str) -> String {
    raw.replace("\r\n", "\n").trim().to_string()
}
