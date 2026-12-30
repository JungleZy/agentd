use agentd_domain::AgentKind;
use thiserror::Error;

use crate::capabilities::{capabilities_for, AgentCapabilities, PromptDeliveryMode};
use crate::probe::{probe_agent_with_options, AgentProbeOptions, AgentProbeReport, ProbeStatus};

#[derive(Debug, Clone)]
pub struct AgentLaunchRequest {
    pub kind: AgentKind,
    pub command_override: Option<String>,
    pub args: Vec<String>,
    pub system_prompt: Option<String>,
    pub task_prompt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCommand {
    pub program: String,
    pub args: Vec<String>,
    pub initial_input: Option<String>,
    pub requires_pty: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LaunchMode {
    #[default]
    InteractivePty,
    NonInteractivePipe,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PromptDelivery {
    #[default]
    PtyStdin,
    ProviderCli,
    CliArg {
        flag: Option<String>,
    },
    Disabled,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentLaunchOptions {
    pub launch_mode: LaunchMode,
    pub prompt_delivery: PromptDelivery,
    pub extra_env: Vec<(String, String)>,
    pub preflight_probe: bool,
    pub resolve_program_path: bool,
    pub probe_options: Option<AgentProbeOptions>,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentLaunchPlan {
    pub kind: AgentKind,
    pub command: AgentCommand,
    pub capabilities: AgentCapabilities,
    pub env: Vec<(String, String)>,
    pub probe: Option<AgentProbeReport>,
    pub warnings: Vec<String>,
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
    #[error("environment variable key is invalid")]
    InvalidEnvironmentKey,
    #[error("environment variable {0} contains a NUL byte")]
    EnvironmentValueContainsNul(String),
    #[error("agent command '{program}' is not available: {detail}")]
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

    fn probe(&self, kind: AgentKind, options: &AgentProbeOptions) -> AgentProbeReport {
        probe_agent_with_options(kind, options)
    }

    fn build_launch_plan(
        &self,
        request: &AgentLaunchRequest,
        options: &AgentLaunchOptions,
    ) -> Result<AgentLaunchPlan, AdapterError> {
        DefaultAgentAdapter.build_launch_plan(request, options)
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
        let prompt = compose_prompt(
            request.system_prompt.as_deref(),
            request.task_prompt.as_deref(),
        );
        let initial_input = apply_prompt_delivery(
            &capabilities,
            options.launch_mode,
            &options.prompt_delivery,
            prompt,
            &mut args,
            &mut warnings,
        )?;

        let env = build_launch_env(&capabilities, requires_pty, &options.extra_env)?;

        Ok(AgentLaunchPlan {
            kind: request.kind,
            command: AgentCommand {
                program,
                args,
                initial_input,
                requires_pty,
            },
            capabilities,
            env,
            probe,
            warnings,
        })
    }
}

pub fn build_command(request: &AgentLaunchRequest) -> Result<AgentCommand, AdapterError> {
    DefaultAgentAdapter.build_command(request)
}

pub fn build_launch_plan(
    request: &AgentLaunchRequest,
    options: &AgentLaunchOptions,
) -> Result<AgentLaunchPlan, AdapterError> {
    DefaultAgentAdapter.build_launch_plan(request, options)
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
