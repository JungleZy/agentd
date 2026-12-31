//! Persistent, non-sensitive remote host configuration.

use crate::secrets::validate_secret_name;
use anyhow::{anyhow, Result};
use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(unix)]
use std::fs::File;

const HOSTS_FILE: &str = "hosts.toml";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HostEntry {
    pub(crate) name: String,
    pub(crate) url: String,
    pub(crate) host_id: Option<String>,
    pub(crate) client_id: Option<String>,
    pub(crate) default_labels: Vec<String>,
    pub(crate) credential_ref: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct HostStore {
    config_dir: PathBuf,
}

impl HostStore {
    pub(crate) fn new(config_dir: impl Into<PathBuf>) -> Self {
        Self {
            config_dir: config_dir.into(),
        }
    }

    pub(crate) fn list(&self) -> Result<Vec<HostEntry>> {
        self.load()
    }

    pub(crate) fn add(&self, entry: HostEntry) -> Result<()> {
        validate_entry(&entry)?;
        let mut entries = self.load()?;
        if entries.iter().any(|existing| existing.name == entry.name) {
            return Err(anyhow!("host alias already exists"));
        }
        entries.push(entry);
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        self.write(&entries)
    }

    pub(crate) fn remove(&self, name: &str) -> Result<()> {
        validate_alias(name)?;
        let mut entries = self.load()?;
        let original_len = entries.len();
        entries.retain(|entry| entry.name != name);
        if entries.len() == original_len {
            return Err(anyhow!("host alias not found"));
        }
        self.write(&entries)
    }

    fn load(&self) -> Result<Vec<HostEntry>> {
        let dir = self.ensure_config_dir()?;
        let path = dir.join(HOSTS_FILE);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Err(anyhow!("symbolic links are not allowed for hosts.toml"));
                }
                if !metadata.is_file() {
                    return Err(anyhow!("hosts.toml is not a regular file"));
                }
                metadata
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let _ = metadata;
        let text = fs::read_to_string(&path)?;
        parse_hosts(&text)
    }

    fn write(&self, entries: &[HostEntry]) -> Result<()> {
        let dir = self.ensure_config_dir()?;
        let text = serialize_hosts(entries)?;
        let temp_path = dir.join(format!(
            ".hosts.toml.tmp-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default()
        ));
        let destination = dir.join(HOSTS_FILE);
        if let Ok(metadata) = fs::symlink_metadata(&destination) {
            if metadata.file_type().is_symlink() {
                return Err(anyhow!("symbolic links are not allowed for hosts.toml"));
            }
            if !metadata.is_file() {
                return Err(anyhow!("hosts.toml is not a regular file"));
            }
        } else if let Err(error) = fs::symlink_metadata(&destination) {
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error.into());
            }
        }

        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp_path)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            drop(file);
            replace_file(&temp_path, &destination)?;
            sync_directory(&dir)?;
            Ok::<(), anyhow::Error>(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp_path);
        }
        result
    }

    fn ensure_config_dir(&self) -> Result<PathBuf> {
        reject_symlink_components(&self.config_dir)?;
        match fs::symlink_metadata(&self.config_dir) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Err(anyhow!(
                        "symbolic links are not allowed for config directory"
                    ));
                }
                if !metadata.is_dir() {
                    return Err(anyhow!("config path is not a directory"));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir_all(&self.config_dir)?;
            }
            Err(error) => return Err(error.into()),
        }
        let metadata = fs::symlink_metadata(&self.config_dir)?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(anyhow!("config path is not a directory"));
        }
        fs::canonicalize(&self.config_dir).map_err(Into::into)
    }
}

/// Replace a regular file with a fully written temporary file.
///
/// Unix `rename` replaces the destination atomically. Windows does not permit
/// that operation when the destination already exists, so remove the checked
/// regular file before renaming on that platform. Callers validate the
/// destination before reaching this helper and clean up the temporary file if
/// the operation fails.
fn replace_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        fs::rename(source, destination)
    }
    #[cfg(windows)]
    {
        match fs::remove_file(destination) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        fs::rename(source, destination)
    }
}

fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        File::open(path)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn reject_symlink_components(path: &Path) -> Result<()> {
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(anyhow!("symbolic links are not allowed in config path"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn validate_entry(entry: &HostEntry) -> Result<()> {
    validate_alias(&entry.name)?;
    validate_url(&entry.url)?;
    if let Some(host_id) = &entry.host_id {
        if host_id.is_empty()
            || host_id.len() > 256
            || host_id.chars().any(char::is_control)
            || host_id.chars().any(char::is_whitespace)
            || contains_sensitive_marker(host_id)
        {
            return Err(anyhow!("invalid host id"));
        }
    }
    if let Some(client_id) = &entry.client_id {
        if client_id.is_empty()
            || client_id.len() > 256
            || client_id.chars().any(char::is_control)
            || client_id.chars().any(char::is_whitespace)
        {
            return Err(anyhow!("invalid client id"));
        }
        if client_id.parse::<uuid::Uuid>().is_err() {
            return Err(anyhow!("invalid client id"));
        }
    }
    for label in &entry.default_labels {
        if label.is_empty() || label.len() > 128 || label.chars().any(char::is_control) {
            return Err(anyhow!("invalid default label"));
        }
        if contains_sensitive_marker(label) {
            return Err(anyhow!("sensitive value is not allowed in hosts.toml"));
        }
    }
    if let Some(credential_ref) = &entry.credential_ref {
        validate_secret_name(credential_ref)
            .map_err(|_| anyhow!("invalid credential reference"))?;
    }
    Ok(())
}

pub(crate) fn validate_alias(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 128 || name == "." || name == ".." || name.contains("..") {
        return Err(anyhow!("invalid host alias"));
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        || name.chars().any(char::is_control)
    {
        return Err(anyhow!("invalid host alias"));
    }
    Ok(())
}

pub(crate) fn validate_url(url: &str) -> Result<()> {
    if url.is_empty()
        || url.len() > 4096
        || url
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
        || contains_sensitive_marker(url)
    {
        return Err(anyhow!("invalid host URL"));
    }
    let rest = if let Some(rest) = url.strip_prefix("http://") {
        rest
    } else if let Some(rest) = url.strip_prefix("https://") {
        rest
    } else {
        return Err(anyhow!("host URL must use http or https"));
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return Err(anyhow!("invalid host URL"));
    }
    if authority.starts_with('[') {
        let Some(close) = authority.find(']') else {
            return Err(anyhow!("invalid host URL"));
        };
        if close == 1
            || authority[close + 1..]
                .strip_prefix(':')
                .is_some_and(|port| {
                    port.is_empty() || !port.chars().all(|character| character.is_ascii_digit())
                })
            || (!authority[close + 1..].is_empty() && !authority[close + 1..].starts_with(':'))
        {
            return Err(anyhow!("invalid host URL"));
        }
    } else {
        let colon_count = authority.bytes().filter(|byte| *byte == b':').count();
        if colon_count > 1 {
            return Err(anyhow!("invalid host URL"));
        }
        let host = authority.split(':').next().unwrap_or_default();
        if host.is_empty() {
            return Err(anyhow!("invalid host URL"));
        }
        if let Some((_, port)) = authority.split_once(':') {
            if port.is_empty() || !port.chars().all(|character| character.is_ascii_digit()) {
                return Err(anyhow!("invalid host URL"));
            }
        }
    }
    Ok(())
}

fn contains_sensitive_marker(value: &str) -> bool {
    let value = value.to_ascii_lowercase();
    [
        "bearer",
        "access_token",
        "refresh_token",
        "refresh",
        "password",
        "api_key",
        "private_key",
        "secret",
        "token",
    ]
    .iter()
    .any(|marker| value.contains(marker))
}

fn parse_hosts(text: &str) -> Result<Vec<HostEntry>> {
    let mut entries = Vec::new();
    let mut current: Option<HostBuilder> = None;
    for (line_number, raw_line) in text.lines().enumerate() {
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line == "[[hosts]]" {
            if let Some(builder) = current.take() {
                entries.push(builder.finish(line_number)?);
            }
            current = Some(HostBuilder::default());
            continue;
        }
        let Some((key, raw_value)) = line.split_once('=') else {
            return Err(anyhow!(
                "hosts.toml:{}: expected key = value",
                line_number + 1
            ));
        };
        let key = key.trim();
        let Some(builder) = current.as_mut() else {
            return Err(anyhow!(
                "hosts.toml:{}: field outside host entry",
                line_number + 1
            ));
        };
        if key.is_empty()
            || !key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        {
            return Err(anyhow!("hosts.toml:{}: invalid field", line_number + 1));
        }
        let value = raw_value.trim();
        match key {
            "name" => builder.set_string("name", value, line_number)?,
            "url" => builder.set_string("url", value, line_number)?,
            "host_id" => builder.set_string("host_id", value, line_number)?,
            "client_id" => builder.set_string("client_id", value, line_number)?,
            "credential_ref" => builder.set_string("credential_ref", value, line_number)?,
            "default_label" => builder.set_string("default_label", value, line_number)?,
            "default_labels" | "labels" => builder.set_labels(value, line_number)?,
            _ if is_sensitive_key(key) => {
                return Err(anyhow!(
                    "hosts.toml:{}: sensitive field is not allowed",
                    line_number + 1
                ));
            }
            _ => {
                return Err(anyhow!(
                    "hosts.toml:{}: unknown host field",
                    line_number + 1
                ));
            }
        }
    }
    if let Some(builder) = current {
        entries.push(builder.finish(text.lines().count())?);
    }
    let mut names = HashSet::new();
    for entry in &entries {
        validate_entry(entry)?;
        if !names.insert(entry.name.clone()) {
            return Err(anyhow!("duplicate host alias"));
        }
    }
    entries.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(entries)
}

#[derive(Default)]
struct HostBuilder {
    name: Option<String>,
    url: Option<String>,
    host_id: Option<String>,
    client_id: Option<String>,
    default_labels: Vec<String>,
    credential_ref: Option<String>,
    seen: HashSet<String>,
}

impl HostBuilder {
    fn check_new(&mut self, key: &str, line_number: usize) -> Result<()> {
        if !self.seen.insert(key.to_string()) {
            return Err(anyhow!("hosts.toml:{}: duplicate field", line_number + 1));
        }
        Ok(())
    }

    fn set_string(&mut self, key: &str, raw: &str, line_number: usize) -> Result<()> {
        self.check_new(key, line_number)?;
        let value = parse_string(raw)
            .map_err(|_| anyhow!("hosts.toml:{}: invalid string field", line_number + 1))?;
        match key {
            "name" => self.name = Some(value),
            "url" => self.url = Some(value),
            "host_id" => self.host_id = Some(value),
            "client_id" => self.client_id = Some(value),
            "credential_ref" => self.credential_ref = Some(value),
            "default_label" => self.default_labels.push(value),
            _ => unreachable!("validated host string key"),
        }
        Ok(())
    }

    fn set_labels(&mut self, raw: &str, line_number: usize) -> Result<()> {
        self.check_new("default_labels", line_number)?;
        self.default_labels = parse_string_array(raw)
            .map_err(|_| anyhow!("hosts.toml:{}: invalid labels field", line_number + 1))?;
        Ok(())
    }

    fn finish(self, line_number: usize) -> Result<HostEntry> {
        let name = self
            .name
            .ok_or_else(|| anyhow!("hosts.toml:{}: host entry has no name", line_number + 1))?;
        let url = self
            .url
            .ok_or_else(|| anyhow!("hosts.toml:{}: host entry has no URL", line_number + 1))?;
        Ok(HostEntry {
            name,
            url,
            host_id: self.host_id,
            client_id: self.client_id,
            default_labels: self.default_labels,
            credential_ref: self.credential_ref,
        })
    }
}

fn serialize_hosts(entries: &[HostEntry]) -> Result<String> {
    let mut text = String::new();
    for entry in entries {
        validate_entry(entry)?;
        text.push_str("[[hosts]]\n");
        text.push_str("name = ");
        text.push_str(&quote(&entry.name));
        text.push('\n');
        text.push_str("url = ");
        text.push_str(&quote(&entry.url));
        text.push('\n');
        if let Some(host_id) = &entry.host_id {
            text.push_str("host_id = ");
            text.push_str(&quote(host_id));
            text.push('\n');
        }
        if let Some(client_id) = &entry.client_id {
            text.push_str("client_id = ");
            text.push_str(&quote(client_id));
            text.push('\n');
        }
        if !entry.default_labels.is_empty() {
            text.push_str("default_labels = [");
            for (index, label) in entry.default_labels.iter().enumerate() {
                if index != 0 {
                    text.push_str(", ");
                }
                text.push_str(&quote(label));
            }
            text.push_str("]\n");
        }
        if let Some(credential_ref) = &entry.credential_ref {
            text.push_str("credential_ref = ");
            text.push_str(&quote(credential_ref));
            text.push('\n');
        }
        text.push('\n');
    }
    Ok(text)
}

fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    let mut escaped = false;
    for (index, character) in line.char_indices() {
        if character == '"' && !escaped {
            quoted = !quoted;
        }
        if character == '#' && !quoted {
            return &line[..index];
        }
        escaped = character == '\\' && !escaped;
        if character != '\\' {
            escaped = false;
        }
    }
    line
}

fn parse_string(raw: &str) -> Result<String> {
    if !raw.starts_with('"') || raw.len() < 2 {
        return Err(anyhow!("not a quoted string"));
    }
    let bytes = raw.as_bytes();
    let mut escaped = false;
    let mut end = None;
    for (index, byte) in bytes.iter().enumerate().skip(1) {
        if *byte == b'"' && !escaped {
            end = Some(index);
            break;
        }
        escaped = *byte == b'\\' && !escaped;
        if *byte != b'\\' {
            escaped = false;
        }
    }
    let end = end.ok_or_else(|| anyhow!("unterminated string"))?;
    if !raw[end + 1..].trim().is_empty() {
        return Err(anyhow!("trailing content after string"));
    }
    let inner = &raw[1..end];
    let mut result = String::new();
    let mut chars = inner.chars();
    while let Some(character) = chars.next() {
        if character != '\\' {
            result.push(character);
            continue;
        }
        match chars.next() {
            Some('\\') => result.push('\\'),
            Some('"') => result.push('"'),
            Some('n') => result.push('\n'),
            Some('r') => result.push('\r'),
            Some('t') => result.push('\t'),
            _ => return Err(anyhow!("unsupported string escape")),
        }
    }
    Ok(result)
}

fn parse_string_array(raw: &str) -> Result<Vec<String>> {
    if !raw.starts_with('[') || !raw.ends_with(']') {
        return Err(anyhow!("not an array"));
    }
    let inner = raw[1..raw.len() - 1].trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut values = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (index, character) in inner.char_indices() {
        if character == '"' && !escaped {
            quoted = !quoted;
        }
        if character == ',' && !quoted {
            values.push(parse_string(inner[start..index].trim())?);
            start = index + character.len_utf8();
        }
        escaped = character == '\\' && !escaped;
        if character != '\\' {
            escaped = false;
        }
    }
    values.push(parse_string(inner[start..].trim())?);
    Ok(values)
}

fn quote(value: &str) -> String {
    format!(
        "\"{}\"",
        value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
            .replace('\t', "\\t")
    )
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "token",
        "secret",
        "password",
        "bearer",
        "refresh",
        "access_key",
        "private_key",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}
