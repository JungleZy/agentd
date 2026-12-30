//! Private, local secret references.
//!
//! Secret values are intentionally kept out of every public data structure in
//! this module.  A [`SecretStore`] contains only its directory, and listing a
//! store returns names without reading any values.

use crate::paths;
use anyhow::{anyhow, Result};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(unix)]
use std::fs::File;

#[derive(Clone, Debug)]
pub(crate) struct SecretStore {
    data_dir: PathBuf,
}

impl SecretStore {
    pub(crate) fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    pub(crate) fn list(&self) -> Result<Vec<String>> {
        let dir = self.ensure_directory()?;
        let mut names = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let metadata = checked_metadata(&path, "secret entry")?;
            if !metadata.is_file() {
                return Err(anyhow!("secret entry is not a regular file"));
            }
            check_private_file(&metadata)?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| anyhow!("secret entry name is not valid UTF-8"))?;
            validate_secret_name(&name)?;
            names.push(name);
        }
        names.sort();
        Ok(names)
    }

    /// Read a secret value for an internal caller.
    ///
    /// The returned value is never included in an error or in a debug
    /// representation.  CLI callers intentionally do not expose this method.
    #[allow(dead_code)]
    pub(crate) fn read(&self, name: &str) -> Result<String> {
        validate_secret_name(name)?;
        let dir = self.ensure_directory()?;
        let path = dir.join(name);
        let metadata = checked_metadata(&path, "secret")?;
        if !metadata.is_file() {
            return Err(anyhow!("secret is not a regular file"));
        }
        check_private_file(&metadata)?;
        let bytes = fs::read(&path)?;
        String::from_utf8(bytes).map_err(|_| anyhow!("secret value is not valid UTF-8"))
    }

    pub(crate) fn set(&self, name: &str, value: &str) -> Result<()> {
        validate_secret_name(name)?;
        let dir = self.ensure_directory()?;
        let path = dir.join(name);
        if let Ok(metadata) = fs::symlink_metadata(&path) {
            if metadata.file_type().is_symlink() {
                return Err(anyhow!("symbolic links are not allowed for secrets"));
            }
            if !metadata.is_file() {
                return Err(anyhow!("secret path is not a regular file"));
            }
        } else if let Err(error) = fs::symlink_metadata(&path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error.into());
            }
        }

        let temp_name = format!(
            ".{name}.tmp-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default()
        );
        let temp_path = dir.join(temp_name);
        let result = write_private_file(&temp_path, &path, value);
        if result.is_err() {
            let _ = fs::remove_file(&temp_path);
        }
        result
    }

    pub(crate) fn delete(&self, name: &str) -> Result<()> {
        validate_secret_name(name)?;
        let dir = self.ensure_directory()?;
        let path = dir.join(name);
        let metadata = checked_metadata(&path, "secret")?;
        if !metadata.is_file() {
            return Err(anyhow!("secret is not a regular file"));
        }
        check_private_file(&metadata)?;
        fs::remove_file(path)?;
        sync_directory(&dir)
    }

    fn ensure_directory(&self) -> Result<PathBuf> {
        ensure_data_directory(&self.data_dir)?;
        let requested = paths::secrets_dir(&self.data_dir);
        let created = match fs::symlink_metadata(&requested) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Err(anyhow!(
                        "symbolic links are not allowed for secrets directory"
                    ));
                }
                if !metadata.is_dir() {
                    return Err(anyhow!("secrets path is not a directory"));
                }
                false
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(error) => return Err(error.into()),
        };

        if created {
            create_private_directory(&requested)?;
        }
        let metadata = checked_metadata(&requested, "secrets directory")?;
        if !metadata.is_dir() {
            return Err(anyhow!("secrets path is not a directory"));
        }
        check_private_directory(&metadata)?;
        fs::canonicalize(requested).map_err(Into::into)
    }
}

pub(crate) fn validate_secret_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 128 {
        return Err(anyhow!("invalid secret name"));
    }
    if name == "." || name == ".." || name.contains("..") {
        return Err(anyhow!("invalid secret name"));
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(anyhow!("invalid secret name"));
    }
    if name.chars().any(char::is_control) || name.contains('/') || name.contains('\\') {
        return Err(anyhow!("invalid secret name"));
    }
    Ok(())
}

fn ensure_data_directory(data_dir: &Path) -> Result<()> {
    reject_symlink_components(data_dir)?;
    match fs::symlink_metadata(data_dir) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(anyhow!("symbolic links are not allowed for data directory"));
            }
            if !metadata.is_dir() {
                return Err(anyhow!("data path is not a directory"));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(data_dir)?;
            let metadata = checked_metadata(data_dir, "data directory")?;
            if !metadata.is_dir() {
                return Err(anyhow!("data path is not a directory"));
            }
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn reject_symlink_components(path: &Path) -> Result<()> {
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(anyhow!("symbolic links are not allowed in data path"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn create_private_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(false).mode(0o700).create(path)?;
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(path)?;
    }
    Ok(())
}

fn checked_metadata(path: &Path, kind: &str) -> Result<fs::Metadata> {
    let metadata =
        fs::symlink_metadata(path).map_err(|error| anyhow!("unable to inspect {kind}: {error}"))?;
    if metadata.file_type().is_symlink() {
        return Err(anyhow!("symbolic links are not allowed for {kind}"));
    }
    Ok(metadata)
}

fn check_private_directory(metadata: &fs::Metadata) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(anyhow!("secrets directory permissions are too broad"));
        }
    }
    let _ = metadata;
    Ok(())
}

fn check_private_file(metadata: &fs::Metadata) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(anyhow!("secret file permissions are too broad"));
        }
    }
    let _ = metadata;
    Ok(())
}

fn write_private_file(temp_path: &Path, destination: &Path, value: &str) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(temp_path)?;
    file.write_all(value.as_bytes())?;
    file.sync_all()?;
    drop(file);
    replace_file(temp_path, destination)?;
    sync_directory(
        destination
            .parent()
            .ok_or_else(|| anyhow!("secret path has no parent directory"))?,
    )
}

/// Replace a regular secret file with a fully written temporary file.
///
/// Unix `rename` atomically replaces an existing destination. Windows rejects
/// that form, so remove the destination after the caller has validated that it
/// is a regular file and then rename the temporary file into place.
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
