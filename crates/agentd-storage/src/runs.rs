use super::*;

impl Database {
    pub fn recover_unsettled_runs(&self) -> Result<usize, StorageError> {
        self.recover_unsettled_runs_with_effects()
            .map(|(recovered_runs, _)| recovered_runs)
    }

    /// Recover both interrupted runs and effects that were claimed before a
    /// host restart. The tuple is `(runs, outbox_effects)` for startup logs.
    pub fn recover_unsettled_runs_with_effects(&self) -> Result<(usize, usize), StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let mut statement = transaction.prepare(
            "SELECT id, project_id, task_id, bot_id, agent_kind, worktree_path, process_id, status, created_at, updated_at, version FROM bot_runs WHERE status IN ('starting', 'running', 'waiting_user', 'cancel_requested') ORDER BY created_at ASC",
        )?;
        let runs = statement
            .query_map([], map_run)?
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        let mut recovered = 0_usize;
        for run in runs {
            let next_status = match run.status {
                RunStatus::CancelRequested => RunStatus::Cancelled,
                RunStatus::Starting | RunStatus::Running | RunStatus::WaitingUser => {
                    RunStatus::Failed
                }
                _ => continue,
            };
            let now = Utc::now();
            let next_version = run.version + 1;
            transaction.execute(
                "UPDATE bot_runs SET process_id = NULL, status = ?1, updated_at = ?2, version = ?3 WHERE id = ?4 AND version = ?5",
                params![
                    encode_run_status(next_status),
                    now.to_rfc3339(),
                    next_version,
                    run.id.to_string(),
                    run.version,
                ],
            )?;
            append_event_tx(
                &transaction,
                "run.status_changed",
                "run",
                run.id.to_string(),
                serde_json::json!({
                    "status": encode_run_status(next_status),
                    "reason": "host_restarted",
                    "version": next_version,
                }),
                now,
            )?;

            if let Some(task) = find_task_tx(&transaction, run.task_id)? {
                let task_status = match task.status {
                    TaskStatus::Dispatching | TaskStatus::Running => task
                        .status
                        .can_transition_to(TaskStatus::Failed)
                        .then_some(TaskStatus::Failed),
                    TaskStatus::WaitingUser | TaskStatus::CancelRequested => {
                        if task.status.can_transition_to(TaskStatus::Cancelled) {
                            Some(TaskStatus::Cancelled)
                        } else if task.status.can_transition_to(TaskStatus::Failed) {
                            Some(TaskStatus::Failed)
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                if let Some(task_status) = task_status {
                    let task_version = task.version + 1;
                    transaction.execute(
                        "UPDATE tasks SET status = ?1, updated_at = ?2, version = ?3 WHERE id = ?4 AND version = ?5",
                        params![
                            encode_task_status(task_status),
                            now.to_rfc3339(),
                            task_version,
                            task.id.to_string(),
                            task.version,
                        ],
                    )?;
                    append_event_tx(
                        &transaction,
                        "task.status_changed",
                        "task",
                        task.id.to_string(),
                        serde_json::json!({
                            "from": encode_task_status(task.status),
                            "to": encode_task_status(task_status),
                            "reason": "host_restarted",
                            "version": task_version,
                        }),
                        now,
                    )?;
                }
            }

            if let Some(worktree_path) = run.worktree_path.as_deref() {
                let worktree = transaction
                    .query_row(
                        "SELECT id, project_id, task_id, path, branch, status, created_at, updated_at, version FROM worktrees WHERE project_id = ?1 AND path = ?2 AND status = 'active' LIMIT 1",
                        params![run.project_id.to_string(), worktree_path],
                        map_worktree,
                    )
                    .optional()?;
                if let Some(worktree) = worktree {
                    let worktree_version = worktree.version + 1;
                    transaction.execute(
                        "UPDATE worktrees SET status = ?1, updated_at = ?2, version = ?3 WHERE id = ?4 AND version = ?5",
                        params![
                            encode_worktree_status(agentd_domain::WorktreeStatus::Retained),
                            now.to_rfc3339(),
                            worktree_version,
                            worktree.id.to_string(),
                            worktree.version,
                        ],
                    )?;
                    append_event_tx(
                        &transaction,
                        "worktree.status_changed",
                        "worktree",
                        worktree.id.to_string(),
                        serde_json::json!({
                            "status": encode_worktree_status(agentd_domain::WorktreeStatus::Retained),
                            "reason": "host_restarted",
                            "version": worktree_version,
                        }),
                        now,
                    )?;
                }
            }

            recovered += 1;
        }
        let recovered_effects = Database::recover_unsettled_outbox_effects_tx(&transaction)?;
        transaction.commit()?;
        drop(connection);
        if recovered > 0 || recovered_effects > 0 {
            self.notify_events();
        }
        Ok((recovered, recovered_effects))
    }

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

    /// Bind a newly provisioned managed Worktree to a queued Run. The update
    /// uses the Run version to avoid replacing a worker's concurrent change.
    pub fn bind_run_worktree(
        &self,
        run_id: agentd_domain::RunId,
        expected_version: i64,
        worktree_path: String,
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
        if run.status != RunStatus::Queued {
            return Err(StorageError::InvalidIdentifier(
                "only queued runs can be bound to a worktree".to_string(),
            ));
        }
        let now = Utc::now();
        let next_version = run.version + 1;
        transaction.execute(
            "UPDATE bot_runs SET worktree_path = ?1, updated_at = ?2, version = ?3 WHERE id = ?4 AND version = ?5",
            params![
                &worktree_path,
                now.to_rfc3339(),
                next_version,
                run_id.to_string(),
                expected_version,
            ],
        )?;
        let updated = BotRun {
            worktree_path: Some(worktree_path),
            updated_at: now,
            version: next_version,
            ..run
        };
        append_event_tx(
            &transaction,
            "run.worktree_bound",
            "run",
            run_id.to_string(),
            serde_json::json!({
                "worktree_bound": true,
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
