use super::*;

pub(crate) const MAX_WORKTREE_DIFF_BYTES: usize = 256 * 1024;

pub(crate) async fn update_project_worktree_root(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<UpdateProjectWorktreeRootRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:write")?;
    let worktree_root = request
        .worktree_root
        .as_deref()
        .map(canonical_worktree_root)
        .transpose()?;
    let project = state.database.update_project_worktree_root(
        project_id,
        request.expected_version,
        worktree_root,
    )?;
    Ok(Json(json!({ "project": project })))
}

/// Validate and canonicalize a configured worktree root without following a
/// symbolic link. Missing leaf directories are accepted and are created by
/// the worktree service when the first worktree is provisioned.
pub(crate) fn canonical_worktree_root(raw: &str) -> Result<String, ApiError> {
    if raw.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "worktree_root must not contain control characters".to_string(),
        ));
    }
    let path = FsPath::new(raw);
    if !path.is_absolute() {
        return Err(ApiError::BadRequest(
            "worktree_root must be an absolute path".to_string(),
        ));
    }
    let path = lexical_normalize_absolute(path).ok_or_else(|| {
        ApiError::BadRequest("worktree_root contains an invalid path".to_string())
    })?;
    if is_filesystem_root(&path) {
        return Err(ApiError::BadRequest(
            "worktree_root must not be a filesystem root".to_string(),
        ));
    }

    reject_symlink_ancestors(&path)?;
    let mut existing = path.clone();
    let mut missing = Vec::new();
    loop {
        match std::fs::symlink_metadata(&existing) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                    return Err(ApiError::BadRequest(
                        "worktree_root must resolve to a directory".to_string(),
                    ));
                }
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let name = existing.file_name().ok_or_else(|| {
                    ApiError::BadRequest("worktree_root must resolve to a directory".to_string())
                })?;
                missing.push(name.to_os_string());
                existing.pop();
            }
            Err(_) => {
                return Err(ApiError::BadRequest(
                    "worktree_root cannot be inspected".to_string(),
                ));
            }
        }
    }
    let canonical_existing = std::fs::canonicalize(&existing)
        .map_err(|_| ApiError::BadRequest("worktree_root cannot be canonicalized".to_string()))?;
    let mut canonical = canonical_existing;
    for component in missing.iter().rev() {
        canonical.push(component);
    }

    if let Some(allowed_roots) = std::env::var_os("AGENTD_ALLOWED_WORKTREE_ROOTS") {
        let allowed = std::env::split_paths(&allowed_roots)
            .map(|root| canonical_worktree_root_without_allowlist(&root))
            .collect::<Result<Vec<_>, _>>()?;
        if !allowed.iter().any(|root| canonical.starts_with(root)) {
            return Err(ApiError::BadRequest(
                "worktree_root is outside the host allowed paths".to_string(),
            ));
        }
    }
    Ok(canonical.to_string_lossy().into_owned())
}

fn canonical_worktree_root_without_allowlist(path: &FsPath) -> Result<PathBuf, ApiError> {
    if !path.is_absolute() {
        return Err(ApiError::BadRequest(
            "host allowed worktree roots must be absolute paths".to_string(),
        ));
    }
    let path = lexical_normalize_absolute(path)
        .ok_or_else(|| ApiError::BadRequest("host allowed worktree root is invalid".to_string()))?;
    if is_filesystem_root(&path) {
        return Err(ApiError::BadRequest(
            "host allowed worktree root must not be a filesystem root".to_string(),
        ));
    }
    reject_symlink_ancestors(&path)?;
    let mut existing = path.clone();
    let mut missing = Vec::new();
    loop {
        match std::fs::symlink_metadata(&existing) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                return Err(ApiError::BadRequest(
                    "host allowed worktree root must resolve to a directory".to_string(),
                ));
            }
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let name = existing.file_name().ok_or_else(|| {
                    ApiError::BadRequest("host allowed worktree root is invalid".to_string())
                })?;
                missing.push(name.to_os_string());
                existing.pop();
            }
            Err(_) => {
                return Err(ApiError::BadRequest(
                    "host allowed worktree root cannot be inspected".to_string(),
                ));
            }
        }
    }
    let mut canonical = std::fs::canonicalize(&existing).map_err(|_| {
        ApiError::BadRequest("host allowed worktree root cannot be canonicalized".to_string())
    })?;
    for component in missing.iter().rev() {
        canonical.push(component);
    }
    Ok(canonical)
}

fn reject_symlink_ancestors(path: &FsPath) -> Result<(), ApiError> {
    let mut current = path.to_path_buf();
    loop {
        if let Ok(metadata) = std::fs::symlink_metadata(&current) {
            if metadata.file_type().is_symlink() {
                return Err(ApiError::BadRequest(
                    "worktree_root must not traverse a symbolic link".to_string(),
                ));
            }
        }
        let Some(parent) = current.parent() else {
            break;
        };
        if parent == current {
            break;
        }
        current = parent.to_path_buf();
    }
    Ok(())
}

fn lexical_normalize_absolute(path: &FsPath) -> Option<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Some(normalized)
}

fn is_filesystem_root(path: &FsPath) -> bool {
    path.parent().is_none()
        || path
            .components()
            .all(|component| matches!(component, Component::Prefix(_) | Component::RootDir))
}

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
    let allowed_root = match project.worktree_root.as_deref() {
        Some(configured) => PathBuf::from(canonical_worktree_root(configured)?),
        None => project_root
            .parent()
            .unwrap_or_else(|| FsPath::new("."))
            .join(".agentd-worktrees")
            .join(project.id.to_string()),
    };
    let default_path = allowed_root.join(&task_fragment);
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
    let operation = state.database.create_or_get_operation_scoped(
        request.request_id,
        "worktree.create",
        serde_json::json!({"worktree_id": worktree_id, "project_id": project_id}),
        Some(project_id),
        request.task_id,
        None,
    )?;
    if matches!(operation.status, agentd_storage::OperationStatus::Succeeded) {
        return Ok((
            StatusCode::OK,
            Json(json!({"operation_id": operation.id, "status": operation.status})),
        ));
    }
    let operation = state
        .database
        .claim_operation(operation.id, operation.version)?;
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
            state.database.succeed_operation(
                operation.id,
                operation.version,
                record.id.to_string(),
            )?;
            Ok((
                StatusCode::CREATED,
                Json(json!({ "worktree": worktree, "operation_id": operation.id })),
            ))
        }
        Err(error) => {
            let _ = state.database.update_worktree_status(
                record.id,
                record.version,
                WorktreeStatus::RetainedWithError,
            );
            let _ = state.database.fail_operation(
                operation.id,
                operation.version,
                "worktree_create_failed",
            );
            Err(ApiError::Worktree(error))
        }
    }
}

pub(crate) async fn schedule_and_provision(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<ScheduleProvisionRequest>,
) -> Result<Json<ScheduleResult>, ApiError> {
    // Scheduling changes both project-owned and task-owned state. Require both
    // scopes instead of accepting either one as sufficient.
    authenticate(&headers, &state, "task:write")?;
    authenticate(&headers, &state, "project:write")?;
    let project = state.database.get_project(project_id)?;
    if request
        .base_branch
        .as_deref()
        .is_some_and(|branch| branch.trim().is_empty() || branch.starts_with('-'))
    {
        return Err(ApiError::BadRequest(
            "base_branch must be a non-empty Git ref".to_string(),
        ));
    }
    let mut result = CoordinatorScheduler::new(state.database.clone())
        .schedule_project(project_id, request.coordinator_bot_id)
        .map_err(map_scheduler_error)?;
    if !request.auto_create_worktree || result.dispatched.is_empty() {
        return Ok(Json(result));
    }

    let project_root = match state
        .worktrees
        .validate_repository(&project.root_path)
        .await
    {
        Ok(path) => path,
        Err(_) => {
            for dispatch in &mut result.dispatched {
                dispatch.worktree_error = Some("project root is not a valid Git repository".into());
            }
            return Ok(Json(result));
        }
    };
    let allowed_root = match project.worktree_root.as_deref() {
        Some(configured) => match canonical_worktree_root(configured) {
            Ok(path) => PathBuf::from(path),
            Err(error) => {
                for dispatch in &mut result.dispatched {
                    dispatch.worktree_error = Some(public_worktree_root_error(&error));
                }
                return Ok(Json(result));
            }
        },
        None => project_root
            .parent()
            .unwrap_or_else(|| FsPath::new("."))
            .join(".agentd-worktrees")
            .join(project.id.to_string()),
    };
    if let Err(error) = tokio::fs::create_dir_all(&allowed_root).await {
        let diagnostic = public_worktree_error(&WorktreeError::Io(error));
        for dispatch in &mut result.dispatched {
            dispatch.worktree_error = Some(diagnostic.clone());
        }
        return Ok(Json(result));
    }
    let canonical_allowed_root = match tokio::fs::canonicalize(&allowed_root).await {
        Ok(path) => match state.worktrees.candidate_path(&project_root, path) {
            Ok(path) if path == allowed_root => path,
            Ok(_) => {
                for dispatch in &mut result.dispatched {
                    dispatch.worktree_error =
                        Some("managed worktree root traverses a symlink".into());
                }
                return Ok(Json(result));
            }
            Err(_) => {
                for dispatch in &mut result.dispatched {
                    dispatch.worktree_error =
                        Some("managed worktree root traverses a symlink".into());
                }
                return Ok(Json(result));
            }
        },
        Err(error) => {
            let diagnostic = public_worktree_error(&WorktreeError::Io(error));
            for dispatch in &mut result.dispatched {
                dispatch.worktree_error = Some(diagnostic.clone());
            }
            return Ok(Json(result));
        }
    };

    let project_slug = slug_component(&project.name);
    for dispatch in &mut result.dispatched {
        let task_id = dispatch.task.id;
        let active_worktree =
            state
                .database
                .list_worktrees(project_id)?
                .into_iter()
                .find(|worktree| {
                    worktree.task_id == Some(task_id)
                        && matches!(
                            worktree.status,
                            WorktreeStatus::Ready
                                | WorktreeStatus::Active
                                | WorktreeStatus::Review
                                | WorktreeStatus::Retained
                        )
                });
        if let Some(worktree) = active_worktree {
            match state.database.bind_run_worktree(
                dispatch.run.id,
                dispatch.run.version,
                worktree.path,
            ) {
                Ok(run) => dispatch.run = run,
                Err(error) => dispatch.worktree_error = Some(public_storage_worktree_error(&error)),
            }
            continue;
        }
        let short_task_id = task_id.simple().to_string()[..8].to_string();
        let task_slug = slug_component(&dispatch.task.title);
        let fragment = format!("{short_task_id}-{task_slug}");
        let branch = format!("agentd/{project_slug}/{fragment}");
        let path = canonical_allowed_root.join(&fragment);
        let path = match state
            .worktrees
            .resolve_path(&project.root_path, &path)
            .await
        {
            Ok(path) if path.starts_with(&canonical_allowed_root) => path,
            Ok(_) => {
                dispatch.worktree_error =
                    Some("managed worktree path is outside the project root".into());
                continue;
            }
            Err(error) => {
                dispatch.worktree_error = Some(public_worktree_error(&error));
                continue;
            }
        };
        let record = match state.database.create_worktree_record(
            project_id,
            Some(task_id),
            path.to_string_lossy().to_string(),
            branch.clone(),
            WorktreeStatus::Provisioning,
        ) {
            Ok(record) => record,
            Err(error) => {
                dispatch.worktree_error = Some(public_storage_worktree_error(&error));
                continue;
            }
        };
        match state
            .worktrees
            .create(
                &project.root_path,
                &path,
                &branch,
                request.base_branch.as_deref(),
            )
            .await
        {
            Ok(_) => match state.database.update_worktree_status(
                record.id,
                record.version,
                WorktreeStatus::Ready,
            ) {
                Ok(_) => match state.database.bind_run_worktree(
                    dispatch.run.id,
                    dispatch.run.version,
                    path.to_string_lossy().to_string(),
                ) {
                    Ok(run) => dispatch.run = run,
                    Err(error) => {
                        dispatch.worktree_error = Some(public_storage_worktree_error(&error))
                    }
                },
                Err(error) => dispatch.worktree_error = Some(public_storage_worktree_error(&error)),
            },
            Err(error) => {
                let _ = state.database.update_worktree_status(
                    record.id,
                    record.version,
                    WorktreeStatus::RetainedWithError,
                );
                dispatch.worktree_error = Some(public_worktree_error(&error));
            }
        }
    }
    Ok(Json(result))
}

fn map_scheduler_error(error: agentd_orchestration::OrchestrationError) -> ApiError {
    match error {
        agentd_orchestration::OrchestrationError::Storage(error) => ApiError::Storage(error),
        agentd_orchestration::OrchestrationError::NotCoordinator => {
            ApiError::BadRequest("bot is not a coordinator".to_string())
        }
        agentd_orchestration::OrchestrationError::CoordinatorProjectMismatch => {
            ApiError::BadRequest("coordinator bot does not belong to project".to_string())
        }
    }
}

fn slug_component(value: &str) -> String {
    let mut slug = String::new();
    let mut previous_separator = false;
    for character in value.chars().flat_map(char::to_lowercase) {
        if character.is_ascii_alphanumeric() {
            slug.push(character);
            previous_separator = false;
        } else if !previous_separator {
            slug.push('-');
            previous_separator = true;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "task".to_string()
    } else {
        slug.chars().take(48).collect()
    }
}

fn public_storage_worktree_error(error: &StorageError) -> String {
    match error {
        StorageError::VersionConflict { .. } => "run changed while provisioning worktree".into(),
        StorageError::AlreadyExists { .. } => "managed worktree already exists".into(),
        _ => "unable to persist managed worktree".into(),
    }
}

fn public_worktree_error(error: &WorktreeError) -> String {
    match error {
        WorktreeError::ProjectRootMissing(_) => "project root is not a valid Git repository".into(),
        WorktreeError::WorktreeEqualsProjectRoot
        | WorktreeError::WorktreeParentMissing(_)
        | WorktreeError::GitCommand(_) => "Git worktree creation failed".into(),
        WorktreeError::Io(_) => "managed worktree filesystem operation failed".into(),
        _ => "managed worktree creation failed".into(),
    }
}

fn public_worktree_root_error(error: &ApiError) -> String {
    match error {
        ApiError::BadRequest(_) => "configured worktree root failed host path checks".into(),
        _ => "configured worktree root is unavailable".into(),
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
    let operation = state.database.create_or_get_operation_scoped(
        request.request_id,
        "git.push",
        serde_json::json!({"project_id": project_id}),
        Some(project_id),
        None,
        None,
    )?;
    if matches!(operation.status, agentd_storage::OperationStatus::Succeeded) {
        return Ok(Json(
            json!({"operation_id": operation.id, "status": operation.status}),
        ));
    }
    let operation = state
        .database
        .claim_operation(operation.id, operation.version)?;
    let result = match state
        .worktrees
        .push_with_retry_options(
            &project.root_path,
            &request.remote,
            request.branch.as_deref(),
            request.retries,
            request.allow_protected_branch,
        )
        .await
    {
        Ok(result) => result,
        Err(error) => {
            let _ =
                state
                    .database
                    .fail_operation(operation.id, operation.version, "git_push_failed");
            return Err(ApiError::Worktree(error));
        }
    };
    state
        .database
        .succeed_operation(operation.id, operation.version, result.commit.clone())?;
    Ok(Json(json!({
        "project_id": project_id,
        "operation_id": operation.id,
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
