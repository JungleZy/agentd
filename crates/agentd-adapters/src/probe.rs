use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use agentd_domain::AgentKind;

use crate::capabilities::{
    capabilities_for, launch_profile_for, supported_agent_kinds, AgentCapabilities,
    AgentLaunchProfile,
};

const DEFAULT_VERSION_TIMEOUT: Duration = Duration::from_secs(3);
const VERSION_POLL_INTERVAL: Duration = Duration::from_millis(10);
const MAX_PROBE_OUTPUT_BYTES: u64 = 4096;
const MAX_VERSION_LINE_CHARS: usize = 160;
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeStatus {
    Available,
    AvailableUnverified,
    MissingCommandOverride,
    NotFound,
    NotExecutable,
    InvalidCommand,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProbeOptions {
    pub command_override: Option<String>,
    pub path_env: Option<OsString>,
    /// Optional Windows executable suffix list. A supplied value enables
    /// PATHEXT expansion even when probing on a non-Windows host, which keeps
    /// cross-platform tests deterministic.
    pub pathext: Option<OsString>,
    /// Select the target executable naming rules independently of the host.
    /// The default follows the platform running the probe.
    pub target_windows: bool,
    pub working_dir: Option<PathBuf>,
    pub run_version_check: bool,
    pub version_timeout: Duration,
    pub version_args_override: Option<Vec<String>>,
}

impl Default for AgentProbeOptions {
    fn default() -> Self {
        Self {
            command_override: None,
            path_env: None,
            pathext: None,
            target_windows: cfg!(windows),
            working_dir: None,
            run_version_check: true,
            version_timeout: DEFAULT_VERSION_TIMEOUT,
            version_args_override: None,
        }
    }
}

impl AgentProbeOptions {
    pub fn with_command_override(mut self, command: impl Into<String>) -> Self {
        self.command_override = Some(command.into());
        self
    }

    pub fn with_path_env(mut self, path_env: impl Into<OsString>) -> Self {
        self.path_env = Some(path_env.into());
        self
    }

    pub fn with_pathext(mut self, pathext: impl Into<OsString>) -> Self {
        self.pathext = Some(pathext.into());
        self
    }

    pub fn with_target_windows(mut self, target_windows: bool) -> Self {
        self.target_windows = target_windows;
        self
    }

    pub fn with_windows_target(self, target_windows: bool) -> Self {
        self.with_target_windows(target_windows)
    }

    pub fn with_working_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.working_dir = Some(dir.into());
        self
    }

    pub fn with_version_check(mut self, enabled: bool) -> Self {
        self.run_version_check = enabled;
        self
    }

    pub fn with_version_timeout(mut self, timeout: Duration) -> Self {
        self.version_timeout = timeout;
        self
    }

    pub fn with_version_args(mut self, args: Vec<String>) -> Self {
        self.version_args_override = Some(args);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProbeReport {
    pub kind: AgentKind,
    pub display_name: &'static str,
    pub status: ProbeStatus,
    pub requested_program: Option<String>,
    pub resolved_path: Option<PathBuf>,
    pub version: Option<String>,
    pub capabilities: AgentCapabilities,
    pub diagnostic: Option<String>,
}

impl AgentProbeReport {
    pub fn is_ready(&self) -> bool {
        matches!(
            self.status,
            ProbeStatus::Available | ProbeStatus::AvailableUnverified
        )
    }

    pub fn is_available(&self) -> bool {
        self.status == ProbeStatus::Available
    }

    pub fn profile(&self) -> AgentLaunchProfile {
        launch_profile_for(self.kind)
    }
}

pub fn probe_agent(kind: AgentKind) -> AgentProbeReport {
    probe_agent_with_options(kind, &AgentProbeOptions::default())
}

/// Probe the executable selected by a declarative provider profile.
pub fn probe_profile(profile: AgentLaunchProfile, options: &AgentProbeOptions) -> AgentProbeReport {
    probe_agent_with_options(profile.kind, options)
}

pub fn probe_agent_with_options(kind: AgentKind, options: &AgentProbeOptions) -> AgentProbeReport {
    let capabilities = capabilities_for(kind);
    let display_name = capabilities.display_name;

    let requested_program = match resolve_requested_program(
        kind,
        options.command_override.as_deref(),
        capabilities.default_program,
    ) {
        RequestedProgram::Selected(program) => program,
        RequestedProgram::MissingCustom => {
            return AgentProbeReport {
                kind,
                display_name,
                status: ProbeStatus::MissingCommandOverride,
                requested_program: None,
                resolved_path: None,
                version: None,
                diagnostic: Some(capabilities.install_hint.to_string()),
                capabilities,
            };
        }
        RequestedProgram::Invalid(reason) => {
            return AgentProbeReport {
                kind,
                display_name,
                status: ProbeStatus::InvalidCommand,
                requested_program: None,
                resolved_path: None,
                version: None,
                diagnostic: Some(reason.to_string()),
                capabilities,
            };
        }
    };

    let inherited_path;
    let effective_path: Option<&OsStr> = match options.path_env.as_deref() {
        Some(path) => Some(path),
        None => {
            inherited_path = std::env::var_os("PATH");
            inherited_path.as_deref()
        }
    };

    let resolved_path = match resolve_program(
        &requested_program,
        effective_path,
        options.working_dir.as_deref(),
        options.target_windows,
        options.pathext.as_deref(),
    ) {
        ProgramResolution::Found(path) => path,
        ProgramResolution::NotExecutable { path, reason } => {
            return AgentProbeReport {
                kind,
                display_name,
                status: ProbeStatus::NotExecutable,
                requested_program: Some(requested_program),
                resolved_path: Some(path),
                version: None,
                diagnostic: Some(format!(
                    "{display_name} command is not executable ({reason})."
                )),
                capabilities,
            };
        }
        ProgramResolution::NotFound => {
            return AgentProbeReport {
                kind,
                display_name,
                status: ProbeStatus::NotFound,
                requested_program: Some(requested_program.clone()),
                resolved_path: None,
                version: None,
                diagnostic: Some(format!(
                    "{display_name} command '{requested_program}' was not found. {}",
                    capabilities.install_hint
                )),
                capabilities,
            };
        }
    };

    if !options.run_version_check {
        return AgentProbeReport {
            kind,
            display_name,
            status: ProbeStatus::Available,
            requested_program: Some(requested_program),
            resolved_path: Some(resolved_path),
            version: None,
            diagnostic: None,
            capabilities,
        };
    }

    let version_args: Vec<String> = match &options.version_args_override {
        Some(args) => args.clone(),
        None => capabilities
            .version_args
            .iter()
            .map(|arg| (*arg).to_string())
            .collect(),
    };

    if version_args.is_empty() {
        return AgentProbeReport {
            kind,
            display_name,
            status: ProbeStatus::Available,
            requested_program: Some(requested_program),
            resolved_path: Some(resolved_path),
            version: None,
            diagnostic: None,
            capabilities,
        };
    }

    if version_args.iter().any(|arg| arg.contains('\0')) {
        return AgentProbeReport {
            kind,
            display_name,
            status: ProbeStatus::AvailableUnverified,
            requested_program: Some(requested_program),
            resolved_path: Some(resolved_path),
            version: None,
            diagnostic: Some("version probe skipped: version argument contains a NUL byte".into()),
            capabilities,
        };
    }

    match run_version_probe(&resolved_path, &version_args, options.version_timeout) {
        Ok(version) => AgentProbeReport {
            kind,
            display_name,
            status: ProbeStatus::Available,
            requested_program: Some(requested_program),
            resolved_path: Some(resolved_path),
            version,
            diagnostic: None,
            capabilities,
        },
        Err(reason) => AgentProbeReport {
            kind,
            display_name,
            status: ProbeStatus::AvailableUnverified,
            requested_program: Some(requested_program),
            resolved_path: Some(resolved_path),
            version: None,
            diagnostic: Some(format!(
                "{display_name} binary was found, but version probe failed ({reason})."
            )),
            capabilities,
        },
    }
}

pub fn probe_all_agents() -> Vec<AgentProbeReport> {
    probe_all_agents_with_path(None, true)
}

pub fn probe_all_agents_with_path(
    path_env: Option<&OsStr>,
    run_version_check: bool,
) -> Vec<AgentProbeReport> {
    let mut options = AgentProbeOptions::default().with_version_check(run_version_check);
    if let Some(path) = path_env {
        options.path_env = Some(path.to_os_string());
    }
    supported_agent_kinds()
        .into_iter()
        .map(|kind| probe_agent_with_options(kind, &options))
        .collect()
}

enum RequestedProgram {
    Selected(String),
    MissingCustom,
    Invalid(&'static str),
}

fn resolve_requested_program(
    kind: AgentKind,
    command_override: Option<&str>,
    default_program: Option<&'static str>,
) -> RequestedProgram {
    if let Some(raw) = command_override {
        if raw.contains('\0') {
            return RequestedProgram::Invalid("agent command contains a NUL byte");
        }
        let trimmed = raw.trim();
        if trimmed.chars().any(char::is_control) {
            return RequestedProgram::Invalid("agent command contains a control character");
        }
        if !trimmed.is_empty() {
            return RequestedProgram::Selected(trimmed.to_string());
        }
    }

    match (kind, default_program) {
        (_, Some(default_bin)) => RequestedProgram::Selected(default_bin.to_string()),
        (AgentKind::Custom, None) => RequestedProgram::MissingCustom,
        (_, None) => RequestedProgram::Invalid("agent command is empty"),
    }
}

enum ProgramResolution {
    Found(PathBuf),
    NotExecutable { path: PathBuf, reason: &'static str },
    NotFound,
}

fn resolve_program(
    program: &str,
    path_env: Option<&OsStr>,
    working_dir: Option<&Path>,
    target_windows: bool,
    pathext: Option<&OsStr>,
) -> ProgramResolution {
    if has_path_component(program) {
        let mut non_executable: Option<(PathBuf, &'static str)> = None;
        for candidate_name in expand_program_candidates(program, target_windows, pathext) {
            let candidate = PathBuf::from(candidate_name);
            let candidate = if candidate.is_absolute() {
                candidate
            } else if let Some(dir) = working_dir {
                dir.join(candidate)
            } else {
                candidate
            };
            match inspect_candidate(candidate) {
                ProgramResolution::Found(path) => return ProgramResolution::Found(path),
                ProgramResolution::NotExecutable { path, reason } => {
                    if non_executable.is_none() {
                        non_executable = Some((path, reason));
                    }
                }
                ProgramResolution::NotFound => {}
            }
        }
        return non_executable
            .map(|(path, reason)| ProgramResolution::NotExecutable { path, reason })
            .unwrap_or(ProgramResolution::NotFound);
    }

    let Some(path_env) = path_env else {
        return ProgramResolution::NotFound;
    };

    let mut non_executable: Option<(PathBuf, &'static str)> = None;
    let candidates = expand_program_candidates(program, target_windows, pathext);
    for dir in std::env::split_paths(path_env) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for candidate_name in &candidates {
            let candidate = dir.join(candidate_name);
            match inspect_candidate(candidate) {
                ProgramResolution::Found(path) => return ProgramResolution::Found(path),
                ProgramResolution::NotExecutable { path, reason } => {
                    if non_executable.is_none() {
                        non_executable = Some((path, reason));
                    }
                }
                ProgramResolution::NotFound => {}
            }
        }
    }

    if let Some((path, reason)) = non_executable {
        ProgramResolution::NotExecutable { path, reason }
    } else {
        ProgramResolution::NotFound
    }
}

/// Expand a command name using Windows' executable suffix conventions.
///
/// The unsuffixed name is always retained first so extensionless executables
/// continue to work. When the target is Windows, or when `pathext` is supplied
/// explicitly, suffixes are then tried in the listed order. An explicit list
/// is useful for Linux tests that need to exercise Windows resolution without
/// changing the host environment.
pub fn expand_program_candidates(
    program: &str,
    target_windows: bool,
    pathext: Option<&OsStr>,
) -> Vec<String> {
    let mut candidates = vec![program.to_string()];
    if command_has_suffix(program) {
        return candidates;
    }

    let suffixes = pathext
        .map(|value| value.to_string_lossy().into_owned())
        .or_else(|| {
            target_windows.then(|| {
                std::env::var_os("PATHEXT")
                    .map(|value| value.to_string_lossy().into_owned())
                    .unwrap_or_else(|| DEFAULT_PATHEXT.to_string())
            })
        });
    let Some(suffixes) = suffixes else {
        return candidates;
    };

    let mut seen = std::collections::HashSet::new();
    for suffix in suffixes.split(';') {
        let suffix = suffix.trim();
        if suffix.is_empty() || suffix.chars().any(char::is_control) {
            continue;
        }
        let suffix = if suffix.starts_with('.') {
            suffix.to_string()
        } else {
            format!(".{suffix}")
        };
        if seen.insert(suffix.to_ascii_lowercase()) {
            candidates.push(format!("{program}{suffix}"));
        }
    }
    candidates
}

fn command_has_suffix(program: &str) -> bool {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    name.rsplit_once('.')
        .is_some_and(|(_, suffix)| !suffix.is_empty())
}

fn has_path_component(program: &str) -> bool {
    program.contains('/')
        || program.contains('\\')
        || program.contains(std::path::MAIN_SEPARATOR)
        || program == "."
        || program == ".."
}

fn inspect_candidate(path: PathBuf) -> ProgramResolution {
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(_) => return ProgramResolution::NotFound,
    };
    if metadata.is_dir() {
        return ProgramResolution::NotExecutable {
            path,
            reason: "target is a directory",
        };
    }
    if !is_executable_metadata(&metadata) {
        return ProgramResolution::NotExecutable {
            path,
            reason: "missing execute permission",
        };
    }
    ProgramResolution::Found(path)
}

#[cfg(unix)]
fn is_executable_metadata(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.is_file() && (metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable_metadata(metadata: &std::fs::Metadata) -> bool {
    metadata.is_file()
}

fn run_version_probe(
    program: &Path,
    args: &[String],
    timeout: Duration,
) -> Result<Option<String>, String> {
    let mut child = spawn_probe_command(program, args)?;

    let stdout_handle = child.stdout.take().map(spawn_bounded_reader);
    let stderr_handle = child.stderr.take().map(spawn_bounded_reader);

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("timed out after {} ms", timeout.as_millis()));
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                thread::sleep(VERSION_POLL_INTERVAL.min(remaining));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("failed while waiting: {error}"));
            }
        }
    };

    let stdout = join_reader(stdout_handle);
    let stderr = join_reader(stderr_handle);

    if !status.success() {
        return Err(match status.code() {
            Some(code) => format!("exited with status {code}"),
            None => "terminated by signal".to_string(),
        });
    }

    let version = extract_version_line(&stdout).or_else(|| extract_version_line(&stderr));
    Ok(version)
}

fn spawn_probe_command(program: &Path, args: &[String]) -> Result<std::process::Child, String> {
    const MAX_ATTEMPTS: usize = 4;
    for attempt in 0..MAX_ATTEMPTS {
        match Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => return Ok(child),
            Err(error) if is_text_file_busy(&error) && attempt + 1 < MAX_ATTEMPTS => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(format!("failed to spawn: {error}")),
        }
    }
    Err("failed to spawn: executable file busy".to_string())
}

#[cfg(unix)]
fn is_text_file_busy(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(26)
}

#[cfg(not(unix))]
fn is_text_file_busy(_error: &std::io::Error) -> bool {
    false
}

fn spawn_bounded_reader<R: Read + Send + 'static>(reader: R) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = reader.take(MAX_PROBE_OUTPUT_BYTES).read_to_end(&mut buffer);
        buffer
    })
}

fn join_reader(handle: Option<thread::JoinHandle<Vec<u8>>>) -> Vec<u8> {
    handle
        .and_then(|thread_handle| thread_handle.join().ok())
        .unwrap_or_default()
}

pub(crate) fn extract_version_line(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    for raw_line in text.lines() {
        let cleaned = strip_ansi_sequences(raw_line);
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            continue;
        }
        let bounded: String = trimmed
            .chars()
            .filter(|ch| !ch.is_control())
            .take(MAX_VERSION_LINE_CHARS)
            .collect();
        let bounded = bounded.trim();
        if !bounded.is_empty() {
            return Some(bounded.to_string());
        }
    }
    None
}

fn strip_ansi_sequences(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if matches!(chars.peek(), Some('[')) {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            continue;
        }
        output.push(ch);
    }
    output
}
