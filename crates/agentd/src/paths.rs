use std::path::PathBuf;

pub(crate) fn default_data_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("XDG_STATE_HOME") {
        return PathBuf::from(path).join("agentd");
    }
    dirs_fallback().join(".local").join("state").join("agentd")
}

/// Return the per-user configuration directory used by AgentD.
///
/// The environment variable is deliberately read at call time rather than at
/// process startup so tests and embedded callers can select an isolated
/// configuration root.
pub(crate) fn default_config_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(path).join("agentd");
    }
    dirs_fallback().join(".config").join("agentd")
}

pub(crate) fn secrets_dir(data_dir: impl AsRef<std::path::Path>) -> PathBuf {
    data_dir.as_ref().join("secrets")
}

fn dirs_fallback() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}
