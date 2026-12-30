use super::*;
use std::collections::HashSet;

const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;

pub(crate) fn normalized_relative_path(raw: &str) -> Result<PathBuf, ApiError> {
    let path = FsPath::new(raw);
    if path.is_absolute() {
        return Err(ApiError::BadRequest(
            "file path must be relative to the project root".to_string(),
        ));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => normalized.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ApiError::BadRequest(
                    "file path contains an invalid component".to_string(),
                ));
            }
        }
    }
    Ok(normalized)
}

fn portable_relative_path(path: &FsPath) -> String {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

pub(crate) async fn validate_project_parent_components(
    canonical_root: &FsPath,
    relative_path: &FsPath,
) -> Result<(), ApiError> {
    let mut current = canonical_root.to_path_buf();
    let parent = relative_path.parent().unwrap_or_else(|| FsPath::new(""));
    for component in parent.components() {
        let Component::Normal(name) = component else {
            return Err(ApiError::BadRequest(
                "file path contains an invalid component".to_string(),
            ));
        };
        let next = current.join(name);
        match tokio::fs::symlink_metadata(&next).await {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(ApiError::BadRequest(
                    "symbolic links are not allowed through the file API".to_string(),
                ));
            }
            Ok(metadata) if !metadata.is_dir() => {
                return Err(ApiError::BadRequest(
                    "file path parent is not a directory".to_string(),
                ));
            }
            Ok(_) => {
                current = tokio::fs::canonicalize(&next)
                    .await
                    .map_err(WorktreeError::Io)?;
                if !current.starts_with(canonical_root) {
                    return Err(ApiError::BadRequest(
                        "file path escapes the project root".to_string(),
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(ApiError::Worktree(WorktreeError::Io(error))),
        }
    }
    Ok(())
}

pub(crate) async fn resolve_project_path(
    project_root: &str,
    relative: &str,
    allow_missing: bool,
) -> Result<(PathBuf, String), ApiError> {
    let relative_path = normalized_relative_path(relative)?;
    let canonical_root = tokio::fs::canonicalize(project_root)
        .await
        .map_err(WorktreeError::Io)?;
    validate_project_parent_components(&canonical_root, &relative_path).await?;
    let candidate = canonical_root.join(&relative_path);
    if let Ok(metadata) = tokio::fs::symlink_metadata(&candidate).await {
        if metadata.file_type().is_symlink() {
            return Err(ApiError::BadRequest(
                "symbolic links are not allowed through the file API".to_string(),
            ));
        }
        let canonical = tokio::fs::canonicalize(&candidate)
            .await
            .map_err(WorktreeError::Io)?;
        if !canonical.starts_with(&canonical_root) {
            return Err(ApiError::BadRequest(
                "file path escapes the project root".to_string(),
            ));
        }
        return Ok((canonical, portable_relative_path(&relative_path)));
    }
    if !allow_missing {
        return Err(ApiError::BadRequest("file does not exist".to_string()));
    }
    let parent = candidate
        .parent()
        .ok_or_else(|| ApiError::BadRequest("file path has no parent".to_string()))?;
    let canonical_parent = match tokio::fs::canonicalize(parent).await {
        Ok(parent) => parent,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ApiError::BadRequest(
                "parent directory does not exist".to_string(),
            ));
        }
        Err(error) => return Err(ApiError::Worktree(WorktreeError::Io(error))),
    };
    if !canonical_parent.starts_with(&canonical_root) {
        return Err(ApiError::BadRequest(
            "file path escapes the project root".to_string(),
        ));
    }
    let file_name = candidate
        .file_name()
        .ok_or_else(|| ApiError::BadRequest("file name is required".to_string()))?;
    Ok((
        canonical_parent.join(file_name),
        portable_relative_path(&relative_path),
    ))
}

pub(crate) async fn ensure_project_parent(
    project_root: &str,
    relative: &str,
) -> Result<(), ApiError> {
    let relative_path = normalized_relative_path(relative)?;
    if relative_path.file_name().is_none() {
        return Err(ApiError::BadRequest(
            "file path must name a target file".to_string(),
        ));
    }
    let canonical_root = tokio::fs::canonicalize(project_root)
        .await
        .map_err(WorktreeError::Io)?;
    let mut current = canonical_root.clone();
    let parent = relative_path.parent().unwrap_or_else(|| FsPath::new(""));
    for component in parent.components() {
        let Component::Normal(name) = component else {
            return Err(ApiError::BadRequest(
                "file path contains an invalid component".to_string(),
            ));
        };
        let next = current.join(name);
        match tokio::fs::symlink_metadata(&next).await {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(ApiError::BadRequest(
                    "symbolic links are not allowed through the file API".to_string(),
                ));
            }
            Ok(metadata) if !metadata.is_dir() => {
                return Err(ApiError::BadRequest(
                    "file path parent is not a directory".to_string(),
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                tokio::fs::create_dir(&next)
                    .await
                    .map_err(WorktreeError::Io)?;
            }
            Err(error) => return Err(ApiError::Worktree(WorktreeError::Io(error))),
        }
        let canonical = tokio::fs::canonicalize(&next)
            .await
            .map_err(WorktreeError::Io)?;
        if !canonical.starts_with(&canonical_root) {
            return Err(ApiError::BadRequest(
                "file path escapes the project root".to_string(),
            ));
        }
        current = canonical;
    }
    Ok(())
}

pub(crate) fn sha256_hex(content: &[u8]) -> String {
    Sha256::digest(content)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) async fn list_files(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Query(query): Query<FileListQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "file:read")?;
    let project = state.database.get_project(project_id)?;
    let (directory, relative_path) = resolve_project_path(
        &project.root_path,
        query.path.as_deref().unwrap_or(""),
        false,
    )
    .await?;
    if !tokio::fs::metadata(&directory)
        .await
        .map_err(WorktreeError::Io)?
        .is_dir()
    {
        return Err(ApiError::BadRequest(
            "file path is not a directory".to_string(),
        ));
    }
    let mut entries = Vec::new();
    let mut directory_entries = tokio::fs::read_dir(&directory)
        .await
        .map_err(WorktreeError::Io)?;
    while let Some(entry) = directory_entries
        .next_entry()
        .await
        .map_err(WorktreeError::Io)?
    {
        let file_type = entry.file_type().await.map_err(WorktreeError::Io)?;
        if file_type.is_symlink() {
            continue;
        }
        let metadata = entry.metadata().await.map_err(WorktreeError::Io)?;
        entries.push(FileEntryResponse {
            name: entry.file_name().to_string_lossy().to_string(),
            kind: if file_type.is_dir() {
                "directory"
            } else {
                "file"
            },
            size_bytes: if file_type.is_file() {
                metadata.len()
            } else {
                0
            },
        });
    }
    entries.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(Json(json!({ "path": relative_path, "entries": entries })))
}

pub(crate) async fn read_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((project_id, path)): Path<(ProjectId, String)>,
) -> Result<Json<FileResponse>, ApiError> {
    authenticate(&headers, &state, "file:read")?;
    let project = state.database.get_project(project_id)?;
    let (file_path, relative_path) = resolve_project_path(&project.root_path, &path, false).await?;
    let metadata = tokio::fs::metadata(&file_path)
        .await
        .map_err(WorktreeError::Io)?;
    if !metadata.is_file() {
        return Err(ApiError::BadRequest("file path is not a file".to_string()));
    }
    if metadata.len() > MAX_FILE_BYTES as u64 {
        return Err(ApiError::BadRequest(
            "file exceeds the 8 MiB limit".to_string(),
        ));
    }
    let bytes = tokio::fs::read(&file_path)
        .await
        .map_err(WorktreeError::Io)?;
    let content = String::from_utf8(bytes.clone())
        .map_err(|_| ApiError::BadRequest("file is not valid UTF-8".to_string()))?;
    Ok(Json(FileResponse {
        path: relative_path,
        content,
        sha256: sha256_hex(&bytes),
        size_bytes: bytes.len(),
    }))
}

pub(crate) async fn write_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((project_id, path)): Path<(ProjectId, String)>,
    Json(request): Json<FileWriteRequest>,
) -> Result<Json<FileResponse>, ApiError> {
    authenticate(&headers, &state, "file:write")?;
    if request.content.len() > MAX_FILE_BYTES {
        return Err(ApiError::BadRequest(
            "file exceeds the 8 MiB limit".to_string(),
        ));
    }
    let project = state.database.get_project(project_id)?;
    let (file_path, relative_path) = resolve_project_path(&project.root_path, &path, true).await?;
    let current_hash = match tokio::fs::metadata(&file_path).await {
        Ok(metadata) if metadata.is_file() => {
            let current = tokio::fs::read(&file_path)
                .await
                .map_err(WorktreeError::Io)?;
            Some(sha256_hex(&current))
        }
        Ok(_) => return Err(ApiError::BadRequest("file path is not a file".to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(ApiError::Worktree(WorktreeError::Io(error))),
    };
    if let Some(expected_hash) = request.expected_hash.as_deref() {
        if current_hash.as_deref() != Some(expected_hash) {
            return Err(ApiError::Conflict(
                "file changed since it was read".to_string(),
            ));
        }
    }
    let parent = file_path
        .parent()
        .ok_or_else(|| ApiError::BadRequest("file path has no parent".to_string()))?;
    let temporary = parent.join(format!(".agentd-write-{}", Uuid::new_v4()));
    let result = async {
        let mut file = tokio::fs::File::create(&temporary)
            .await
            .map_err(WorktreeError::Io)?;
        file.write_all(request.content.as_bytes())
            .await
            .map_err(WorktreeError::Io)?;
        file.sync_all().await.map_err(WorktreeError::Io)?;
        replace_file(&temporary, &file_path)
            .await
            .map_err(WorktreeError::Io)?;
        sync_directory(parent).await?;
        Ok::<(), WorktreeError>(())
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&temporary).await;
    }
    result?;
    let bytes = request.content.into_bytes();
    let sha256 = sha256_hex(&bytes);
    state
        .database
        .record_file_changed(project_id, &relative_path, &sha256, bytes.len() as u64)?;
    Ok(Json(FileResponse {
        path: relative_path,
        content: String::from_utf8(bytes.clone()).expect("file content is valid UTF-8"),
        sha256,
        size_bytes: bytes.len(),
    }))
}

pub(crate) async fn delete_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((project_id, path)): Path<(ProjectId, String)>,
    Json(request): Json<FileDeleteRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "file:write")?;
    let project = state.database.get_project(project_id)?;
    let (file_path, relative_path) = resolve_project_path(&project.root_path, &path, false).await?;
    let metadata = tokio::fs::metadata(&file_path)
        .await
        .map_err(WorktreeError::Io)?;
    if !metadata.is_file() {
        return Err(ApiError::BadRequest("file path is not a file".to_string()));
    }
    let bytes = tokio::fs::read(&file_path)
        .await
        .map_err(WorktreeError::Io)?;
    let sha256 = sha256_hex(&bytes);
    if let Some(expected_hash) = request.expected_hash.as_deref() {
        if expected_hash != sha256 {
            return Err(ApiError::Conflict(
                "file changed since it was read".to_string(),
            ));
        }
    }
    tokio::fs::remove_file(&file_path)
        .await
        .map_err(WorktreeError::Io)?;
    if let Some(parent) = file_path.parent() {
        sync_directory(parent).await?;
    }
    state
        .database
        .record_file_deleted(project_id, &relative_path, &sha256, bytes.len() as u64)?;
    Ok(Json(json!({
        "path": relative_path,
        "sha256": sha256,
        "size_bytes": bytes.len(),
    })))
}

pub(crate) async fn create_directory(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<CreateDirectoryRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "file:write")?;
    let project = state.database.get_project(project_id)?;
    let (directory, relative_path) =
        resolve_project_path(&project.root_path, &request.path, true).await?;
    if relative_path.is_empty() {
        return Err(ApiError::BadRequest(
            "directory path is required".to_string(),
        ));
    }
    if tokio::fs::symlink_metadata(&directory).await.is_ok() {
        return Err(ApiError::Conflict("directory already exists".to_string()));
    }
    tokio::fs::create_dir(&directory)
        .await
        .map_err(WorktreeError::Io)?;
    if let Some(parent) = directory.parent() {
        sync_directory(parent).await?;
    }
    state
        .database
        .record_directory_created(project_id, &relative_path)?;
    Ok(Json(json!({ "path": relative_path })))
}

pub(crate) async fn batch_delete_files(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<BatchDeleteFilesRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "file:write")?;
    if request.files.is_empty() || request.files.len() > 100 {
        return Err(ApiError::BadRequest(
            "batch delete requires between 1 and 100 files".to_string(),
        ));
    }
    let project = state.database.get_project(project_id)?;
    let mut pending = Vec::with_capacity(request.files.len());
    let mut seen_paths = HashSet::with_capacity(request.files.len());
    for entry in request.files {
        let (file_path, relative_path) =
            resolve_project_path(&project.root_path, &entry.path, false).await?;
        if !seen_paths.insert(relative_path.clone()) {
            return Err(ApiError::BadRequest(
                "batch delete contains duplicate paths".to_string(),
            ));
        }
        let metadata = tokio::fs::metadata(&file_path)
            .await
            .map_err(WorktreeError::Io)?;
        if !metadata.is_file() {
            return Err(ApiError::BadRequest(
                "batch delete only accepts files".to_string(),
            ));
        }
        let bytes = tokio::fs::read(&file_path)
            .await
            .map_err(WorktreeError::Io)?;
        let sha256 = sha256_hex(&bytes);
        if entry
            .expected_hash
            .as_deref()
            .is_some_and(|hash| hash != sha256)
        {
            return Err(ApiError::Conflict(
                "file changed since it was read".to_string(),
            ));
        }
        pending.push((file_path, relative_path, sha256, bytes.len() as u64));
    }
    for (file_path, relative_path, sha256, size_bytes) in &pending {
        tokio::fs::remove_file(file_path)
            .await
            .map_err(WorktreeError::Io)?;
        if let Some(parent) = file_path.parent() {
            sync_directory(parent).await?;
        }
        state
            .database
            .record_file_deleted(project_id, relative_path, sha256, *size_bytes)?;
    }
    Ok(Json(json!({
        "deleted": pending.iter().map(|(_, path, _, _)| path).collect::<Vec<_>>(),
    })))
}

struct PendingFileTransfer {
    source: PathBuf,
    source_relative: String,
    destination: PathBuf,
    destination_relative: String,
    sha256: String,
    size_bytes: u64,
}

async fn prepare_file_transfers(
    project_root: &str,
    request: BatchTransferFilesRequest,
) -> Result<Vec<PendingFileTransfer>, ApiError> {
    if request.files.is_empty() || request.files.len() > 100 {
        return Err(ApiError::BadRequest(
            "batch transfer requires between 1 and 100 files".to_string(),
        ));
    }
    let mut pending = Vec::with_capacity(request.files.len());
    let mut sources = HashSet::with_capacity(request.files.len());
    let mut destinations = HashSet::with_capacity(request.files.len());
    for entry in request.files {
        let (source, source_relative) =
            resolve_project_path(project_root, &entry.source, false).await?;
        let (destination, destination_relative) =
            resolve_project_path(project_root, &entry.destination, true).await?;
        if source_relative == destination_relative {
            return Err(ApiError::Conflict(
                "source and destination must be different".to_string(),
            ));
        }
        if !sources.insert(source_relative.clone()) {
            return Err(ApiError::BadRequest(
                "batch transfer contains duplicate sources".to_string(),
            ));
        }
        if !destinations.insert(destination_relative.clone()) {
            return Err(ApiError::BadRequest(
                "batch transfer contains duplicate destinations".to_string(),
            ));
        }
        if tokio::fs::symlink_metadata(&destination).await.is_ok() {
            return Err(ApiError::Conflict("destination already exists".to_string()));
        }
        let metadata = tokio::fs::metadata(&source)
            .await
            .map_err(WorktreeError::Io)?;
        if !metadata.is_file() {
            return Err(ApiError::BadRequest(
                "batch transfer only accepts files".to_string(),
            ));
        }
        if metadata.len() > MAX_FILE_BYTES as u64 {
            return Err(ApiError::BadRequest(
                "file exceeds the 8 MiB limit".to_string(),
            ));
        }
        let bytes = tokio::fs::read(&source).await.map_err(WorktreeError::Io)?;
        let sha256 = sha256_hex(&bytes);
        if entry
            .expected_hash
            .as_deref()
            .is_some_and(|hash| hash != sha256)
        {
            return Err(ApiError::Conflict(
                "file changed since it was read".to_string(),
            ));
        }
        pending.push(PendingFileTransfer {
            source,
            source_relative,
            destination,
            destination_relative,
            sha256,
            size_bytes: bytes.len() as u64,
        });
    }
    if pending
        .iter()
        .any(|entry| destinations.contains(&entry.source_relative))
    {
        return Err(ApiError::BadRequest(
            "batch transfer sources and destinations may not overlap".to_string(),
        ));
    }
    Ok(pending)
}

#[cfg(unix)]
async fn sync_directory(path: &FsPath) -> Result<(), WorktreeError> {
    let directory = tokio::fs::File::open(path)
        .await
        .map_err(WorktreeError::Io)?;
    directory.sync_all().await.map_err(WorktreeError::Io)?;
    Ok(())
}

#[cfg(not(unix))]
async fn sync_directory(_path: &FsPath) -> Result<(), WorktreeError> {
    Ok(())
}

#[cfg(unix)]
async fn replace_file(source: &FsPath, destination: &FsPath) -> Result<(), std::io::Error> {
    tokio::fs::rename(source, destination).await
}

#[cfg(windows)]
async fn replace_file(source: &FsPath, destination: &FsPath) -> Result<(), std::io::Error> {
    match tokio::fs::rename(source, destination).await {
        Ok(()) => Ok(()),
        Err(initial)
            if matches!(
                initial.kind(),
                std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::PermissionDenied
            ) && tokio::fs::try_exists(destination).await? =>
        {
            tokio::fs::remove_file(destination).await?;
            tokio::fs::rename(source, destination).await
        }
        Err(error) => Err(error),
    }
}

#[cfg(not(any(unix, windows)))]
async fn replace_file(source: &FsPath, destination: &FsPath) -> Result<(), std::io::Error> {
    tokio::fs::rename(source, destination).await
}

async fn batch_transfer_files(
    state: AppState,
    headers: HeaderMap,
    project_id: ProjectId,
    request: BatchTransferFilesRequest,
    move_files: bool,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "file:write")?;
    let project = state.database.get_project(project_id)?;
    let pending = prepare_file_transfers(&project.root_path, request).await?;
    let event_name = if move_files {
        "file.moved"
    } else {
        "file.copied"
    };
    let response_key = if move_files { "moved" } else { "copied" };
    let mut results = Vec::with_capacity(pending.len());
    for entry in pending {
        let current = tokio::fs::read(&entry.source)
            .await
            .map_err(WorktreeError::Io)?;
        if sha256_hex(&current) != entry.sha256 {
            return Err(ApiError::Conflict(
                "file changed during batch transfer".to_string(),
            ));
        }
        if move_files {
            tokio::fs::rename(&entry.source, &entry.destination)
                .await
                .map_err(WorktreeError::Io)?;
        } else {
            let parent = entry.destination.parent().ok_or_else(|| {
                ApiError::BadRequest("destination path has no parent".to_string())
            })?;
            let temporary = parent.join(format!(".agentd-copy-{}", Uuid::new_v4()));
            let result = async {
                let mut file = tokio::fs::File::create(&temporary)
                    .await
                    .map_err(WorktreeError::Io)?;
                file.write_all(&current).await.map_err(WorktreeError::Io)?;
                file.sync_all().await.map_err(WorktreeError::Io)?;
                replace_file(&temporary, &entry.destination)
                    .await
                    .map_err(WorktreeError::Io)?;
                Ok::<(), WorktreeError>(())
            }
            .await;
            if result.is_err() {
                let _ = tokio::fs::remove_file(&temporary).await;
            }
            result?;
        }
        if let Some(parent) = entry.source.parent() {
            sync_directory(parent).await?;
        }
        if let Some(parent) = entry.destination.parent() {
            sync_directory(parent).await?;
        }
        state.database.record_file_transferred(
            project_id,
            event_name,
            &entry.source_relative,
            &entry.destination_relative,
            &entry.sha256,
            entry.size_bytes,
        )?;
        results.push(json!({
            "source": entry.source_relative,
            "destination": entry.destination_relative,
            "sha256": entry.sha256,
            "size_bytes": entry.size_bytes,
        }));
    }
    Ok(Json(json!({ response_key: results })))
}

pub(crate) async fn batch_move_files(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<BatchTransferFilesRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    batch_transfer_files(state, headers, project_id, request, true).await
}

pub(crate) async fn batch_copy_files(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<BatchTransferFilesRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    batch_transfer_files(state, headers, project_id, request, false).await
}
