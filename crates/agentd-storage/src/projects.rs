use super::*;

impl Database {
    pub fn host(&self) -> Result<Host, StorageError> {
        let connection = self.lock();
        connection
            .query_row(
                "SELECT id, name, platform, hostname, created_at, updated_at, version FROM host_meta LIMIT 1",
                [],
                map_host,
            )
            .map_err(StorageError::from)
    }

    pub fn create_project(&self, name: String, root_path: String) -> Result<Project, StorageError> {
        let now = Utc::now();
        let project = Project {
            id: Uuid::new_v4(),
            name,
            root_path,
            created_at: now,
            updated_at: now,
            version: 1,
            merge_policy: agentd_domain::MergePolicy::Manual,
            worktree_root: None,
        };
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        transaction.execute(
            "INSERT INTO projects (id, name, root_path, created_at, updated_at, version, merge_policy, worktree_root) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                project.id.to_string(),
                &project.name,
                &project.root_path,
                project.created_at.to_rfc3339(),
                project.updated_at.to_rfc3339(),
                project.version,
                encode_merge_policy(project.merge_policy),
                project.worktree_root.as_deref(),
            ],
        )?;
        append_event_tx(
            &transaction,
            "project.created",
            "project",
            project.id.to_string(),
            serde_json::to_value(&project)?,
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(project)
    }

    pub fn list_projects(&self) -> Result<Vec<Project>, StorageError> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT id, name, root_path, created_at, updated_at, version, merge_policy, worktree_root FROM projects ORDER BY created_at DESC",
        )?;
        let rows = statement.query_map([], map_project)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn get_project(&self, project_id: ProjectId) -> Result<Project, StorageError> {
        let connection = self.lock();
        connection
            .query_row(
                "SELECT id, name, root_path, created_at, updated_at, version, merge_policy, worktree_root FROM projects WHERE id = ?1",
                [project_id.to_string()],
                map_project,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound {
                kind: "project",
                id: project_id.to_string(),
            })
    }

    pub fn update_project_merge_policy(
        &self,
        project_id: ProjectId,
        expected_version: i64,
        policy: agentd_domain::MergePolicy,
    ) -> Result<Project, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let project = transaction
            .query_row(
                "SELECT id, name, root_path, created_at, updated_at, version, merge_policy, worktree_root FROM projects WHERE id = ?1",
                [project_id.to_string()],
                map_project,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound {
                kind: "project",
                id: project_id.to_string(),
            })?;
        if project.version != expected_version {
            return Err(StorageError::VersionConflict {
                kind: "project",
                id: project_id.to_string(),
                expected: expected_version,
                actual: project.version,
            });
        }
        let now = Utc::now();
        let next_version = project.version + 1;
        transaction.execute(
            "UPDATE projects SET merge_policy = ?1, updated_at = ?2, version = ?3 WHERE id = ?4 AND version = ?5",
            params![
                encode_merge_policy(policy),
                now.to_rfc3339(),
                next_version,
                project_id.to_string(),
                expected_version,
            ],
        )?;
        let updated = Project {
            merge_policy: policy,
            updated_at: now,
            version: next_version,
            ..project
        };
        append_event_tx(
            &transaction,
            "project.policy_updated",
            "project",
            project_id.to_string(),
            serde_json::json!({
                "merge_policy": encode_merge_policy(policy),
                "version": next_version,
            }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(updated)
    }

    pub fn update_project_worktree_root(
        &self,
        project_id: ProjectId,
        expected_version: i64,
        worktree_root: Option<String>,
    ) -> Result<Project, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let project = transaction
            .query_row(
                "SELECT id, name, root_path, created_at, updated_at, version, merge_policy, worktree_root FROM projects WHERE id = ?1",
                [project_id.to_string()],
                map_project,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound {
                kind: "project",
                id: project_id.to_string(),
            })?;
        if project.version != expected_version {
            return Err(StorageError::VersionConflict {
                kind: "project",
                id: project_id.to_string(),
                expected: expected_version,
                actual: project.version,
            });
        }
        let now = Utc::now();
        let next_version = project.version + 1;
        transaction.execute(
            "UPDATE projects SET worktree_root = ?1, updated_at = ?2, version = ?3 WHERE id = ?4 AND version = ?5",
            params![
                worktree_root.as_deref(),
                now.to_rfc3339(),
                next_version,
                project_id.to_string(),
                expected_version,
            ],
        )?;
        let updated = Project {
            worktree_root: worktree_root.clone(),
            updated_at: now,
            version: next_version,
            ..project
        };
        append_event_tx(
            &transaction,
            "project.worktree_root_updated",
            "project",
            project_id.to_string(),
            serde_json::json!({
                "project_id": project_id,
                "configured": worktree_root.is_some(),
                "version": next_version,
            }),
            now,
        )?;
        enqueue_outbox_effect_tx(
            &transaction,
            "project.worktree_root_updated".to_string(),
            "project".to_string(),
            project_id.to_string(),
            serde_json::json!({
                "project_id": project_id,
                "configured": worktree_root.is_some(),
                "version": next_version,
            }),
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(updated)
    }
}
