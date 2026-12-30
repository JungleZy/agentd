use super::*;

impl Database {
    pub fn create_worktree_record(
        &self,
        project_id: ProjectId,
        task_id: Option<TaskId>,
        path: String,
        branch: String,
        status: agentd_domain::WorktreeStatus,
    ) -> Result<agentd_domain::Worktree, StorageError> {
        let now = Utc::now();
        let worktree = agentd_domain::Worktree {
            id: Uuid::new_v4(),
            project_id,
            task_id,
            path,
            branch,
            status,
            created_at: now,
            updated_at: now,
            version: 1,
        };
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        transaction.execute(
            "INSERT INTO worktrees (id, project_id, task_id, path, branch, status, created_at, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                worktree.id.to_string(),
                worktree.project_id.to_string(),
                worktree.task_id.map(|id| id.to_string()),
                &worktree.path,
                &worktree.branch,
                encode_worktree_status(worktree.status),
                worktree.created_at.to_rfc3339(),
                worktree.updated_at.to_rfc3339(),
                worktree.version,
            ],
        )?;
        append_event_tx(
            &transaction,
            "worktree.created",
            "worktree",
            worktree.id.to_string(),
            serde_json::json!({
                "id": worktree.id,
                "project_id": worktree.project_id,
                "task_id": worktree.task_id,
                "branch": worktree.branch,
                "status": encode_worktree_status(worktree.status),
                "version": worktree.version,
                "created_at": worktree.created_at,
                "updated_at": worktree.updated_at,
            }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(worktree)
    }

    pub fn list_worktrees(
        &self,
        project_id: ProjectId,
    ) -> Result<Vec<agentd_domain::Worktree>, StorageError> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT id, project_id, task_id, path, branch, status, created_at, updated_at, version FROM worktrees WHERE project_id = ?1 ORDER BY created_at ASC",
        )?;
        let rows = statement.query_map([project_id.to_string()], map_worktree)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn get_worktree(
        &self,
        worktree_id: agentd_domain::WorktreeId,
    ) -> Result<agentd_domain::Worktree, StorageError> {
        let connection = self.lock();
        connection
            .query_row(
                "SELECT id, project_id, task_id, path, branch, status, created_at, updated_at, version FROM worktrees WHERE id = ?1",
                [worktree_id.to_string()],
                map_worktree,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound {
                kind: "worktree",
                id: worktree_id.to_string(),
            })
    }

    pub fn get_worktree_by_path(
        &self,
        project_id: ProjectId,
        path: &str,
    ) -> Result<Option<agentd_domain::Worktree>, StorageError> {
        let connection = self.lock();
        connection
            .query_row(
                "SELECT id, project_id, task_id, path, branch, status, created_at, updated_at, version FROM worktrees WHERE project_id = ?1 AND path = ?2 LIMIT 1",
                params![project_id.to_string(), path],
                map_worktree,
            )
            .optional()
            .map_err(StorageError::from)
    }

    pub fn has_active_run_for_worktree(&self, path: &str) -> Result<bool, StorageError> {
        let connection = self.lock();
        let active: i64 = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM bot_runs WHERE worktree_path = ?1 AND status IN ('queued', 'starting', 'running', 'waiting_user', 'cancel_requested'))",
            [path],
            |row| row.get(0),
        )?;
        Ok(active != 0)
    }

    pub fn update_worktree_status(
        &self,
        worktree_id: agentd_domain::WorktreeId,
        expected_version: i64,
        status: agentd_domain::WorktreeStatus,
    ) -> Result<agentd_domain::Worktree, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let worktree = transaction
            .query_row(
                "SELECT id, project_id, task_id, path, branch, status, created_at, updated_at, version FROM worktrees WHERE id = ?1",
                [worktree_id.to_string()],
                map_worktree,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound {
                kind: "worktree",
                id: worktree_id.to_string(),
            })?;
        if worktree.version != expected_version {
            return Err(StorageError::VersionConflict {
                kind: "worktree",
                id: worktree_id.to_string(),
                expected: expected_version,
                actual: worktree.version,
            });
        }
        let now = Utc::now();
        let next_version = worktree.version + 1;
        transaction.execute(
            "UPDATE worktrees SET status = ?1, updated_at = ?2, version = ?3 WHERE id = ?4 AND version = ?5",
            params![
                encode_worktree_status(status),
                now.to_rfc3339(),
                next_version,
                worktree_id.to_string(),
                expected_version,
            ],
        )?;
        let updated = agentd_domain::Worktree {
            status,
            updated_at: now,
            version: next_version,
            ..worktree
        };
        append_event_tx(
            &transaction,
            "worktree.status_changed",
            "worktree",
            worktree_id.to_string(),
            serde_json::json!({
                "status": encode_worktree_status(status),
                "version": next_version,
            }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(updated)
    }
}
