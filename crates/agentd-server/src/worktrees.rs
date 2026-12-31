use super::*;

pub(crate) const MAX_WORKTREE_DIFF_BYTES: usize = 256 * 1024;

pub(crate) async fn list_worktrees(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    Ok(Json(json!({
        "worktrees": state.database.list_worktrees(project_id)?
    })))
}

pub(crate) async fn create_worktree(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<CreateWorktreeRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "project:write")?;
    let project = state.database.get_project(project_id)?;
    if let Some(task_id) = request.task_id {
        let task = state.database.get_task(task_id)?;
        if task.project_id != project_id {
            return Err(ApiError::BadRequest(
                "task must belong to the project".to_string(),
            ));
        }
    }
    let worktree_id = Uuid::new_v4();
    let task_fragment = request
        .task_id
        .map(|task_id| task_id.to_string())
        .unwrap_or_else(|| worktree_id.to_string());
    let project_root = state
        .worktrees
        .validate_repository(&project.root_path)
        .await?;
    let allowed_root = project_root
        .parent()
        .unwrap_or_else(|| FsPath::new("."))
        .join(".agentd-worktrees")
        .join(project.id.to_string());
    let default_path = project_root
        .parent()
        .unwrap_or_else(|| FsPath::new("."))
        .join(".agentd-worktrees")
        .join(project.id.to_string())
        .join(&task_fragment);
    let requested_path = match request.path.map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        Some(path) => allowed_root.join(path),
        None => default_path,
    };
    let candidate = state
        .worktrees
        .candidate_path(&project_root, &requested_path)?;
    if candidate == allowed_root || !candidate.starts_with(&allowed_root) {
        return Err(ApiError::BadRequest(
            "worktree path must be inside the project worktree root".to_string(),
        ));
    }
    tokio::fs::create_dir_all(&allowed_root)
        .await
        .map_err(WorktreeError::Io)?;
    let canonical_allowed_root = tokio::fs::canonicalize(&allowed_root)
        .await
        .map_err(WorktreeError::Io)?;
    if canonical_allowed_root != allowed_root {
        return Err(ApiError::BadRequest(
            "project worktree root must not traverse a symlink".to_string(),
        ));
    }
    let allowed_root = canonical_allowed_root;
    let path = state
        .worktrees
        .resolve_path(&project.root_path, &requested_path)
        .await?;
    if !path.starts_with(&allowed_root) {
        return Err(ApiError::BadRequest(
            "worktree path must be inside the project worktree root".to_string(),
        ));
    }
    let branch = request
        .branch
        .unwrap_or_else(|| format!("agentd/{}/{}", project.id, task_fragment));
    let record = state.database.create_worktree_record(
        project_id,
        request.task_id,
        path.to_string_lossy().to_string(),
        branch.clone(),
        WorktreeStatus::Provisioning,
    )?;
    let created = state
        .worktrees
        .create(
            &project.root_path,
            &path,
            &branch,
            request.base_ref.as_deref(),
        )
        .await;
    match created {
        Ok(_) => {
            let worktree = state.database.update_worktree_status(
                record.id,
                record.version,
                WorktreeStatus::Ready,
            )?;
            Ok((StatusCode::CREATED, Json(json!({ "worktree": worktree }))))
        }
        Err(error) => {
            let _ = state.database.update_worktree_status(
                record.id,
                record.version,
                WorktreeStatus::RetainedWithError,
            );
            Err(ApiError::Worktree(error))
        }
    }
}

pub(crate) async fn push_project(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<PushProjectRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:write")?;
    if request.remote.trim().is_empty() {
        return Err(ApiError::BadRequest("remote is required".to_string()));
    }
    if request.retries > 5 {
        return Err(ApiError::BadRequest(
            "retries must be at most 5".to_string(),
        ));
    }
    let project = state.database.get_project(project_id)?;
    let result = state
        .worktrees
        .push_with_retry_options(
            &project.root_path,
            &request.remote,
            request.branch.as_deref(),
            request.retries,
            request.allow_protected_branch,
        )
        .await?;
    Ok(Json(json!({
        "project_id": project_id,
        "remote": result.remote,
        "branch": result.branch,
        "commit": result.commit,
    })))
}

pub(crate) async fn merge_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<TaskId>,
    Json(request): Json<MergeTaskRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:write")?;
    let task = state.database.get_task(task_id)?;
    if task.version != request.expected_version {
        return Err(ApiError::Storage(StorageError::VersionConflict {
            kind: "task",
            id: task_id.to_string(),
            expected: request.expected_version,
            actual: task.version,
        }));
    }
    if !matches!(
        task.delivery_status,
        DeliveryStatus::Approved | DeliveryStatus::MergeFailed
    ) {
        return Err(ApiError::BadRequest(
            "task delivery must be approved before merge".to_string(),
        ));
    }
    let worktree = state.database.get_worktree(request.worktree_id)?;
    if worktree.project_id != task.project_id || worktree.task_id != Some(task.id) {
        return Err(ApiError::BadRequest(
            "worktree must belong to the task project and task".to_string(),
        ));
    }
    if !matches!(
        worktree.status,
        WorktreeStatus::Review | WorktreeStatus::Retained
    ) {
        return Err(ApiError::BadRequest(
            "worktree is not ready for delivery".to_string(),
        ));
    }
    if state.database.has_active_run_for_worktree(&worktree.path)? {
        return Err(ApiError::BadRequest(
            "worktree has an active run".to_string(),
        ));
    }
    let project = state.database.get_project(task.project_id)?;
    let merging =
        state
            .database
            .transition_delivery(task.id, task.version, DeliveryStatus::Merging)?;
    match state
        .worktrees
        .merge_with_options(
            &project.root_path,
            &worktree.path,
            &worktree.branch,
            request.allow_protected_branch,
        )
        .await
    {
        Ok(result) => {
            let merged = state.database.transition_delivery(
                task.id,
                merging.version,
                DeliveryStatus::Merged,
            )?;
            Ok(Json(json!({
                "task": merged,
                "merge": {
                    "source_branch": result.source_branch,
                    "target_branch": result.target_branch,
                    "commit": result.commit,
                }
            })))
        }
        Err(error) => {
            if let Err(recovery_error) =
                recover_merge_failure(&state.database, task.id, merging.version)
            {
                return Err(ApiError::Storage(recovery_error));
            }
            Err(ApiError::Worktree(error))
        }
    }
}

pub(crate) fn recover_merge_failure(
    database: &Database,
    task_id: TaskId,
    merging_version: i64,
) -> Result<(), StorageError> {
    match database.transition_delivery(task_id, merging_version, DeliveryStatus::MergeFailed) {
        Ok(_) => Ok(()),
        Err(StorageError::VersionConflict { .. }) => {
            let latest = database.get_task(task_id)?;
            match latest.delivery_status {
                DeliveryStatus::MergeFailed | DeliveryStatus::Merged => Ok(()),
                DeliveryStatus::Merging => database
                    .transition_delivery(task_id, latest.version, DeliveryStatus::MergeFailed)
                    .map(|_| ()),
                _ => Err(StorageError::InvalidDeliveryTransition {
                    from: latest.delivery_status,
                    to: DeliveryStatus::MergeFailed,
                }),
            }
        }
        Err(error) => Err(error),
    }
}

pub(crate) async fn remove_worktree(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(worktree_id): Path<WorktreeId>,
    Json(request): Json<RemoveWorktreeRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:write")?;
    let worktree = state.database.get_worktree(worktree_id)?;
    if worktree.version != request.expected_version {
        return Err(ApiError::Storage(StorageError::VersionConflict {
            kind: "worktree",
            id: worktree_id.to_string(),
            expected: request.expected_version,
            actual: worktree.version,
        }));
    }
    if worktree.status == WorktreeStatus::Removed {
        return Ok(Json(json!({ "worktree": worktree })));
    }
    if matches!(
        worktree.status,
        WorktreeStatus::Provisioning | WorktreeStatus::Removing
    ) {
        return Err(ApiError::BadRequest(
            "worktree is not ready for removal".to_string(),
        ));
    }
    if state.database.has_active_run_for_worktree(&worktree.path)? {
        return Err(ApiError::BadRequest(
            "worktree has an active run".to_string(),
        ));
    }
    let project = state.database.get_project(worktree.project_id)?;
    let removing = state.database.update_worktree_status(
        worktree_id,
        worktree.version,
        WorktreeStatus::Removing,
    )?;
    match state
        .worktrees
        .remove(&project.root_path, &worktree.path, request.force)
        .await
    {
        Ok(()) => {
            let removed = state.database.update_worktree_status(
                worktree_id,
                removing.version,
                WorktreeStatus::Removed,
            )?;
            Ok(Json(json!({ "worktree": removed })))
        }
        Err(error) => {
            let _ = state.database.update_worktree_status(
                worktree_id,
                removing.version,
                WorktreeStatus::RetainedWithError,
            );
            Err(ApiError::Worktree(error))
        }
    }
}

pub(crate) async fn worktree_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(worktree_id): Path<WorktreeId>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    let worktree = state.database.get_worktree(worktree_id)?;
    if worktree.status == WorktreeStatus::Removed {
        return Ok(Json(json!({ "worktree": worktree, "git": null })));
    }
    let status = state.worktrees.status(&worktree.path).await?;
    Ok(Json(json!({
        "worktree": worktree,
        "git": {
            "path": status.path,
            "branch": status.branch,
            "dirty": status.dirty
        }
    })))
}

pub(crate) async fn worktree_diff(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(worktree_id): Path<WorktreeId>,
    Query(query): Query<WorktreeDiffQuery>,
) -> Result<Json<WorktreeDiffResponse>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    let worktree = state.database.get_worktree(worktree_id)?;
    if worktree.status == WorktreeStatus::Removed {
        return Err(ApiError::BadRequest(
            "worktree has been removed".to_string(),
        ));
    }
    let max_bytes = query
        .max_bytes
        .unwrap_or(MAX_WORKTREE_DIFF_BYTES)
        .min(MAX_WORKTREE_DIFF_BYTES);
    Ok(Json(
        build_worktree_diff_response(&state, &worktree, max_bytes).await?,
    ))
}

pub(crate) async fn build_worktree_diff_response(
    state: &AppState,
    worktree: &agentd_domain::Worktree,
    max_bytes: usize,
) -> Result<WorktreeDiffResponse, ApiError> {
    let diff = state
        .worktrees
        .diff(&worktree.path)
        .await
        .map_err(|_| ApiError::BadRequest("unable to read worktree diff".to_string()))?;
    let mut patch = diff.patch;
    let truncated = diff.truncated || patch.len() > max_bytes;
    if patch.len() > max_bytes {
        let mut boundary = max_bytes;
        while boundary > 0 && !patch.is_char_boundary(boundary) {
            boundary -= 1;
        }
        patch.truncate(boundary);
    }
    let bytes = patch.len();
    let files = diff
        .files
        .into_iter()
        .map(|file| agentd_protocol::WorktreeDiffFileDto {
            path: file.path,
            status: file.status,
            insertions: file.insertions,
            deletions: file.deletions,
        })
        .collect();
    Ok(WorktreeDiffResponse {
        protocol: PROTOCOL_VERSION,
        worktree_id: worktree.id,
        project_id: worktree.project_id,
        task_id: worktree.task_id,
        branch: diff.branch,
        dirty: diff.dirty,
        files,
        patch,
        bytes,
        max_bytes,
        truncated,
    })
}
