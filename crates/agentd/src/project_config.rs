use std::{
    fs,
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Clone)]
pub struct BotConfig {
    pub role: String,
    pub role_markdown: String,
    /// Contents of an Orca-style `SOUL.md`, when that file is present.
    ///
    /// `role_markdown` remains the compatibility field for the original
    /// `role.md` format.  A project that only has `SOUL.md` uses that content
    /// as `role_markdown`, while a project containing both files keeps both
    /// values here instead of silently discarding one of them.
    pub soul_markdown: Option<String>,
    pub memory_markdown: Option<String>,
}
#[derive(Debug, Clone)]
pub struct ProjectConfig {
    pub root: PathBuf,
    pub values: Vec<(String, String)>,
    pub bots: Vec<BotConfig>,
}
const SENSITIVE: &[&str] = &[
    "token",
    "secret",
    "password",
    "api_key",
    "private_key",
    "credential",
    "pairing_token",
];

fn reject_symlink(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(format!(
            "symbolic links are not allowed: {}",
            path.display()
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(format!("missing path: {}", path.display()))
        }
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn reject_symlink_components(path: &Path) -> Result<(), String> {
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        // Windows verbatim paths expose the drive prefix as a standalone
        // component such as `\\?\C:`. Querying that prefix fails with
        // ERROR_INVALID_FUNCTION. The prefix becomes valid once the root
        // separator is appended, so start metadata checks there.
        if matches!(component, Component::Prefix(_)) {
            continue;
        }
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(format!(
                    "symbolic links are not allowed: {}",
                    current.display()
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", current.display())),
        }
    }
    Ok(())
}

/// Validate and canonicalize a project root without following a symbolic link.
///
/// Import and export both use this helper so a path that happens to resolve to a
/// project through a symlink cannot accidentally move configuration across the
/// selected project boundary.
pub(crate) fn validate_project_root(root: &Path) -> Result<PathBuf, String> {
    reject_symlink_components(root)?;
    let metadata = fs::symlink_metadata(root)
        .map_err(|error| format!("invalid project root {}: {error}", root.display()))?;
    if metadata.file_type().is_symlink() {
        return Err(format!(
            "symbolic links are not allowed: {}",
            root.display()
        ));
    }
    if !metadata.is_dir() {
        return Err(format!(
            "project root is not a directory: {}",
            root.display()
        ));
    }
    fs::canonicalize(root).map_err(|error| format!("invalid project root: {error}"))
}

pub(crate) fn validate_role_name(role: &str) -> Result<(), String> {
    if role.is_empty()
        || role == "."
        || role == ".."
        || role.contains("..")
        || role.contains('/')
        || role.contains('\\')
        || role.chars().any(char::is_control)
        // Keep role directory names portable to Windows as well as Unix.
        || role
            .chars()
            .any(|character| matches!(character, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        || role
            .chars()
            .last()
            .is_some_and(|character| character == '.' || character == ' ')
    {
        return Err("invalid bot role directory".into());
    }
    #[cfg(windows)]
    {
        let stem = role
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.as_bytes()[3].is_ascii_digit()
                && stem.as_bytes()[3] != b'0')
        {
            return Err("invalid bot role directory".into());
        }
    }
    Ok(())
}
fn inside(root: &Path, path: &Path) -> Result<PathBuf, String> {
    reject_symlink(path)?;
    let c = fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !c.starts_with(root) {
        return Err("path outside project root".into());
    }
    Ok(c)
}

fn read_optional_markdown(
    root: &Path,
    path: &Path,
    role: &str,
    name: &str,
) -> Result<Option<String>, String> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    if metadata.file_type().is_symlink() {
        return Err(format!(
            "symbolic links are not allowed: {}",
            path.display()
        ));
    }
    if !metadata.is_file() {
        return Err(format!("bot {role} {name} is not a regular file"));
    }
    let path = inside(root, path)?;
    let markdown =
        fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    if markdown.trim().is_empty() {
        return Err(format!("bot {role} {name} is empty"));
    }
    Ok(Some(markdown))
}

fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    let mut escaped = false;
    for (i, ch) in line.char_indices() {
        if ch == '"' && !escaped {
            quoted = !quoted;
        }
        if ch == '#' && !quoted {
            return &line[..i];
        }
        escaped = ch == '\\' && !escaped;
        if ch != '\\' {
            escaped = false;
        }
    }
    line
}
fn parse(path: &Path) -> Result<Vec<(String, String)>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut section = String::new();
    let mut out = Vec::new();
    for (n, raw) in text.lines().enumerate() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            if !line.ends_with(']') || line.len() <= 2 {
                return Err(format!("{}:{}: invalid section", path.display(), n + 1));
            }
            section = line[1..line.len() - 1].trim().to_string();
            if section.is_empty()
                || !section
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
            {
                return Err(format!("{}:{}: invalid section", path.display(), n + 1));
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!(
                "{}:{}: expected key = value",
                path.display(),
                n + 1
            ));
        };
        let key = key.trim();
        let value = value.trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(format!("{}:{}: invalid key", path.display(), n + 1));
        }
        if SENSITIVE
            .iter()
            .any(|s| key.eq_ignore_ascii_case(s) || key.to_ascii_lowercase().contains(s))
        {
            return Err(format!(
                "{}:{}: sensitive key is not allowed",
                path.display(),
                n + 1
            ));
        }
        let valid = if value.starts_with('"') {
            value.len() >= 2 && value.ends_with('"')
        } else {
            value == "true" || value == "false" || (value.starts_with('[') && value.ends_with(']'))
        };
        if !valid {
            return Err(format!("{}:{}: unsupported value", path.display(), n + 1));
        }
        out.push((
            if section.is_empty() {
                key.to_string()
            } else {
                format!("{section}.{key}")
            },
            value.to_string(),
        ));
    }
    Ok(out)
}
pub fn load_project(root: &Path) -> Result<ProjectConfig, String> {
    let root = validate_project_root(root)?;
    let ad_raw = root.join(".agentd");
    let ad = inside(&root, &ad_raw)?;
    if !ad.is_dir() {
        return Err(".agentd is not a directory".into());
    }
    let project = inside(&root, &ad.join("project.toml"))?;
    let values = parse(&project)?;
    let mut bots = Vec::new();
    let bots_raw = ad.join("bots");
    let bots_exists = match fs::symlink_metadata(&bots_raw) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(format!(
                    "symbolic links are not allowed: {}",
                    bots_raw.display()
                ));
            }
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(format!("{}: {error}", bots_raw.display())),
    };
    if bots_exists {
        let bots_dir = inside(&root, &bots_raw)?;
        if !bots_dir.is_dir() {
            return Err(".agentd/bots is not a directory".into());
        }
        for entry in fs::read_dir(bots_dir).map_err(|e| e.to_string())? {
            let path = entry.map_err(|e| e.to_string())?.path();
            reject_symlink(&path)?;
            if !path.is_dir() {
                return Err("bot entry is not a directory".into());
            }
            let role = path.file_name().unwrap().to_string_lossy().to_string();
            validate_role_name(&role)?;
            let dir = inside(&root, &path)?;
            let soul_markdown =
                read_optional_markdown(&root, &dir.join("SOUL.md"), &role, "SOUL.md")?;
            let role_markdown =
                read_optional_markdown(&root, &dir.join("role.md"), &role, "role.md")?;
            let role_markdown = role_markdown
                .or_else(|| soul_markdown.clone())
                .ok_or_else(|| format!("bot {role} requires role.md or SOUL.md"))?;

            let orca_memory =
                read_optional_markdown(&root, &dir.join("MEMORY.md"), &role, "MEMORY.md")?;
            let legacy_memory =
                read_optional_markdown(&root, &dir.join("memory.md"), &role, "memory.md")?;
            // Prefer Orca's spelling when both files exist.  The legacy field
            // remains populated for projects that only use memory.md.
            let memory_markdown = orca_memory.or(legacy_memory);
            bots.push(BotConfig {
                role,
                role_markdown,
                soul_markdown,
                memory_markdown,
            });
        }
        bots.sort_by(|a, b| a.role.cmp(&b.role));
    }
    Ok(ProjectConfig { root, values, bots })
}
