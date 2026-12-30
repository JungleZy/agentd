use crate::{paths, project_config};
use agentd_domain::AgentKind;
use agentd_storage::Database;
use anyhow::{anyhow, Result};
use serde::Serialize;
use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::Write,
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(unix)]
use std::fs::File;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct SyncSummary {
    pub(crate) created: Vec<String>,
    pub(crate) updated: Vec<String>,
    pub(crate) skipped: Vec<String>,
}

pub(crate) fn import_project(
    project_root: PathBuf,
    project_id: uuid::Uuid,
    data_dir: Option<PathBuf>,
    overwrite: bool,
) -> Result<SyncSummary> {
    let config = project_config::load_project(&project_root).map_err(|error| anyhow!(error))?;
    let database = open_database(data_dir)?;
    database.get_project(project_id)?;

    let mut existing = database.list_bots(project_id)?;
    let mut roles = HashSet::new();
    for bot in &existing {
        if !roles.insert(bot.role.clone()) {
            return Err(anyhow!("duplicate bot role in host state"));
        }
    }

    let mut summary = SyncSummary::default();
    for source in config.bots {
        project_config::validate_role_name(&source.role).map_err(|error| anyhow!(error))?;
        let soul = source
            .soul_markdown
            .as_deref()
            .unwrap_or(source.role_markdown.as_str());
        let soul = (!soul.trim().is_empty()).then_some(soul);
        let memory = source
            .memory_markdown
            .as_deref()
            .filter(|content| !content.trim().is_empty());

        let Some(mut bot) = existing.iter().find(|bot| bot.role == source.role).cloned() else {
            let mut created = database.create_bot(
                project_id,
                source.role.clone(),
                source.role,
                AgentKind::Custom,
                String::new(),
            )?;
            summary.created.push(created.role.clone());
            if let Some(soul) = soul {
                created =
                    database.update_bot_soul(created.id, created.version, soul.to_string())?;
            }
            if let Some(memory) = memory {
                created =
                    database.update_bot_memory(created.id, created.version, memory.to_string())?;
            }
            roles.insert(created.role.clone());
            existing.push(created);
            continue;
        };

        let mut did_update = false;
        let mut did_skip = false;
        if let Some(soul) = soul {
            if overwrite || bot.soul_markdown.trim().is_empty() {
                bot = database.update_bot_soul(bot.id, bot.version, soul.to_string())?;
                did_update = true;
            } else {
                did_skip = true;
            }
        } else {
            did_skip = true;
        }
        if let Some(memory) = memory {
            if overwrite || bot.memory_markdown.trim().is_empty() {
                bot = database.update_bot_memory(bot.id, bot.version, memory.to_string())?;
                did_update = true;
            } else {
                did_skip = true;
            }
        } else {
            did_skip = true;
        }
        if let Some(slot) = existing.iter_mut().find(|candidate| candidate.id == bot.id) {
            *slot = bot;
        }
        if did_update {
            summary.updated.push(source.role);
        } else if did_skip {
            summary.skipped.push(source.role);
        }
    }
    summary.created.sort();
    summary.updated.sort();
    summary.skipped.sort();
    Ok(summary)
}

pub(crate) fn export_project(
    project_root: PathBuf,
    project_id: uuid::Uuid,
    data_dir: Option<PathBuf>,
    force: bool,
) -> Result<SyncSummary> {
    let root =
        project_config::validate_project_root(&project_root).map_err(|error| anyhow!(error))?;
    let database = open_database(data_dir)?;
    database.get_project(project_id)?;
    let bots = database.list_bots(project_id)?;

    let mut roles = HashSet::new();
    for bot in &bots {
        project_config::validate_role_name(&bot.role).map_err(|error| anyhow!(error))?;
        if !roles.insert(bot.role.clone()) {
            return Err(anyhow!("duplicate bot role in host state"));
        }
    }

    let agentd_dir = ensure_directory(&root.join(".agentd"), "project configuration")?;
    ensure_inside(&root, &agentd_dir)?;
    let bots_dir = ensure_directory(&agentd_dir.join("bots"), "project bot configuration")?;
    ensure_inside(&root, &bots_dir)?;

    let mut files = Vec::new();
    let mut skipped = Vec::new();
    for bot in &bots {
        let role_dir = bots_dir.join(&bot.role);
        let soul =
            (!bot.soul_markdown.trim().is_empty()).then_some(("SOUL.md", &bot.soul_markdown));
        let memory =
            (!bot.memory_markdown.trim().is_empty()).then_some(("MEMORY.md", &bot.memory_markdown));
        if soul.is_none() && memory.is_none() {
            skipped.push(bot.role.clone());
            continue;
        }
        check_role_directory(&role_dir)?;
        if let Some((name, content)) = soul {
            files.push((role_dir.join(name), content.as_str()));
        }
        if let Some((name, content)) = memory {
            files.push((role_dir.join(name), content.as_str()));
        }
    }

    let mut created_roles = HashSet::new();
    let mut updated_roles = HashSet::new();
    for (path, _) in &files {
        check_destination(path, force)?;
        if fs::symlink_metadata(path).is_ok() {
            updated_roles.insert(
                path.parent()
                    .and_then(Path::file_name)
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| anyhow!("export destination has no role"))?
                    .to_string(),
            );
        } else if let Some(role) = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
        {
            created_roles.insert(role.to_string());
        }
    }
    let mut role_dirs = HashSet::new();
    for (path, content) in files {
        let parent = path
            .parent()
            .ok_or_else(|| anyhow!("export destination has no parent"))?;
        if role_dirs.insert(parent.to_path_buf()) {
            let role_dir = ensure_directory(parent, "project bot configuration")?;
            ensure_inside(&root, &role_dir)?;
        }
        write_atomic(&path, content, force)?;
    }

    let mut created = created_roles.into_iter().collect::<Vec<_>>();
    let mut updated = updated_roles.into_iter().collect::<Vec<_>>();
    created.sort();
    updated.sort();
    skipped.sort();
    Ok(SyncSummary {
        created,
        updated,
        skipped,
    })
}

fn open_database(data_dir: Option<PathBuf>) -> Result<Database> {
    let requested = data_dir.unwrap_or_else(paths::default_data_dir);
    let directory = ensure_directory(&requested, "data directory")?;
    let database_path = directory.join("agentd.sqlite3");
    for suffix in ["", "-wal", "-shm"] {
        let path = if suffix.is_empty() {
            database_path.clone()
        } else {
            PathBuf::from(format!("{}{}", database_path.display(), suffix))
        };
        reject_symlink_if_present(&path, "database file")?;
    }
    Ok(Database::open(database_path)?)
}

fn ensure_directory(path: &Path, kind: &str) -> Result<PathBuf> {
    reject_symlink_components(path)?;
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(anyhow!("symbolic links are not allowed for {kind}"));
            }
            if !metadata.is_dir() {
                return Err(anyhow!("{kind} is not a directory"));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(path)?;
        }
        Err(error) => return Err(error.into()),
    }
    reject_symlink_components(path)?;
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(anyhow!("{kind} is not a directory"));
    }
    Ok(fs::canonicalize(path)?)
}

fn ensure_inside(root: &Path, path: &Path) -> Result<()> {
    if path.starts_with(root) {
        Ok(())
    } else {
        Err(anyhow!("path outside project root"))
    }
}

fn check_role_directory(path: &Path) -> Result<()> {
    reject_symlink_components(path)?;
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err(anyhow!("symbolic links are not allowed for bot directory"))
        }
        Ok(metadata) if !metadata.is_dir() => Err(anyhow!("bot path is not a directory")),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn check_destination(path: &Path, force: bool) -> Result<()> {
    reject_symlink_components(path)?;
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(anyhow!(
            "symbolic links are not allowed for export destination"
        )),
        Ok(metadata) if !metadata.is_file() => {
            Err(anyhow!("export destination is not a regular file"))
        }
        Ok(_) if !force => Err(anyhow!("export destination already exists")),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn write_atomic(path: &Path, content: &str, force: bool) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("export destination has no parent"))?;
    let temp_path = parent.join(format!(
        ".{}.tmp-{}-{}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("bot-config"),
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default()
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(content.as_bytes())?;
        #[cfg(unix)]
        file.sync_all()?;
        #[cfg(windows)]
        if let Err(error) = file.sync_all() {
            // FlushFileBuffers can report ERROR_INVALID_FUNCTION for a regular
            // temporary file on some Windows filesystems. The writes above are
            // already issued to the OS, so continue with the atomic replacement.
            if error.raw_os_error() != Some(1) {
                return Err(error.into());
            }
        }
        drop(file);
        check_destination(path, force)?;
        replace_file(&temp_path, path).map_err(|error| {
            anyhow!(
                "replace temporary config {} with {}: {error}",
                temp_path.display(),
                path.display()
            )
        })?;
        sync_directory(parent)?;
        Ok::<(), anyhow::Error>(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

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

fn reject_symlink_if_present(path: &Path, kind: &str) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err(anyhow!("symbolic links are not allowed for {kind}"))
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn reject_symlink_components(path: &Path) -> Result<()> {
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
                return Err(anyhow!(
                    "symbolic links are not allowed: {}",
                    current.display()
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}
