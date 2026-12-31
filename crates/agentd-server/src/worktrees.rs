use super::*;

pub(crate) const MAX_WORKTREE_DIFF_BYTES: usize = 256 * 1024;

#[derive(Debug, Deserialize)]
struct WorktreeOperationIntent {
    project_id: ProjectId,
    path: String,
    #[serde(default)]
    run_id: Option<RunId>,
}

fn worktree_operation_intent(
    project_id: ProjectId,
    task_id: Option<TaskId>,
    path: &FsPath,
    branch: &str,
    base_ref: Option<&str>,
    run_id: Option<RunId>,
) -> serde_json::Value {
    json!({
        "project_id": project_id,
        "task_id": task_id,
        "path": path.to_string_lossy(),
        "branch": branch,
        "base_ref": base_ref,
        "run_id": run_id,
    })
}

fn operation_worktree(
    database: &Database,
    operation: &agentd_storage::OperationRecord,
) -> Result<Option<agentd_domain::Worktree>, ApiError> {
    let Some(external_ref) = operation.external_ref.as_deref() else {
        return Ok(None);
    };
    let Ok(worktree_id) = external_ref.parse::<WorktreeId>() else {
        return Ok(None);
    };
    match database.get_worktree(worktree_id) {
        Ok(worktree) => Ok(Some(worktree)),
        Err(StorageError::NotFound { .. }) => Ok(None),
        Err(error) => Err(public_storage_error(error)),
    }
}

fn worktree_operation_response(
    operation: &agentd_storage::OperationRecord,
    worktree: Option<agentd_domain::Worktree>,
) -> serde_json::Value {
    let mut response = operation_status_response(operation, true);
    if let Some(worktree) = worktree {
        response["worktree"] = json!(worktree);
    }
    response
}

fn decode_worktree_operation_intent(
    operation: &agentd_storage::OperationRecord,
) -> Result<WorktreeOperationIntent, ApiError> {
    serde_json::from_str(&operation.intent_json)
        .map_err(|_| ApiError::BadRequest("invalid worktree operation intent".to_string()))
}

fn same_worktree_path(left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    let left = FsPath::new(left);
    let right = FsPath::new(right);
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn find_worktree_for_intent(
    database: &Database,
    intent: &WorktreeOperationIntent,
) -> Result<Option<agentd_domain::Worktree>, ApiError> {
    Ok(database
        .list_worktrees(intent.project_id)?
        .into_iter()
        .find(|worktree| same_worktree_path(&worktree.path, &intent.path)))
}

async fn reconcile_worktree_create_operation(
    state: &AppState,
    operation: &agentd_storage::OperationRecord,
) -> Result<Option<(agentd_domain::Worktree, agentd_storage::OperationRecord)>, ApiError> {
    if !matches!(
        operation.status,
        agentd_storage::OperationStatus::Running | agentd_storage::OperationStatus::NeedsReconcile
    ) {
        return Ok(None);
    }
    let intent = decode_worktree_operation_intent(operation)?;
    let Some(mut worktree) = find_worktree_for_intent(&state.database, &intent)? else {
        return Ok(None);
    };
    let side_effect_exists = match worktree.status {
        WorktreeStatus::Ready
        | WorktreeStatus::Active
        | WorktreeStatus::Review
        | WorktreeStatus::Retained => true,
        WorktreeStatus::Provisioning => state.worktrees.status(&worktree.path).await.is_ok(),
        WorktreeStatus::Removing | WorktreeStatus::Removed | WorktreeStatus::RetainedWithError => {
            false
        }
    };
    if !side_effect_exists {
        return Ok(None);
    }
    if worktree.status == WorktreeStatus::Provisioning {
        worktree = match state.database.update_worktree_status(
            worktree.id,
            worktree.version,
            WorktreeStatus::Ready,
        ) {
            Ok(worktree) => worktree,
            Err(StorageError::VersionConflict { .. }) => {
                state.database.get_worktree(worktree.id)?
            }
            Err(error) => return Err(public_storage_error(error)),
        };
    }
    if let Some(run_id) = intent.run_id {
        let run = state.database.get_run(run_id)?;
        if run.worktree_path.as_deref() != Some(worktree.path.as_str()) {
            match state
                .database
                .bind_run_worktree(run.id, run.version, worktree.path.clone())
            {
                Ok(_) => {}
                Err(StorageError::VersionConflict { .. })
                | Err(StorageError::InvalidIdentifier(_)) => return Ok(None),
                Err(error) => return Err(public_storage_error(error)),
            }
        }
    }
    let current = state
        .database
        .get_operation(operation.id)?
        .unwrap_or_else(|| operation.clone());
    let claimed = if current.status == agentd_storage::OperationStatus::NeedsReconcile {
        match state.database.claim_operation(current.id, current.version) {
            Ok(operation) => operation,
            Err(StorageError::VersionConflict { .. })
            | Err(StorageError::InvalidOperationTransition) => return Ok(None),
            Err(error) => return Err(public_storage_error(error)),
        }
    } else {
        current
    };
    if claimed.status != agentd_storage::OperationStatus::Running {
        return Ok(None);
    }
    let settled =
        match state
            .database
            .succeed_operation(claimed.id, claimed.version, worktree.id.to_string())
        {
            Ok(operation) => operation,
            Err(StorageError::VersionConflict { .. })
            | Err(StorageError::InvalidOperationTransition) => {
                return Ok(None);
            }
            Err(error) => return Err(public_storage_error(error)),
        };
    Ok(Some((worktree, settled)))
}

async fn reconcile_worktree_remove_operation(
    state: &AppState,
    operation: &agentd_storage::OperationRecord,
    worktree: agentd_domain::Worktree,
) -> Result<Option<(agentd_domain::Worktree, agentd_storage::OperationRecord)>, ApiError> {
    if !matches!(
        operation.status,
        agentd_storage::OperationStatus::Running | agentd_storage::OperationStatus::NeedsReconcile
    ) || worktree.status != WorktreeStatus::Removing
    {
        return Ok(None);
    }
    // A missing Git worktree after a crash means the external remove already
    // completed.  An existing worktree remains visibly Removing and is never
    // removed a second time by a duplicate request.
    match state.worktrees.status(&worktree.path).await {
        Ok(_) => return Ok(None),
        Err(_) if FsPath::new(&worktree.path).exists() => return Ok(None),
        Err(_) => {}
    }
    let removed = match state.database.update_worktree_status(
        worktree.id,
        worktree.version,
        WorktreeStatus::Removed,
    ) {
        Ok(worktree) => worktree,
        Err(StorageError::VersionConflict { .. }) => state.database.get_worktree(worktree.id)?,
        Err(error) => return Err(public_storage_error(error)),
    };
    let current = state
        .database
        .get_operation(operation.id)?
        .unwrap_or_else(|| operation.clone());
    let current = if current.status == agentd_storage::OperationStatus::NeedsReconcile {
        match state.database.claim_operation(current.id, current.version) {
            Ok(operation) => operation,
            Err(StorageError::VersionConflict { .. })
            | Err(StorageError::InvalidOperationTransition) => return Ok(None),
            Err(error) => return Err(public_storage_error(error)),
        }
    } else {
        current
    };
    let settled =
        match state
            .database
            .succeed_operation(current.id, current.version, worktree.id.to_string())
        {
            Ok(operation) => operation,
            Err(StorageError::VersionConflict { .. })
            | Err(StorageError::InvalidOperationTransition) => return Ok(None),
            Err(error) => return Err(public_storage_error(error)),
        };
    Ok(Some((removed, settled)))
}

fn hydrated_schedule_result(
    state: &AppState,
    summary: &agentd_orchestration::ScheduleSummary,
) -> Result<ScheduleResult, ApiError> {
    let mut result = ScheduleResult {
        project_id: summary.project_id,
        coordinator_bot_id: summary.coordinator_bot_id,
        dispatched: Vec::with_capacity(summary.dispatched.len()),
        blocked: summary.blocked.clone(),
    };
    for dispatch in &summary.dispatched {
        let task = state.database.get_task(dispatch.task_id)?;
        let run = state.database.get_run(dispatch.run_id)?;
        result
            .dispatched
            .push(agentd_orchestration::DispatchRecord {
                task,
                run,
                worktree_error: None,
            });
    }
    Ok(result)
}

fn schedule_result_response(
    result: ScheduleResult,
    operation: &agentd_storage::OperationRecord,
) -> Result<serde_json::Value, ApiError> {
    let mut response = serde_json::to_value(result).map_err(StorageError::from)?;
    response["operation_id"] = json!(operation.id);
    response["request_id"] = json!(operation.request_id);
    response["operation_status"] = json!(operation.status);
    Ok(response)
}

fn dispatch_operation_request_id(request_id: Uuid, task_id: TaskId, purpose: &str) -> Uuid {
    derived_request_id(
        request_id,
        &format!("worktree.{purpose}.{}", task_id.simple()),
    )
}

fn bind_run_worktree_with_operation(
    state: &AppState,
    request_id: Uuid,
    project_id: ProjectId,
    task_id: TaskId,
    run: &agentd_domain::BotRun,
    worktree: &agentd_domain::Worktree,
) -> Result<agentd_domain::BotRun, String> {
    let intent = worktree_operation_intent(
        project_id,
        Some(task_id),
        FsPath::new(&worktree.path),
        &worktree.branch,
        None,
        Some(run.id),
    );
    let operation = state
        .database
        .create_or_get_operation_scoped(
            request_id,
            "worktree.bind",
            intent.clone(),
            Some(project_id),
            Some(task_id),
            Some(run.id),
        )
        .map_err(|_| "unable to persist worktree bind operation".to_string())?;
    if serde_json::from_str::<serde_json::Value>(&operation.intent_json).ok()
        != Some(intent.clone())
    {
        return Err("worktree bind request ID is already used for another operation".to_string());
    }
    match operation.status {
        agentd_storage::OperationStatus::Succeeded => {
            return state
                .database
                .get_run(run.id)
                .map_err(|_| "worktree bind result is unavailable".to_string());
        }
        agentd_storage::OperationStatus::Failed => {
            return Err("worktree bind operation failed".to_string());
        }
        agentd_storage::OperationStatus::Running
        | agentd_storage::OperationStatus::NeedsReconcile => {
            if run.worktree_path.as_deref() == Some(worktree.path.as_str()) {
                let current = state
                    .database
                    .get_operation(operation.id)
                    .map_err(|_| "worktree bind operation is unavailable".to_string())?
                    .unwrap_or(operation.clone());
                let current = if current.status == agentd_storage::OperationStatus::NeedsReconcile {
                    state
                        .database
                        .claim_operation(current.id, current.version)
                        .map_err(|_| {
                            "worktree bind operation is awaiting reconciliation".to_string()
                        })?
                } else {
                    current
                };
                state
                    .database
                    .succeed_operation(current.id, current.version, worktree.path.clone())
                    .map_err(|_| {
                        "worktree bind operation is awaiting reconciliation".to_string()
                    })?;
                return state
                    .database
                    .get_run(run.id)
                    .map_err(|_| "worktree bind result is unavailable".to_string());
            }
            return Err("worktree bind is awaiting reconciliation".to_string());
        }
        agentd_storage::OperationStatus::Pending => {}
    }
    let claimed = state
        .database
        .claim_operation(operation.id, operation.version)
        .map_err(|_| "worktree bind operation is awaiting reconciliation".to_string())?;
    let bound = match state
        .database
        .bind_run_worktree(run.id, run.version, worktree.path.clone())
    {
        Ok(run) => run,
        Err(error) => {
            let _ = state.database.needs_reconcile_operation(
                claimed.id,
                claimed.version,
                "worktree_bind_failed",
            );
            return Err(public_storage_error(error).to_string());
        }
    };
    state
        .database
        .succeed_operation(claimed.id, claimed.version, worktree.path.clone())
        .map_err(|_| "worktree bind operation settlement failed".to_string())?;
    Ok(bound)
}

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
    let task_fragment = request
        .task_id
        .map(|task_id| task_id.to_string())
        // The request ID gives the default path a stable identity.  A retry
        // after a host crash therefore observes the same managed worktree.
        .unwrap_or_else(|| request.request_id.to_string());
    let project_root = state
        .worktrees
        .validate_repository(&project.root_path)
        .await
        .map_err(public_worktree_api_error)?;
    let allowed_root = match project.worktree_root.as_deref() {
        Some(configured) => PathBuf::from(canonical_worktree_root(configured)?),
        None => project_root
            .parent()
            .unwrap_or_else(|| FsPath::new("."))
            .join(".agentd-worktrees")
            .join(project.id.to_string()),
    };
    let default_path = allowed_root.join(&task_fragment);
    let requested_path = match request.path.as_deref().map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        Some(path) => allowed_root.join(path),
        None => default_path,
    };
    let candidate = state
        .worktrees
        .candidate_path(&project_root, &requested_path)
        .map_err(public_worktree_api_error)?;
    if candidate == allowed_root || !candidate.starts_with(&allowed_root) {
        return Err(ApiError::BadRequest(
            "worktree path must be inside the project worktree root".to_string(),
        ));
    }
    let branch = request
        .branch
        .clone()
        .unwrap_or_else(|| format!("agentd/{}/{}", project.id, task_fragment));
    let expected_intent = worktree_operation_intent(
        project_id,
        request.task_id,
        &requested_path,
        &branch,
        request.base_ref.as_deref(),
        None,
    );
    let operation = state
        .database
        .create_or_get_operation_scoped(
            request.request_id,
            "worktree.create",
            expected_intent.clone(),
            Some(project_id),
            request.task_id,
            None,
        )
        .map_err(public_storage_error)?;
    let intent_matches = serde_json::from_str::<serde_json::Value>(&operation.intent_json)
        .map(|intent| intent == expected_intent)
        .unwrap_or(false);
    if !intent_matches {
        return Err(ApiError::Conflict(
            "request ID is already used for another worktree operation".to_string(),
        ));
    }
    match operation.status {
        agentd_storage::OperationStatus::Succeeded | agentd_storage::OperationStatus::Failed => {
            let worktree = operation_worktree(&state.database, &operation)?;
            return Ok((
                StatusCode::OK,
                Json(worktree_operation_response(&operation, worktree)),
            ));
        }
        agentd_storage::OperationStatus::Running
        | agentd_storage::OperationStatus::NeedsReconcile => {
            if let Some((worktree, settled)) =
                reconcile_worktree_create_operation(&state, &operation).await?
            {
                return Ok((
                    StatusCode::OK,
                    Json(worktree_operation_response(&settled, Some(worktree))),
                ));
            }
            return Ok((
                StatusCode::ACCEPTED,
                Json(worktree_operation_response(
                    &operation,
                    operation_worktree(&state.database, &operation)?,
                )),
            ));
        }
        agentd_storage::OperationStatus::Pending => {}
    }
    let operation = match state
        .database
        .claim_operation(operation.id, operation.version)
    {
        Ok(operation) => operation,
        Err(StorageError::VersionConflict { .. })
        | Err(StorageError::InvalidOperationTransition) => {
            let operation = state
                .database
                .get_operation_by_request_id(request.request_id)?
                .ok_or_else(|| ApiError::Conflict("worktree operation changed".to_string()))?;
            return Ok((
                StatusCode::ACCEPTED,
                Json(worktree_operation_response(
                    &operation,
                    operation_worktree(&state.database, &operation)?,
                )),
            ));
        }
        Err(error) => return Err(public_storage_error(error)),
    };

    // The operation is claimed before creating directories or invoking Git.
    if let Err(error) = tokio::fs::create_dir_all(&allowed_root).await {
        let _ = state.database.fail_operation(
            operation.id,
            operation.version,
            "worktree_root_create_failed",
        );
        return Err(ApiError::BadRequest(public_worktree_error(
            &WorktreeError::Io(error),
        )));
    }
    let canonical_allowed_root = tokio::fs::canonicalize(&allowed_root)
        .await
        .map_err(|error| {
            let _ = state.database.fail_operation(
                operation.id,
                operation.version,
                "worktree_root_canonicalize_failed",
            );
            ApiError::BadRequest(public_worktree_error(&WorktreeError::Io(error)))
        })?;
    if canonical_allowed_root != allowed_root {
        let _ =
            state
                .database
                .fail_operation(operation.id, operation.version, "worktree_root_symlink");
        return Err(ApiError::BadRequest(
            "project worktree root must not traverse a symlink".to_string(),
        ));
    }
    let path = state
        .worktrees
        .resolve_path(&project.root_path, &requested_path)
        .await
        .map_err(|error| {
            let _ = state.database.fail_operation(
                operation.id,
                operation.version,
                "worktree_path_resolve_failed",
            );
            public_worktree_api_error(error)
        })?;
    if !path.starts_with(&canonical_allowed_root) {
        let _ = state.database.fail_operation(
            operation.id,
            operation.version,
            "worktree_path_outside_root",
        );
        return Err(ApiError::BadRequest(
            "worktree path must be inside the project worktree root".to_string(),
        ));
    }
    let record = match state.database.create_worktree_record(
        project_id,
        request.task_id,
        path.to_string_lossy().to_string(),
        branch.clone(),
        WorktreeStatus::Provisioning,
    ) {
        Ok(record) => record,
        Err(error) => {
            let _ = state.database.fail_operation(
                operation.id,
                operation.version,
                "worktree_record_create_failed",
            );
            return Err(public_storage_error(error));
        }
    };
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
            let worktree = match state.database.update_worktree_status(
                record.id,
                record.version,
                WorktreeStatus::Ready,
            ) {
                Ok(worktree) => worktree,
                Err(error) => {
                    let _ = state.database.needs_reconcile_operation(
                        operation.id,
                        operation.version,
                        "worktree_status_persist_failed",
                    );
                    return Err(public_storage_error(error));
                }
            };
            let settled = match state.database.succeed_operation(
                operation.id,
                operation.version,
                record.id.to_string(),
            ) {
                Ok(operation) => operation,
                Err(error) => {
                    let _ = state.database.needs_reconcile_operation(
                        operation.id,
                        operation.version,
                        "worktree_operation_settle_failed",
                    );
                    return Err(public_storage_error(error));
                }
            };
            Ok((
                StatusCode::CREATED,
                Json(worktree_operation_response(&settled, Some(worktree))),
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
            Err(public_worktree_api_error(error))
        }
    }
}

pub(crate) async fn schedule_and_provision(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<ScheduleProvisionRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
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
    let existing_schedule = state
        .database
        .get_operation_by_request_id(request.request_id)?;
    if let Some(operation) = existing_schedule.as_ref() {
        if operation.kind != "coordinator.schedule"
            || operation.project_id != Some(project_id)
            || operation.task_id.is_some()
            || operation.run_id.is_some()
        {
            return Err(ApiError::Conflict(
                "request ID is already used for another operation scope".to_string(),
            ));
        }
        let expected_intent = json!({
            "project_id": project_id,
            "coordinator_bot_id": request.coordinator_bot_id,
        });
        if serde_json::from_str::<serde_json::Value>(&operation.intent_json).ok()
            != Some(expected_intent)
        {
            return Err(ApiError::Conflict(
                "request ID is already used for another schedule operation".to_string(),
            ));
        }
        if matches!(
            operation.status,
            agentd_storage::OperationStatus::Failed
                | agentd_storage::OperationStatus::NeedsReconcile
        ) {
            return Ok(Json(json!({
                "project_id": project_id,
                "coordinator_bot_id": request.coordinator_bot_id,
                "dispatched": [],
                "blocked": [],
                "operation_id": operation.id,
                "request_id": operation.request_id,
                "operation_status": operation.status,
                "error_code": operation.error_code,
            })));
        }
    }
    let scheduler = CoordinatorScheduler::new(state.database.clone());
    let scheduled = scheduler
        .schedule_project_with_operation(project_id, request.coordinator_bot_id, request.request_id)
        .map_err(map_scheduler_error)?;
    let mut result = hydrated_schedule_result(&state, &scheduled.summary)?;
    if !request.auto_create_worktree || result.dispatched.is_empty() {
        return Ok(Json(schedule_result_response(
            result,
            &scheduled.operation,
        )?));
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
            return Ok(Json(schedule_result_response(
                result,
                &scheduled.operation,
            )?));
        }
    };
    let allowed_root = match project.worktree_root.as_deref() {
        Some(configured) => match canonical_worktree_root(configured) {
            Ok(path) => PathBuf::from(path),
            Err(error) => {
                for dispatch in &mut result.dispatched {
                    dispatch.worktree_error = Some(public_worktree_root_error(&error));
                }
                return Ok(Json(schedule_result_response(
                    result,
                    &scheduled.operation,
                )?));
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
        return Ok(Json(schedule_result_response(
            result,
            &scheduled.operation,
        )?));
    }
    let canonical_allowed_root = match tokio::fs::canonicalize(&allowed_root).await {
        Ok(path) => match state.worktrees.candidate_path(&project_root, path) {
            Ok(path) if path == allowed_root => path,
            Ok(_) => {
                for dispatch in &mut result.dispatched {
                    dispatch.worktree_error =
                        Some("managed worktree root traverses a symlink".into());
                }
                return Ok(Json(schedule_result_response(
                    result,
                    &scheduled.operation,
                )?));
            }
            Err(_) => {
                for dispatch in &mut result.dispatched {
                    dispatch.worktree_error =
                        Some("managed worktree root traverses a symlink".into());
                }
                return Ok(Json(schedule_result_response(
                    result,
                    &scheduled.operation,
                )?));
            }
        },
        Err(error) => {
            let diagnostic = public_worktree_error(&WorktreeError::Io(error));
            for dispatch in &mut result.dispatched {
                dispatch.worktree_error = Some(diagnostic.clone());
            }
            return Ok(Json(schedule_result_response(
                result,
                &scheduled.operation,
            )?));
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
            let bind_request_id =
                dispatch_operation_request_id(request.request_id, task_id, "bind");
            match bind_run_worktree_with_operation(
                &state,
                bind_request_id,
                project_id,
                task_id,
                &dispatch.run,
                &worktree,
            ) {
                Ok(run) => dispatch.run = run,
                Err(error) => dispatch.worktree_error = Some(error),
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
        let provision_request_id =
            dispatch_operation_request_id(request.request_id, task_id, "provision");
        let operation = match state.database.create_or_get_operation_scoped(
            provision_request_id,
            "worktree.provision",
            worktree_operation_intent(
                project_id,
                Some(task_id),
                &path,
                &branch,
                request.base_branch.as_deref(),
                Some(dispatch.run.id),
            ),
            Some(project_id),
            Some(task_id),
            Some(dispatch.run.id),
        ) {
            Ok(operation) => operation,
            Err(error) => {
                dispatch.worktree_error = Some(public_storage_error(error).to_string());
                continue;
            }
        };
        if matches!(
            operation.status,
            agentd_storage::OperationStatus::Running
                | agentd_storage::OperationStatus::NeedsReconcile
        ) {
            match reconcile_worktree_create_operation(&state, &operation).await {
                Ok(Some((worktree, _))) => {
                    dispatch.run = state.database.get_run(dispatch.run.id)?;
                    if worktree.status != WorktreeStatus::Removed {
                        continue;
                    }
                }
                Ok(None) => {
                    dispatch.worktree_error =
                        Some("worktree provisioning is awaiting reconciliation".to_string());
                    continue;
                }
                Err(error) => {
                    dispatch.worktree_error = Some(error.to_string());
                    continue;
                }
            }
        }
        if operation.status == agentd_storage::OperationStatus::Succeeded {
            if let Some(worktree) = operation_worktree(&state.database, &operation)? {
                dispatch.run = state.database.get_run(dispatch.run.id)?;
                if dispatch.run.worktree_path.as_deref() == Some(worktree.path.as_str()) {
                    continue;
                }
            }
            dispatch.worktree_error = Some("worktree operation result is unavailable".to_string());
            continue;
        }
        if operation.status == agentd_storage::OperationStatus::Failed {
            dispatch.worktree_error = Some("worktree provisioning previously failed".to_string());
            continue;
        }
        let operation = match state
            .database
            .claim_operation(operation.id, operation.version)
        {
            Ok(operation) => operation,
            Err(_) => {
                dispatch.worktree_error =
                    Some("worktree provisioning is awaiting reconciliation".to_string());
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
                let _ = state.database.fail_operation(
                    operation.id,
                    operation.version,
                    "worktree_record_create_failed",
                );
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
                Ok(worktree) => {
                    let bind_request_id =
                        dispatch_operation_request_id(request.request_id, task_id, "bind");
                    match bind_run_worktree_with_operation(
                        &state,
                        bind_request_id,
                        project_id,
                        task_id,
                        &dispatch.run,
                        &worktree,
                    ) {
                        Ok(run) => {
                            dispatch.run = run;
                            match state.database.succeed_operation(
                                operation.id,
                                operation.version,
                                record.id.to_string(),
                            ) {
                                Ok(_) => {}
                                Err(_) => {
                                    let _ = state.database.needs_reconcile_operation(
                                        operation.id,
                                        operation.version,
                                        "worktree_operation_settle_failed",
                                    );
                                    dispatch.worktree_error = Some(
                                        "worktree provisioning is awaiting reconciliation"
                                            .to_string(),
                                    );
                                }
                            }
                        }
                        Err(error) => {
                            let _ = state.database.needs_reconcile_operation(
                                operation.id,
                                operation.version,
                                "worktree_bind_failed",
                            );
                            dispatch.worktree_error = Some(error);
                        }
                    }
                }
                Err(error) => {
                    let _ = state.database.needs_reconcile_operation(
                        operation.id,
                        operation.version,
                        "worktree_status_persist_failed",
                    );
                    dispatch.worktree_error = Some(public_storage_worktree_error(&error));
                }
            },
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
                dispatch.worktree_error = Some(public_worktree_error(&error));
            }
        }
    }
    Ok(Json(schedule_result_response(
        result,
        &scheduled.operation,
    )?))
}

fn map_scheduler_error(error: agentd_orchestration::OrchestrationError) -> ApiError {
    match error {
        agentd_orchestration::OrchestrationError::Storage(error) => public_storage_error(error),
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

fn public_worktree_api_error(error: WorktreeError) -> ApiError {
    match error {
        WorktreeError::DirtyWorktree(_)
        | WorktreeError::MergeConflict(_)
        | WorktreeError::PushFailed(_)
        | WorktreeError::ProtectedBranch(_) => ApiError::Conflict(public_worktree_error(&error)),
        error => ApiError::BadRequest(public_worktree_error(&error)),
    }
}

fn public_remote_name(remote: &str) -> String {
    let remote = remote.trim();
    if let Some((scheme, remainder)) = remote.split_once("://") {
        let (authority, suffix) = remainder
            .split_once('/')
            .map(|(authority, suffix)| (authority, format!("/{suffix}")))
            .unwrap_or((remainder, String::new()));
        let authority = authority
            .rsplit_once('@')
            .map(|(_, host)| host)
            .unwrap_or(authority);
        return format!("{scheme}://{authority}{suffix}");
    }
    if let Some((userinfo, host)) = remote.split_once('@') {
        if !userinfo.contains('/') && !host.is_empty() {
            return host.to_string();
        }
    }
    remote.to_string()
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
    let push_intent = serde_json::json!({
        "project_id": project_id,
        "remote_digest": Sha256::digest(request.remote.as_bytes()).to_vec(),
        "branch": request.branch,
        "retries": request.retries,
        "allow_protected_branch": request.allow_protected_branch,
    });
    let operation = state
        .database
        .create_or_get_operation_scoped(
            request.request_id,
            "git.push",
            push_intent.clone(),
            Some(project_id),
            None,
            None,
        )
        .map_err(public_storage_error)?;
    if serde_json::from_str::<serde_json::Value>(&operation.intent_json).ok() != Some(push_intent) {
        return Err(ApiError::Conflict(
            "request ID is already used for another push operation".to_string(),
        ));
    }
    match operation.status {
        agentd_storage::OperationStatus::Succeeded | agentd_storage::OperationStatus::Failed => {
            let response = push_operation_response(
                &operation,
                project_id,
                decode_push_external_ref(operation.external_ref.as_deref()),
            );
            return Ok(Json(response));
        }
        agentd_storage::OperationStatus::Running
        | agentd_storage::OperationStatus::NeedsReconcile => {
            return Ok(Json(operation_status_response(&operation, true)));
        }
        agentd_storage::OperationStatus::Pending => {}
    }
    let operation = match state
        .database
        .claim_operation(operation.id, operation.version)
    {
        Ok(operation) => operation,
        Err(StorageError::VersionConflict { .. })
        | Err(StorageError::InvalidOperationTransition) => {
            let operation = state
                .database
                .get_operation_by_request_id(request.request_id)?
                .ok_or_else(|| ApiError::Conflict("push operation changed".to_string()))?;
            return Ok(Json(operation_status_response(&operation, true)));
        }
        Err(error) => return Err(public_storage_error(error)),
    };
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
            return Err(public_worktree_api_error(error));
        }
    };
    let push = json!({
        "remote": public_remote_name(&result.remote),
        "branch": result.branch,
        "commit": result.commit,
    });
    let operation = state
        .database
        .succeed_operation(
            operation.id,
            operation.version,
            serde_json::to_string(&push).map_err(StorageError::from)?,
        )
        .map_err(public_storage_error)?;
    Ok(Json(push_operation_response(
        &operation,
        project_id,
        Some(push),
    )))
}

fn decode_push_external_ref(external_ref: Option<&str>) -> Option<serde_json::Value> {
    external_ref.and_then(|value| serde_json::from_str(value).ok())
}

fn push_operation_response(
    operation: &agentd_storage::OperationRecord,
    project_id: ProjectId,
    push: Option<serde_json::Value>,
) -> serde_json::Value {
    let mut response = operation_status_response(operation, true);
    response["project_id"] = json!(project_id);
    if let Some(push) = push {
        if let Some(object) = push.as_object() {
            for (key, value) in object {
                response[key] = value.clone();
            }
        }
    }
    response
}

pub(crate) async fn merge_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<TaskId>,
    Json(request): Json<MergeTaskRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:write")?;
    let task = state.database.get_task(task_id)?;
    let merge_intent = json!({
        "task_id": task_id,
        "worktree_id": request.worktree_id,
        "expected_version": request.expected_version,
        "allow_protected_branch": request.allow_protected_branch,
    });
    if let Some(operation) = state
        .database
        .get_operation_by_request_id(request.request_id)?
    {
        if operation.kind != "git.merge"
            || operation.project_id != Some(task.project_id)
            || operation.task_id != Some(task_id)
            || operation.run_id.is_some()
        {
            return Err(ApiError::Conflict(
                "request ID is already used for another operation scope".to_string(),
            ));
        }
        if serde_json::from_str::<serde_json::Value>(&operation.intent_json).ok()
            != Some(merge_intent.clone())
        {
            return Err(ApiError::Conflict(
                "request ID is already used for another merge operation".to_string(),
            ));
        }
        if operation.status != agentd_storage::OperationStatus::Pending {
            let latest_task = state.database.get_task(task_id)?;
            let operation = if matches!(
                operation.status,
                agentd_storage::OperationStatus::Running
                    | agentd_storage::OperationStatus::NeedsReconcile
            ) {
                reconcile_merge_operation_state(&state.database, &operation, &latest_task)?
            } else {
                operation
            };
            return Ok(Json(merge_operation_response(
                &operation,
                &latest_task,
                decode_merge_external_ref(operation.external_ref.as_deref()),
            )));
        }
    }
    if task.version != request.expected_version {
        return Err(ApiError::Conflict("resource version changed".to_string()));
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
    let operation = state
        .database
        .create_or_get_operation_scoped(
            request.request_id,
            "git.merge",
            merge_intent.clone(),
            Some(task.project_id),
            Some(task_id),
            None,
        )
        .map_err(public_storage_error)?;
    if serde_json::from_str::<serde_json::Value>(&operation.intent_json).ok() != Some(merge_intent)
    {
        return Err(ApiError::Conflict(
            "request ID is already used for another merge operation".to_string(),
        ));
    }
    match operation.status {
        agentd_storage::OperationStatus::Succeeded => {
            return Ok(Json(merge_operation_response(
                &operation,
                &task,
                decode_merge_external_ref(operation.external_ref.as_deref()),
            )));
        }
        agentd_storage::OperationStatus::Failed
        | agentd_storage::OperationStatus::NeedsReconcile
        | agentd_storage::OperationStatus::Running => {
            let latest_task = state.database.get_task(task_id)?;
            let operation =
                reconcile_merge_operation_state(&state.database, &operation, &latest_task)?;
            return Ok(Json(merge_operation_response(
                &operation,
                &latest_task,
                None,
            )));
        }
        agentd_storage::OperationStatus::Pending => {}
    }
    let operation = match state
        .database
        .claim_operation(operation.id, operation.version)
    {
        Ok(operation) => operation,
        Err(StorageError::VersionConflict { .. })
        | Err(StorageError::InvalidOperationTransition) => {
            let operation = state
                .database
                .get_operation_by_request_id(request.request_id)?
                .ok_or_else(|| ApiError::Conflict("merge operation changed".to_string()))?;
            let mut response = operation_status_response(&operation, true);
            response["task"] = json!(state.database.get_task(task_id)?);
            return Ok(Json(response));
        }
        Err(error) => return Err(public_storage_error(error)),
    };
    let merging =
        match state
            .database
            .transition_delivery(task.id, task.version, DeliveryStatus::Merging)
        {
            Ok(task) => task,
            Err(error) => {
                let _ = state.database.fail_operation(
                    operation.id,
                    operation.version,
                    "merge_transition_failed",
                );
                return Err(public_storage_error(error));
            }
        };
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
            let merged = match state.database.transition_delivery(
                task.id,
                merging.version,
                DeliveryStatus::Merged,
            ) {
                Ok(task) => task,
                Err(error) => {
                    let _ = state.database.needs_reconcile_operation(
                        operation.id,
                        operation.version,
                        "merge_delivery_persist_failed",
                    );
                    return Err(public_storage_error(error));
                }
            };
            let merge = json!({
                "source_branch": result.source_branch,
                "target_branch": result.target_branch,
                "commit": result.commit,
            });
            let settled = match state.database.succeed_operation(
                operation.id,
                operation.version,
                serde_json::to_string(&merge).map_err(StorageError::from)?,
            ) {
                Ok(operation) => operation,
                Err(error) => {
                    let _ = state.database.needs_reconcile_operation(
                        operation.id,
                        operation.version,
                        "merge_operation_settle_failed",
                    );
                    return Err(public_storage_error(error));
                }
            };
            Ok(Json(merge_operation_response(
                &settled,
                &merged,
                Some(merge),
            )))
        }
        Err(error) => {
            if let Err(recovery_error) =
                recover_merge_failure(&state.database, task.id, merging.version)
            {
                let _ = state.database.needs_reconcile_operation(
                    operation.id,
                    operation.version,
                    "merge_failure_persist_failed",
                );
                return Err(public_storage_error(recovery_error));
            }
            let _ =
                state
                    .database
                    .fail_operation(operation.id, operation.version, "git_merge_failed");
            Err(public_worktree_api_error(error))
        }
    }
}

fn decode_merge_external_ref(external_ref: Option<&str>) -> Option<serde_json::Value> {
    external_ref.and_then(|value| serde_json::from_str(value).ok())
}

fn merge_operation_response(
    operation: &agentd_storage::OperationRecord,
    task: &agentd_domain::Task,
    merge: Option<serde_json::Value>,
) -> serde_json::Value {
    let mut response = operation_status_response(operation, true);
    response["task"] = json!(task);
    if let Some(merge) = merge {
        response["merge"] = merge;
    }
    response
}

fn reconcile_merge_operation_state(
    database: &Database,
    operation: &agentd_storage::OperationRecord,
    task: &agentd_domain::Task,
) -> Result<agentd_storage::OperationRecord, ApiError> {
    let current = database
        .get_operation(operation.id)?
        .unwrap_or_else(|| operation.clone());
    if task.delivery_status == DeliveryStatus::Merged
        && matches!(
            current.status,
            agentd_storage::OperationStatus::Running
                | agentd_storage::OperationStatus::NeedsReconcile
        )
    {
        let current = if current.status == agentd_storage::OperationStatus::NeedsReconcile {
            database
                .claim_operation(current.id, current.version)
                .map_err(public_storage_error)?
        } else {
            current
        };
        return database
            .succeed_operation(current.id, current.version, "delivery:merged")
            .map_err(public_storage_error);
    }
    if task.delivery_status == DeliveryStatus::MergeFailed
        && current.status == agentd_storage::OperationStatus::Running
    {
        return database
            .fail_operation(current.id, current.version, "git_merge_failed")
            .map_err(public_storage_error);
    }
    Ok(current)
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
    let remove_intent = json!({
        "project_id": worktree.project_id,
        "worktree_id": worktree.id,
        "path": worktree.path,
        "force": request.force,
        "expected_version": request.expected_version,
    });
    if let Some(operation) = state
        .database
        .get_operation_by_request_id(request.request_id)?
    {
        if operation.kind != "worktree.remove"
            || operation.project_id != Some(worktree.project_id)
            || operation.task_id != worktree.task_id
            || operation.run_id.is_some()
        {
            return Err(ApiError::Conflict(
                "request ID is already used for another operation scope".to_string(),
            ));
        }
        if serde_json::from_str::<serde_json::Value>(&operation.intent_json).ok()
            != Some(remove_intent.clone())
        {
            return Err(ApiError::Conflict(
                "request ID is already used for another worktree removal".to_string(),
            ));
        }
        if operation.status != agentd_storage::OperationStatus::Pending {
            let operation = if matches!(
                operation.status,
                agentd_storage::OperationStatus::Running
                    | agentd_storage::OperationStatus::NeedsReconcile
            ) {
                if let Some((worktree, settled)) =
                    reconcile_worktree_remove_operation(&state, &operation, worktree.clone())
                        .await?
                {
                    return Ok(Json(worktree_operation_response(&settled, Some(worktree))));
                }
                operation
            } else {
                operation
            };
            return Ok(Json(worktree_operation_response(
                &operation,
                Some(worktree),
            )));
        }
    }
    if worktree.version != request.expected_version {
        return Err(ApiError::Conflict("resource version changed".to_string()));
    }
    if worktree.status == WorktreeStatus::Removed {
        return Ok(Json(json!({ "worktree": worktree })));
    }
    if state.database.has_active_run_for_worktree(&worktree.path)? {
        return Err(ApiError::BadRequest(
            "worktree has an active run".to_string(),
        ));
    }
    let project = state.database.get_project(worktree.project_id)?;
    let operation = state
        .database
        .create_or_get_operation_scoped(
            request.request_id,
            "worktree.remove",
            remove_intent.clone(),
            Some(worktree.project_id),
            worktree.task_id,
            None,
        )
        .map_err(public_storage_error)?;
    if serde_json::from_str::<serde_json::Value>(&operation.intent_json).ok() != Some(remove_intent)
    {
        return Err(ApiError::Conflict(
            "request ID is already used for another worktree removal".to_string(),
        ));
    }
    match operation.status {
        agentd_storage::OperationStatus::Succeeded | agentd_storage::OperationStatus::Failed => {
            let mut response = operation_status_response(&operation, true);
            response["worktree"] = json!(worktree);
            return Ok(Json(response));
        }
        agentd_storage::OperationStatus::Running
        | agentd_storage::OperationStatus::NeedsReconcile => {
            if let Some((worktree, settled)) =
                reconcile_worktree_remove_operation(&state, &operation, worktree.clone()).await?
            {
                let mut response = operation_status_response(&settled, true);
                response["worktree"] = json!(worktree);
                return Ok(Json(response));
            }
            let mut response = operation_status_response(&operation, true);
            response["worktree"] = json!(worktree);
            return Ok(Json(response));
        }
        agentd_storage::OperationStatus::Pending => {}
    }
    if matches!(
        worktree.status,
        WorktreeStatus::Provisioning | WorktreeStatus::Removing
    ) {
        return Err(ApiError::Conflict(
            "worktree operation is already in progress".to_string(),
        ));
    }
    let operation = match state
        .database
        .claim_operation(operation.id, operation.version)
    {
        Ok(operation) => operation,
        Err(StorageError::VersionConflict { .. })
        | Err(StorageError::InvalidOperationTransition) => {
            let operation = state
                .database
                .get_operation_by_request_id(request.request_id)?
                .ok_or_else(|| ApiError::Conflict("worktree removal changed".to_string()))?;
            let mut response = operation_status_response(&operation, true);
            response["worktree"] = json!(state.database.get_worktree(worktree_id)?);
            return Ok(Json(response));
        }
        Err(error) => return Err(public_storage_error(error)),
    };
    let removing = match state.database.update_worktree_status(
        worktree_id,
        worktree.version,
        WorktreeStatus::Removing,
    ) {
        Ok(worktree) => worktree,
        Err(error) => {
            let _ = state.database.fail_operation(
                operation.id,
                operation.version,
                "worktree_remove_transition_failed",
            );
            return Err(public_storage_error(error));
        }
    };
    match state
        .worktrees
        .remove(&project.root_path, &worktree.path, request.force)
        .await
    {
        Ok(()) => {
            let removed = match state.database.update_worktree_status(
                worktree_id,
                removing.version,
                WorktreeStatus::Removed,
            ) {
                Ok(worktree) => worktree,
                Err(error) => {
                    let _ = state.database.needs_reconcile_operation(
                        operation.id,
                        operation.version,
                        "worktree_remove_persist_failed",
                    );
                    return Err(public_storage_error(error));
                }
            };
            let settled = state
                .database
                .succeed_operation(operation.id, operation.version, worktree_id.to_string())
                .map_err(public_storage_error)?;
            Ok(Json(worktree_operation_response(&settled, Some(removed))))
        }
        Err(error) => {
            let _ = state.database.update_worktree_status(
                worktree_id,
                removing.version,
                WorktreeStatus::RetainedWithError,
            );
            let _ = state.database.fail_operation(
                operation.id,
                operation.version,
                "worktree_remove_failed",
            );
            Err(public_worktree_api_error(error))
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
    let status = state
        .worktrees
        .status(&worktree.path)
        .await
        .map_err(public_worktree_api_error)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_operation_request_ids_are_stable_and_distinct() {
        let request_id = Uuid::new_v4();
        let task_id = Uuid::new_v4();
        let first = dispatch_operation_request_id(request_id, task_id, "provision");
        let retry = dispatch_operation_request_id(request_id, task_id, "provision");
        let bind = dispatch_operation_request_id(request_id, task_id, "bind");
        assert_eq!(first, retry);
        assert_ne!(first, bind);
    }

    #[test]
    fn worktree_bind_failure_diagnostic_is_redacted() {
        let error = public_storage_worktree_error(&StorageError::VersionConflict {
            kind: "run",
            id: "/private/run".to_string(),
            expected: 1,
            actual: 2,
        });
        assert_eq!(error, "run changed while provisioning worktree");
        assert!(!error.contains("/private/run"));
    }

    #[test]
    fn git_failure_diagnostic_does_not_include_path_or_provider_output() {
        let error = public_worktree_api_error(WorktreeError::GitCommand(
            "/private/project: provider token".to_string(),
        ));
        assert!(!error.to_string().contains("/private/project"));
        assert!(!error.to_string().contains("provider token"));
    }

    #[test]
    fn remote_diagnostic_redacts_url_credentials() {
        assert_eq!(
            public_remote_name("https://user:secret@example.test/repo.git"),
            "https://example.test/repo.git"
        );
        assert_eq!(
            public_remote_name("git@example.test:repo.git"),
            "example.test:repo.git"
        );
    }
}
