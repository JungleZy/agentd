use std::path::PathBuf;

#[cfg(unix)]
pub(crate) fn default_data_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("XDG_STATE_HOME") {
        return PathBuf::from(path).join("agentd");
    }
    dirs_fallback().join(".local").join("state").join("agentd")
}

#[cfg(windows)]
pub(crate) fn default_data_dir() -> PathBuf {
    windows_data_fallback()
}

/// Return the per-user configuration directory used by AgentD.
///
/// The environment variable is deliberately read at call time rather than at
/// process startup so tests and embedded callers can select an isolated
/// configuration root.
#[cfg(unix)]
pub(crate) fn default_config_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(path).join("agentd");
    }
    dirs_fallback().join(".config").join("agentd")
}

#[cfg(windows)]
pub(crate) fn default_config_dir() -> PathBuf {
    windows_config_fallback()
}

pub(crate) fn secrets_dir(data_dir: impl AsRef<std::path::Path>) -> PathBuf {
    data_dir.as_ref().join("secrets")
}

#[cfg(unix)]
fn dirs_fallback() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(windows)]
fn windows_data_fallback() -> PathBuf {
    if let Some(path) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(path).join("agentd");
    }
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .map(|path| path.join(".agentd"))
        .unwrap_or_else(|| PathBuf::from(".agentd"))
}

#[cfg(windows)]
fn windows_config_fallback() -> PathBuf {
    if let Some(path) = std::env::var_os("APPDATA") {
        return PathBuf::from(path).join("agentd");
    }
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .map(|path| path.join(".agentd"))
        .unwrap_or_else(|| PathBuf::from(".agentd"))
}
