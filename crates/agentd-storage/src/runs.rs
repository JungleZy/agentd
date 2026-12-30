use super::*;

impl Database {
    pub fn create_run(
        &self,
        project_id: ProjectId,
        task_id: TaskId,
        bot_id: BotId,
        worktree_path: Option<String>,
    ) -> Result<BotRun, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let task = find_task_tx(&transaction, task_id)?.ok_or_else(|| StorageError::NotFound {
            kind: "task",
            id: task_id.to_string(),
        })?;
        let bot = find_bot_tx(&transaction, bot_id)?.ok_or_else(|| StorageError::NotFound {
            kind: "bot",
            id: bot_id.to_string(),
        })?;
        if task.project_id != project_id
            || bot.project_id != project_id
            || task.project_id != bot.project_id
        {
            return Err(StorageError::InvalidIdentifier(
                "task, bot, and project must belong to the same project".to_string(),
            ));
        }
        if has_active_run_tx(&transaction, task_id)? {
            return Err(StorageError::TaskHasActiveRun { task_id });
        }
        if let Some(path) = worktree_path.as_deref() {
            let worktree_status: Option<String> = transaction
                .query_row(
                    "SELECT status FROM worktrees WHERE project_id = ?1 AND path = ?2 LIMIT 1",
                    params![project_id.to_string(), path],
                    |row| row.get(0),
                )
                .optional()?;
            if matches!(
                worktree_status.as_deref(),
                Some("provisioning")
                    | Some("removing")
                    | Some("removed")
                    | Some("retained_with_error")
            ) {
                return Err(StorageError::InvalidIdentifier(
                    "worktree is not available for a run".to_string(),
                ));
            }
        }
        let now = Utc::now();
        let run = BotRun {
            id: Uuid::new_v4(),
            project_id,
            task_id,
            bot_id,
            agent_kind: bot.agent_kind,
            worktree_path,
            process_id: None,
            status: RunStatus::Queued,
            created_at: now,
            updated_at: now,
            version: 1,
        };
        transaction.execute(
            "INSERT INTO bot_runs (id, project_id, task_id, bot_id, agent_kind, worktree_path, process_id, status, created_at, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                run.id.to_string(),
                run.project_id.to_string(),
                run.task_id.to_string(),
                run.bot_id.to_string(),
                encode_agent_kind(run.agent_kind),
                run.worktree_path.as_deref(),
                run.process_id.map(|id| id.to_string()),
                encode_run_status(run.status),
                run.created_at.to_rfc3339(),
                run.updated_at.to_rfc3339(),
                run.version,
            ],
        )?;
        append_event_tx(
            &transaction,
            "run.created",
            "run",
            run.id.to_string(),
            serde_json::to_value(&run)?,
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(run)
    }

    pub fn list_runs(&self, project_id: ProjectId) -> Result<Vec<BotRun>, StorageError> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT id, project_id, task_id, bot_id, agent_kind, worktree_path, process_id, status, created_at, updated_at, version FROM bot_runs WHERE project_id = ?1 ORDER BY created_at ASC",
        )?;
        let rows = statement.query_map([project_id.to_string()], map_run)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn get_run(&self, run_id: agentd_domain::RunId) -> Result<BotRun, StorageError> {
        let connection = self.lock();
        connection
            .query_row(
                "SELECT id, project_id, task_id, bot_id, agent_kind, worktree_path, process_id, status, created_at, updated_at, version FROM bot_runs WHERE id = ?1",
                [run_id.to_string()],
                map_run,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound {
                kind: "run",
                id: run_id.to_string(),
            })
    }

    pub fn update_run(
        &self,
        run_id: agentd_domain::RunId,
        expected_version: i64,
        status: RunStatus,
        process_id: Option<Uuid>,
    ) -> Result<BotRun, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let run = transaction
            .query_row(
                "SELECT id, project_id, task_id, bot_id, agent_kind, worktree_path, process_id, status, created_at, updated_at, version FROM bot_runs WHERE id = ?1",
                [run_id.to_string()],
                map_run,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound {
                kind: "run",
                id: run_id.to_string(),
            })?;
        if run.version != expected_version {
            return Err(StorageError::VersionConflict {
                kind: "run",
                id: run_id.to_string(),
                expected: expected_version,
                actual: run.version,
            });
        }
        if run.status != status && !run.status.can_transition_to(status) {
            return Err(StorageError::InvalidRunTransition {
                from: run.status,
                to: status,
            });
        }
        let now = Utc::now();
        let next_version = run.version + 1;
        transaction.execute(
            "UPDATE bot_runs SET process_id = ?1, status = ?2, updated_at = ?3, version = ?4 WHERE id = ?5 AND version = ?6",
            params![
                process_id.map(|id| id.to_string()),
                encode_run_status(status),
                now.to_rfc3339(),
                next_version,
                run_id.to_string(),
                expected_version,
            ],
        )?;
        let updated = BotRun {
            process_id,
            status,
            updated_at: now,
            version: next_version,
            ..run
        };
        append_event_tx(
            &transaction,
            "run.status_changed",
            "run",
            run_id.to_string(),
            serde_json::json!({
                "status": encode_run_status(status),
                "process_id": process_id.map(|id| id.to_string()),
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
