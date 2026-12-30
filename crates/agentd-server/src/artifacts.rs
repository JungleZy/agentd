use super::*;

const MAX_ARTIFACT_BYTES: usize = 32 * 1024 * 1024;

pub(crate) async fn artifact_storage_directory_with_root(
    project_id: ProjectId,
    configured_root: &FsPath,
) -> Result<(PathBuf, PathBuf), ApiError> {
    tokio::fs::create_dir_all(configured_root)
        .await
        .map_err(WorktreeError::Io)?;
    let canonical_root = tokio::fs::canonicalize(configured_root)
        .await
        .map_err(WorktreeError::Io)?;
    let relative_prefix = PathBuf::from(project_id.to_string());
    let directory = canonical_root.join(&relative_prefix);
    tokio::fs::create_dir_all(&directory)
        .await
        .map_err(WorktreeError::Io)?;
    let canonical_directory = tokio::fs::canonicalize(&directory)
        .await
        .map_err(WorktreeError::Io)?;
    if !canonical_directory.starts_with(&canonical_root) {
        return Err(ApiError::BadRequest(
            "artifact directory escapes its storage root".to_string(),
        ));
    }
    Ok((canonical_directory, relative_prefix))
}

pub(crate) async fn ensure_artifact_root_is_external(
    artifact_root: &FsPath,
    project_root: &str,
) -> Result<(), ApiError> {
    let project_root = match tokio::fs::canonicalize(project_root).await {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(ApiError::Worktree(WorktreeError::Io(error))),
    };
    let existing_root = canonicalize_with_missing_suffix(artifact_root).await?;
    if existing_root.starts_with(&project_root) {
        return Err(ApiError::BadRequest(
            "artifact storage must be outside the project root".to_string(),
        ));
    }
    tokio::fs::create_dir_all(artifact_root)
        .await
        .map_err(WorktreeError::Io)?;
    let artifact_root = tokio::fs::canonicalize(artifact_root)
        .await
        .map_err(WorktreeError::Io)?;
    if artifact_root.starts_with(&project_root) {
        return Err(ApiError::BadRequest(
            "artifact storage must be outside the project root".to_string(),
        ));
    }
    Ok(())
}

pub(crate) async fn canonicalize_with_missing_suffix(path: &FsPath) -> Result<PathBuf, ApiError> {
    let mut cursor = path.to_path_buf();
    let mut missing = Vec::new();
    loop {
        match tokio::fs::canonicalize(&cursor).await {
            Ok(mut base) => {
                for component in missing.iter().rev() {
                    base.push(component);
                }
                return Ok(base);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let name = cursor.file_name().ok_or_else(|| {
                    ApiError::BadRequest("artifact storage root has no name".to_string())
                })?;
                missing.push(name.to_owned());
                cursor = cursor
                    .parent()
                    .unwrap_or_else(|| FsPath::new("."))
                    .to_path_buf();
            }
            Err(error) => return Err(ApiError::Worktree(WorktreeError::Io(error))),
        }
    }
}

pub(crate) async fn resolve_artifact_path(
    state: &AppState,
    artifact_path: &str,
) -> Result<PathBuf, ApiError> {
    let root = state.artifact_root.to_string_lossy().to_string();
    let (path, _) = resolve_project_path(&root, artifact_path, false).await?;
    Ok(path)
}

pub(crate) async fn atomic_write_file(path: &FsPath, content: &[u8]) -> Result<(), ApiError> {
    let parent = path
        .parent()
        .ok_or_else(|| ApiError::BadRequest("file path has no parent".to_string()))?;
    let temporary = parent.join(format!(".agentd-write-{}", Uuid::new_v4()));
    let result = async {
        let mut file = tokio::fs::File::create(&temporary)
            .await
            .map_err(WorktreeError::Io)?;
        file.write_all(content).await.map_err(WorktreeError::Io)?;
        file.sync_all().await.map_err(WorktreeError::Io)?;
        replace_file(&temporary, path)
            .await
            .map_err(WorktreeError::Io)?;
        sync_directory(parent).await?;
        Ok::<(), WorktreeError>(())
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&temporary).await;
    }
    result.map_err(ApiError::Worktree)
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

pub(crate) async fn list_artifacts(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Query(query): Query<ArtifactListQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "file:read")?;
    state.database.get_project(project_id)?;
    let (artifacts, next_cursor) = state.database.list_artifacts_page(
        project_id,
        query.task_id,
        query.cursor.as_deref(),
        query.limit.unwrap_or(50),
    )?;
    Ok(Json(json!({
        "artifacts": artifacts,
        "next_cursor": next_cursor,
    })))
}

pub(crate) async fn upload_artifact(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Query(query): Query<ArtifactUploadQuery>,
    body: Bytes,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "file:write")?;
    if body.len() > MAX_ARTIFACT_BYTES {
        return Err(ApiError::BadRequest(
            "artifact exceeds the 32 MiB limit".to_string(),
        ));
    }
    let project = state.database.get_project(project_id)?;
    ensure_artifact_root_is_external(&state.artifact_root, &project.root_path).await?;
    let kind = query.kind.unwrap_or_else(|| "attachment".to_string());
    if kind.trim().is_empty() || kind.contains('/') {
        return Err(ApiError::BadRequest("artifact kind is invalid".to_string()));
    }
    let (directory, relative_prefix) =
        artifact_storage_directory_with_root(project_id, &state.artifact_root).await?;
    let artifact_name = format!("artifact-{}", Uuid::new_v4());
    let artifact_path = directory.join(&artifact_name);
    atomic_write_file(&artifact_path, &body).await?;
    let stored_path = relative_prefix
        .join(&artifact_name)
        .to_string_lossy()
        .to_string();
    let sha256 = sha256_hex(&body);
    let mime_type = headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let artifact_result = state.database.create_artifact(ArtifactInput {
        project_id,
        task_id: query.task_id,
        kind,
        path: stored_path,
        sha256: Some(sha256),
        mime_type,
        size_bytes: body.len() as i64,
    });
    let artifact = match artifact_result {
        Ok(artifact) => artifact,
        Err(error) => {
            let _ = tokio::fs::remove_file(&artifact_path).await;
            return Err(error.into());
        }
    };
    Ok((StatusCode::CREATED, Json(json!({ "artifact": artifact }))))
}

pub(crate) fn artifact_upload_response(upload: &ArtifactUpload) -> ArtifactUploadResponse {
    ArtifactUploadResponse {
        upload_id: upload.id,
        project_id: upload.project_id,
        task_id: upload.task_id,
        kind: upload.kind.clone(),
        mime_type: upload.mime_type.clone(),
        size_bytes: upload.expected_size_bytes,
        received_bytes: upload.received_bytes,
        sha256: upload.expected_sha256.clone(),
        status: if upload.received_bytes == upload.expected_size_bytes {
            "ready_to_complete"
        } else {
            "uploading"
        },
    }
}

pub(crate) async fn artifact_upload_staging_path(
    state: &AppState,
    upload_id: ArtifactUploadId,
) -> Result<(PathBuf, String), ApiError> {
    tokio::fs::create_dir_all(&state.artifact_root)
        .await
        .map_err(WorktreeError::Io)?;
    let root = tokio::fs::canonicalize(&state.artifact_root)
        .await
        .map_err(WorktreeError::Io)?;
    let staging = root.join("staging");
    tokio::fs::create_dir_all(&staging)
        .await
        .map_err(WorktreeError::Io)?;
    let staging = tokio::fs::canonicalize(&staging)
        .await
        .map_err(WorktreeError::Io)?;
    if !staging.starts_with(&root) {
        return Err(ApiError::BadRequest(
            "artifact staging directory escapes its storage root".to_string(),
        ));
    }
    let relative = PathBuf::from("staging").join(format!("{upload_id}.part"));
    Ok((
        staging.join(format!("{upload_id}.part")),
        relative.to_string_lossy().to_string(),
    ))
}

pub(crate) fn parse_content_range(headers: &HeaderMap) -> Result<(i64, i64, i64), ApiError> {
    let value = headers
        .get("content-range")
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| ApiError::BadRequest("Content-Range is required".to_string()))?;
    let (unit, range) = value
        .split_once(' ')
        .ok_or_else(|| ApiError::BadRequest("Content-Range is invalid".to_string()))?;
    if unit != "bytes" {
        return Err(ApiError::BadRequest(
            "Content-Range must use bytes".to_string(),
        ));
    }
    let (range, total) = range
        .split_once('/')
        .ok_or_else(|| ApiError::BadRequest("Content-Range is invalid".to_string()))?;
    let (start, end) = range
        .split_once('-')
        .ok_or_else(|| ApiError::BadRequest("Content-Range is invalid".to_string()))?;
    let start = start
        .parse::<i64>()
        .map_err(|_| ApiError::BadRequest("Content-Range start is invalid".to_string()))?;
    let end = end
        .parse::<i64>()
        .map_err(|_| ApiError::BadRequest("Content-Range end is invalid".to_string()))?;
    let total = total
        .parse::<i64>()
        .map_err(|_| ApiError::BadRequest("Content-Range total is invalid".to_string()))?;
    if start < 0 || end < start || total <= end {
        return Err(ApiError::BadRequest(
            "Content-Range values are invalid".to_string(),
        ));
    }
    Ok((start, end, total))
}

pub(crate) async fn create_artifact_upload(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<CreateArtifactUploadRequest>,
) -> Result<(StatusCode, Json<ArtifactUploadResponse>), ApiError> {
    authenticate(&headers, &state, "file:write")?;
    if request.size_bytes > MAX_ARTIFACT_BYTES as u64 {
        return Err(ApiError::BadRequest(
            "artifact exceeds the 32 MiB limit".to_string(),
        ));
    }
    if request.kind.trim().is_empty() || request.kind.contains('/') {
        return Err(ApiError::BadRequest("artifact kind is invalid".to_string()));
    }
    let project = state.database.get_project(project_id)?;
    ensure_artifact_root_is_external(&state.artifact_root, &project.root_path).await?;
    let upload_id = Uuid::new_v4();
    let (path, relative_path) = artifact_upload_staging_path(&state, upload_id).await?;
    let file = tokio::fs::File::create(&path)
        .await
        .map_err(WorktreeError::Io)?;
    file.sync_all().await.map_err(WorktreeError::Io)?;
    let upload_result = state.database.create_artifact_upload(ArtifactUploadInput {
        id: upload_id,
        project_id,
        task_id: request.task_id,
        kind: request.kind,
        mime_type: request.mime_type,
        expected_size_bytes: request.size_bytes as i64,
        expected_sha256: request.sha256,
        path: relative_path,
    });
    let upload = match upload_result {
        Ok(upload) => upload,
        Err(error) => {
            let _ = tokio::fs::remove_file(&path).await;
            return Err(error.into());
        }
    };
    Ok((StatusCode::CREATED, Json(artifact_upload_response(&upload))))
}

pub(crate) async fn get_artifact_upload(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(upload_id): Path<ArtifactUploadId>,
) -> Result<Json<ArtifactUploadResponse>, ApiError> {
    authenticate(&headers, &state, "file:write")?;
    let upload = state.database.get_artifact_upload(upload_id)?;
    Ok(Json(artifact_upload_response(&upload)))
}

pub(crate) async fn upload_artifact_chunk(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(upload_id): Path<ArtifactUploadId>,
    body: Body,
) -> Result<Json<ArtifactUploadResponse>, ApiError> {
    authenticate(&headers, &state, "file:write")?;
    let (start, end, total) = parse_content_range(&headers)?;
    let _guard = state.artifact_upload_lock.lock().await;
    let upload = state.database.get_artifact_upload(upload_id)?;
    if upload.expected_size_bytes != total {
        return Err(ApiError::Conflict(
            "Content-Range total does not match the upload".to_string(),
        ));
    }
    if upload.received_bytes != start {
        return Err(ApiError::Conflict(format!(
            "upload offset is {}, received range starts at {}",
            upload.received_bytes, start
        )));
    }
    let project = state.database.get_project(upload.project_id)?;
    ensure_artifact_root_is_external(&state.artifact_root, &project.root_path).await?;
    let (path, _) =
        resolve_project_path(&state.artifact_root.to_string_lossy(), &upload.path, false).await?;
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .await
        .map_err(WorktreeError::Io)?;
    file.seek(std::io::SeekFrom::Start(start as u64))
        .await
        .map_err(WorktreeError::Io)?;
    let expected_length = end - start + 1;
    let mut written = 0_i64;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk
            .map_err(|error| ApiError::BadRequest(format!("upload stream failed: {error}")))?;
        if written + chunk.len() as i64 > expected_length {
            return Err(ApiError::BadRequest(
                "upload body is longer than Content-Range".to_string(),
            ));
        }
        file.write_all(&chunk).await.map_err(WorktreeError::Io)?;
        written += chunk.len() as i64;
    }
    if written != expected_length {
        return Err(ApiError::BadRequest(
            "upload body is shorter than Content-Range".to_string(),
        ));
    }
    file.sync_all().await.map_err(WorktreeError::Io)?;
    let upload =
        state
            .database
            .update_artifact_upload_received(upload_id, start, start + written)?;
    Ok(Json(artifact_upload_response(&upload)))
}

pub(crate) async fn complete_artifact_upload(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(upload_id): Path<ArtifactUploadId>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "file:write")?;
    let _guard = state.artifact_upload_lock.lock().await;
    let upload = state.database.get_artifact_upload(upload_id)?;
    if upload.received_bytes != upload.expected_size_bytes {
        return Err(ApiError::Conflict("upload is incomplete".to_string()));
    }
    let project = state.database.get_project(upload.project_id)?;
    ensure_artifact_root_is_external(&state.artifact_root, &project.root_path).await?;
    let (source, _) =
        resolve_project_path(&state.artifact_root.to_string_lossy(), &upload.path, false).await?;
    let metadata = tokio::fs::metadata(&source)
        .await
        .map_err(WorktreeError::Io)?;
    if metadata.len() != upload.expected_size_bytes as u64 {
        return Err(ApiError::Conflict(
            "staged upload size does not match the declared size".to_string(),
        ));
    }
    let mut reader = BufReader::new(
        tokio::fs::File::open(&source)
            .await
            .map_err(WorktreeError::Io)?,
    );
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let count = reader.read(&mut buffer).await.map_err(WorktreeError::Io)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let sha256 = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    if let Some(expected) = upload.expected_sha256.as_deref() {
        if expected != sha256 {
            return Err(ApiError::Conflict(
                "uploaded content hash does not match the declared hash".to_string(),
            ));
        }
    }
    let (directory, relative_prefix) =
        artifact_storage_directory_with_root(upload.project_id, &state.artifact_root).await?;
    let artifact_name = format!("artifact-{}", Uuid::new_v4());
    let target = directory.join(&artifact_name);
    tokio::fs::rename(&source, &target)
        .await
        .map_err(WorktreeError::Io)?;
    let artifact_path = relative_prefix
        .join(&artifact_name)
        .to_string_lossy()
        .to_string();
    let artifact_result = state.database.create_artifact(ArtifactInput {
        project_id: upload.project_id,
        task_id: upload.task_id,
        kind: upload.kind.clone(),
        path: artifact_path,
        sha256: Some(sha256),
        mime_type: upload.mime_type.clone(),
        size_bytes: upload.expected_size_bytes,
    });
    let artifact = match artifact_result {
        Ok(artifact) => artifact,
        Err(error) => {
            let _ = tokio::fs::rename(&target, &source).await;
            return Err(error.into());
        }
    };
    state
        .database
        .complete_artifact_upload(upload_id, artifact.id)?;
    Ok(Json(json!({ "artifact": artifact })))
}

pub(crate) async fn abort_artifact_upload(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(upload_id): Path<ArtifactUploadId>,
) -> Result<StatusCode, ApiError> {
    authenticate(&headers, &state, "file:write")?;
    let _guard = state.artifact_upload_lock.lock().await;
    let upload = state.database.get_artifact_upload(upload_id)?;
    let (path, _) =
        resolve_project_path(&state.artifact_root.to_string_lossy(), &upload.path, false).await?;
    state.database.delete_artifact_upload(upload_id)?;
    let _ = tokio::fs::remove_file(path).await;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn download_artifact(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(artifact_id): Path<Uuid>,
) -> Result<Response, ApiError> {
    authenticate(&headers, &state, "file:read")?;
    let artifact = state.database.get_artifact(artifact_id)?;
    let project = state.database.get_project(artifact.project_id)?;
    ensure_artifact_root_is_external(&state.artifact_root, &project.root_path).await?;
    let path = resolve_artifact_path(&state, &artifact.path).await?;
    if !tokio::fs::metadata(&path)
        .await
        .map_err(WorktreeError::Io)?
        .is_file()
    {
        return Err(ApiError::BadRequest(
            "artifact path is not a regular file".to_string(),
        ));
    }
    let bytes = tokio::fs::read(&path).await.map_err(WorktreeError::Io)?;
    if bytes.len() > MAX_ARTIFACT_BYTES {
        return Err(ApiError::BadRequest(
            "artifact exceeds the 32 MiB limit".to_string(),
        ));
    }
    let mut response = Response::builder().status(StatusCode::OK);
    if let Some(mime_type) = artifact.mime_type.as_deref() {
        response = response.header("content-type", mime_type);
    }
    response
        .header("content-length", bytes.len())
        .body(Body::from(bytes))
        .map_err(|error| ApiError::BadRequest(format!("artifact response failed: {error}")))
}

pub(crate) async fn delete_artifact(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(artifact_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    authenticate(&headers, &state, "file:write")?;
    let artifact = state.database.get_artifact(artifact_id)?;
    let project = state.database.get_project(artifact.project_id)?;
    ensure_artifact_root_is_external(&state.artifact_root, &project.root_path).await?;
    let path = resolve_artifact_path(&state, &artifact.path).await?;
    match tokio::fs::remove_file(&path).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(ApiError::Worktree(WorktreeError::Io(error))),
    }
    state.database.delete_artifact(artifact_id)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn import_artifact(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(artifact_id): Path<Uuid>,
    Json(request): Json<ArtifactImportRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "file:write")?;
    let artifact = state.database.get_artifact(artifact_id)?;
    let project = state.database.get_project(artifact.project_id)?;
    ensure_artifact_root_is_external(&state.artifact_root, &project.root_path).await?;
    let source = resolve_artifact_path(&state, &artifact.path).await?;
    if !tokio::fs::metadata(&source)
        .await
        .map_err(WorktreeError::Io)?
        .is_file()
    {
        return Err(ApiError::BadRequest(
            "artifact path is not a regular file".to_string(),
        ));
    }
    let bytes = tokio::fs::read(&source).await.map_err(WorktreeError::Io)?;
    if bytes.len() > MAX_ARTIFACT_BYTES {
        return Err(ApiError::BadRequest(
            "artifact exceeds the 32 MiB limit".to_string(),
        ));
    }
    ensure_project_parent(&project.root_path, &request.relative_path).await?;
    let (target, relative_path) =
        resolve_project_path(&project.root_path, &request.relative_path, true).await?;
    match tokio::fs::metadata(&target).await {
        Ok(metadata) if !metadata.is_file() => {
            return Err(ApiError::BadRequest(
                "target path is not a regular file".to_string(),
            ));
        }
        Ok(_) if !request.overwrite => {
            return Err(ApiError::Conflict("target file already exists".to_string()));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(ApiError::Worktree(WorktreeError::Io(error))),
    }
    atomic_write_file(&target, &bytes).await?;
    let sha256 = sha256_hex(&bytes);
    state
        .database
        .record_artifact_imported(artifact_id, artifact.project_id, &relative_path)?;
    state.database.record_file_changed(
        artifact.project_id,
        &relative_path,
        &sha256,
        bytes.len() as u64,
    )?;
    Ok(Json(json!({
        "artifact": artifact,
        "path": relative_path,
        "sha256": sha256,
        "size_bytes": bytes.len(),
    })))
}
