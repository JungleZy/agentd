use crate::{host_config::HostStore, paths, secrets::SecretStore};
use agentd_adapters::{AgentProbeReport, ProbeStatus};
use agentd_storage::Database;
use serde::Serialize;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const GIT_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const GIT_PROBE_POLL_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DoctorCheck {
    pub(crate) name: String,
    pub(crate) status: CheckStatus,
    pub(crate) message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) suggestion: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DoctorAgent {
    pub(crate) name: String,
    pub(crate) status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) suggestion: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DoctorReport {
    pub(crate) status: CheckStatus,
    pub(crate) data_dir: String,
    pub(crate) config_dir: String,
    pub(crate) checks: Vec<DoctorCheck>,
    pub(crate) agents: Vec<DoctorAgent>,
}

impl DoctorReport {
    pub(crate) fn has_failures(&self) -> bool {
        self.status == CheckStatus::Fail
    }
}

pub(crate) fn build_report(
    data_dir: Option<PathBuf>,
    config_dir: Option<PathBuf>,
    skip_version: bool,
) -> DoctorReport {
    let data_dir = data_dir.unwrap_or_else(paths::default_data_dir);
    let config_dir = config_dir.unwrap_or_else(paths::default_config_dir);
    let mut checks = Vec::new();

    match ensure_directory_writable(&data_dir) {
        Ok(()) => checks.push(DoctorCheck {
            name: "data_dir".to_string(),
            status: CheckStatus::Ok,
            message: "data directory is writable".to_string(),
            suggestion: None,
        }),
        Err(()) => checks.push(DoctorCheck {
            name: "data_dir".to_string(),
            status: CheckStatus::Fail,
            message: "data directory is not writable or uses a symbolic link".to_string(),
            suggestion: Some(
                "choose an existing writable directory with --data-dir, or create it with the current user".to_string(),
            ),
        }),
    }

    let database_path = data_dir.join("agentd.sqlite3");
    match Database::open(&database_path).and_then(|database| database.host()) {
        Ok(_) => checks.push(DoctorCheck {
            name: "database".to_string(),
            status: CheckStatus::Ok,
            message: "SQLite database migrated and host metadata is readable".to_string(),
            suggestion: None,
        }),
        Err(_) => checks.push(DoctorCheck {
            name: "database".to_string(),
            status: CheckStatus::Fail,
            message: "SQLite database could not be opened, migrated, or read".to_string(),
            suggestion: Some(
                "verify the data directory and database permissions, then restore or move agentd.sqlite3 after making a backup".to_string(),
            ),
        }),
    }

    let config_store = HostStore::new(&config_dir);
    match config_store.list() {
        Ok(_) => checks.push(DoctorCheck {
            name: "config_hosts".to_string(),
            status: CheckStatus::Ok,
            message: "configuration directory and hosts.toml are valid".to_string(),
            suggestion: None,
        }),
        Err(_) => checks.push(DoctorCheck {
            name: "config_hosts".to_string(),
            status: CheckStatus::Fail,
            message: "configuration directory or hosts.toml is invalid".to_string(),
            suggestion: Some(
                "fix hosts.toml syntax and remove symbolic links, or choose a clean directory with --config-dir".to_string(),
            ),
        }),
    }

    let secret_store = SecretStore::new(&data_dir);
    match secret_store.list() {
        Ok(_) => checks.push(DoctorCheck {
            name: "secrets".to_string(),
            status: CheckStatus::Ok,
            message: "secrets directory is private and contains no unsafe links".to_string(),
            suggestion: None,
        }),
        Err(_) => checks.push(DoctorCheck {
            name: "secrets".to_string(),
            status: CheckStatus::Fail,
            message: "secrets directory or a secret file is unsafe".to_string(),
            suggestion: Some(
                "remove symbolic links and restrict the secrets directory and files to the current user (0700 directory on Unix)".to_string(),
            ),
        }),
    }

    match probe_git() {
        Ok(()) => checks.push(DoctorCheck {
            name: "git".to_string(),
            status: CheckStatus::Ok,
            message: "git --version completed successfully".to_string(),
            suggestion: None,
        }),
        Err(GitProbeFailure::Timeout) => checks.push(DoctorCheck {
            name: "git".to_string(),
            status: CheckStatus::Fail,
            message: "git --version exceeded the five second timeout".to_string(),
            suggestion: Some("ensure git is responsive and available on PATH".to_string()),
        }),
        Err(GitProbeFailure::Unavailable) => checks.push(DoctorCheck {
            name: "git".to_string(),
            status: CheckStatus::Fail,
            message: "git --version is unavailable or failed".to_string(),
            suggestion: Some("install Git and ensure the git executable is on PATH".to_string()),
        }),
    }

    let probe_reports = agentd_adapters::probe_all_agents_with_path(None, !skip_version);
    let agents = probe_reports.iter().map(agent_output).collect::<Vec<_>>();
    let unavailable = probe_reports
        .iter()
        .filter(|report| !report.is_ready())
        .count();
    if unavailable == 0 {
        checks.push(DoctorCheck {
            name: "agent_clis".to_string(),
            status: CheckStatus::Ok,
            message: "all five Agent CLI adapters are available".to_string(),
            suggestion: None,
        });
    } else {
        checks.push(DoctorCheck {
            name: "agent_clis".to_string(),
            status: CheckStatus::Warn,
            message: format!("{unavailable} of five Agent CLI adapters are unavailable"),
            suggestion: Some(
                "install the unavailable providers or configure their command paths; see the agents entries for installation hints".to_string(),
            ),
        });
    }

    let status = overall_status(&checks);
    DoctorReport {
        status,
        data_dir: data_dir.display().to_string(),
        config_dir: config_dir.display().to_string(),
        checks,
        agents,
    }
}

pub(crate) fn run(
    data_dir: Option<PathBuf>,
    config_dir: Option<PathBuf>,
    skip_version: bool,
    json: bool,
) -> anyhow::Result<()> {
    let report = build_report(data_dir, config_dir, skip_version);
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("doctor: {}", status_name(report.status));
        for check in &report.checks {
            println!(
                "[{}] {}: {}",
                status_name(check.status),
                check.name,
                check.message
            );
            if let Some(suggestion) = &check.suggestion {
                println!("  fix: {suggestion}");
            }
        }
        for agent in &report.agents {
            let version = agent.version.as_deref().unwrap_or("-");
            let path = agent.path.as_deref().unwrap_or("-");
            println!(
                "[{}] agent {}: path={path}, version={version}",
                agent.status, agent.name
            );
            if let Some(suggestion) = &agent.suggestion {
                println!("  fix: {suggestion}");
            }
        }
    }
    if report.has_failures() {
        return Err(anyhow::anyhow!("doctor found failing checks"));
    }
    Ok(())
}

fn agent_output(report: &AgentProbeReport) -> DoctorAgent {
    DoctorAgent {
        name: report.display_name.to_string(),
        status: probe_status_name(report.status).to_string(),
        path: report
            .resolved_path
            .as_ref()
            .map(|path| path.display().to_string()),
        version: report.version.clone(),
        suggestion: report
            .diagnostic
            .clone()
            .or_else(|| (!report.is_ready()).then(|| report.capabilities.install_hint.to_string())),
    }
}

fn probe_status_name(status: ProbeStatus) -> &'static str {
    match status {
        ProbeStatus::Available => "available",
        ProbeStatus::AvailableUnverified => "available_unverified",
        ProbeStatus::MissingCommandOverride => "missing_command_override",
        ProbeStatus::NotFound => "not_found",
        ProbeStatus::NotExecutable => "not_executable",
        ProbeStatus::InvalidCommand => "invalid_command",
    }
}

fn status_name(status: CheckStatus) -> &'static str {
    match status {
        CheckStatus::Ok => "ok",
        CheckStatus::Warn => "warn",
        CheckStatus::Fail => "fail",
    }
}

fn overall_status(checks: &[DoctorCheck]) -> CheckStatus {
    if checks.iter().any(|check| check.status == CheckStatus::Fail) {
        CheckStatus::Fail
    } else if checks.iter().any(|check| check.status == CheckStatus::Warn) {
        CheckStatus::Warn
    } else {
        CheckStatus::Ok
    }
}

fn ensure_directory_writable(path: &Path) -> Result<(), ()> {
    reject_symlink_components(path)?;
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => return Err(()),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(path).map_err(|_| ())?;
        }
        Err(_) => return Err(()),
    }
    let metadata = fs::symlink_metadata(path).map_err(|_| ())?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(());
    }
    let probe_path = path.join(format!(".agentd-doctor-{}", Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe_path)
        .map_err(|_| ())?;
    file.write_all(b"agentd doctor").map_err(|_| ())?;
    drop(file);
    fs::remove_file(probe_path).map_err(|_| ())
}

fn reject_symlink_components(path: &Path) -> Result<(), ()> {
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => return Err(()),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => return Err(()),
        }
    }
    Ok(())
}

enum GitProbeFailure {
    Timeout,
    Unavailable,
}

fn probe_git() -> Result<(), GitProbeFailure> {
    let mut child = Command::new("git")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| GitProbeFailure::Unavailable)?;
    wait_for_child(&mut child)
}

fn wait_for_child(child: &mut Child) -> Result<(), GitProbeFailure> {
    let deadline = Instant::now() + GIT_PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err(GitProbeFailure::Unavailable),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(GitProbeFailure::Timeout);
            }
            Ok(None) => thread::sleep(GIT_PROBE_POLL_INTERVAL),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(GitProbeFailure::Unavailable);
            }
        }
    }
}
