use super::*;

impl Database {
    pub fn create_task(
        &self,
        project_id: ProjectId,
        title: String,
        description: String,
        assignee_bot_id: Option<BotId>,
    ) -> Result<Task, StorageError> {
        let now = Utc::now();
        let task = Task {
            id: Uuid::new_v4(),
            project_id,
            title,
            description,
            status: TaskStatus::Backlog,
            delivery_status: DeliveryStatus::None,
            assignee_bot_id,
            merge_policy_override: None,
            created_at: now,
            updated_at: now,
            version: 1,
        };
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        if let Some(bot_id) = task.assignee_bot_id {
            let bot_project: Option<String> = transaction
                .query_row(
                    "SELECT project_id FROM bots WHERE id = ?1",
                    [bot_id.to_string()],
                    |row| row.get(0),
                )
                .optional()?;
            if bot_project.as_deref() != Some(&project_id.to_string()) {
                return Err(StorageError::InvalidIdentifier(
                    "assignee bot does not belong to project".to_string(),
                ));
            }
        }
        transaction.execute(
            "INSERT INTO tasks (id, project_id, title, description, status, delivery_status, assignee_bot_id, merge_policy_override, created_at, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                task.id.to_string(),
                task.project_id.to_string(),
                &task.title,
                &task.description,
                encode_task_status(task.status),
                encode_delivery_status(task.delivery_status),
                task.assignee_bot_id.map(|id| id.to_string()),
                task.merge_policy_override.map(encode_merge_policy),
                task.created_at.to_rfc3339(),
                task.updated_at.to_rfc3339(),
                task.version,
            ],
        )?;
        append_event_tx(
            &transaction,
            "task.created",
            "task",
            task.id.to_string(),
            serde_json::to_value(&task)?,
            task.created_at,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(task)
    }

    pub fn list_tasks(&self, project_id: ProjectId) -> Result<Vec<Task>, StorageError> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT id, project_id, title, description, status, delivery_status, assignee_bot_id, merge_policy_override, created_at, updated_at, version FROM tasks WHERE project_id = ?1 ORDER BY created_at ASC",
        )?;
        let rows = statement.query_map([project_id.to_string()], map_task)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn update_task_merge_policy(
        &self,
        task_id: TaskId,
        expected_version: i64,
        override_policy: Option<agentd_domain::MergePolicy>,
    ) -> Result<Task, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let task = find_task_tx(&transaction, task_id)?.ok_or_else(|| StorageError::NotFound {
            kind: "task",
            id: task_id.to_string(),
        })?;
        if task.version != expected_version {
            return Err(StorageError::VersionConflict {
                kind: "task",
                id: task_id.to_string(),
                expected: expected_version,
                actual: task.version,
            });
        }
        let now = Utc::now();
        let next_version = task.version + 1;
        transaction.execute(
            "UPDATE tasks SET merge_policy_override = ?1, updated_at = ?2, version = ?3 WHERE id = ?4 AND version = ?5",
            params![
                override_policy.map(encode_merge_policy),
                now.to_rfc3339(),
                next_version,
                task_id.to_string(),
                expected_version,
            ],
        )?;
        let updated = Task {
            merge_policy_override: override_policy,
            updated_at: now,
            version: next_version,
            ..task
        };
        append_event_tx(
            &transaction,
            "task.policy_updated",
            "task",
            task_id.to_string(),
            serde_json::json!({
                "merge_policy_override": override_policy.map(encode_merge_policy),
                "version": next_version,
            }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(updated)
    }

    pub fn get_task(&self, task_id: TaskId) -> Result<Task, StorageError> {
        let connection = self.lock();
        find_task(&connection, task_id)?.ok_or_else(|| StorageError::NotFound {
            kind: "task",
            id: task_id.to_string(),
        })
    }

    pub fn add_task_dependency(
        &self,
        task_id: TaskId,
        depends_on_task_id: TaskId,
    ) -> Result<TaskDependency, StorageError> {
        if task_id == depends_on_task_id {
            return Err(StorageError::DependencyCycle);
        }
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let task = find_task_tx(&transaction, task_id)?.ok_or_else(|| StorageError::NotFound {
            kind: "task",
            id: task_id.to_string(),
        })?;
        let dependency = find_task_tx(&transaction, depends_on_task_id)?.ok_or_else(|| {
            StorageError::NotFound {
                kind: "task",
                id: depends_on_task_id.to_string(),
            }
        })?;
        if task.project_id != dependency.project_id {
            return Err(StorageError::InvalidIdentifier(
                "task dependencies must stay within one project".to_string(),
            ));
        }
        let creates_cycle: i64 = transaction.query_row(
            "WITH RECURSIVE reachable(task_id) AS (SELECT ?1 UNION SELECT depends_on_task_id FROM task_dependencies JOIN reachable ON task_dependencies.task_id = reachable.task_id) SELECT EXISTS(SELECT 1 FROM reachable WHERE task_id = ?2)",
            params![depends_on_task_id.to_string(), task_id.to_string()],
            |row| row.get(0),
        )?;
        if creates_cycle != 0 {
            return Err(StorageError::DependencyCycle);
        }
        let changed = transaction.execute(
            "INSERT OR IGNORE INTO task_dependencies (task_id, depends_on_task_id) VALUES (?1, ?2)",
            params![task_id.to_string(), depends_on_task_id.to_string()],
        )?;
        if changed != 0 {
            append_event_tx(
                &transaction,
                "task.dependency_added",
                "task",
                task_id.to_string(),
                serde_json::json!({
                    "task_id": task_id,
                    "depends_on_task_id": depends_on_task_id,
                }),
                Utc::now(),
            )?;
        }
        transaction.commit()?;
        drop(connection);
        if changed != 0 {
            self.notify_events();
        }
        Ok(TaskDependency {
            task_id,
            depends_on_task_id,
        })
    }

    pub fn list_task_dependencies(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<TaskDependency>, StorageError> {
        let connection = self.lock();
        let task_exists: i64 = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE id = ?1)",
            [task_id.to_string()],
            |row| row.get(0),
        )?;
        if task_exists == 0 {
            return Err(StorageError::NotFound {
                kind: "task",
                id: task_id.to_string(),
            });
        }
        let mut statement = connection.prepare(
            "SELECT task_id, depends_on_task_id FROM task_dependencies WHERE task_id = ?1 ORDER BY depends_on_task_id ASC",
        )?;
        let rows = statement.query_map([task_id.to_string()], |row| {
            let task_id: String = row.get(0)?;
            let depends_on_task_id: String = row.get(1)?;
            Ok(TaskDependency {
                task_id: task_id.parse().map_err(|_| {
                    rusqlite::Error::InvalidColumnType(
                        0,
                        "task_id".to_string(),
                        rusqlite::types::Type::Text,
                    )
                })?,
                depends_on_task_id: depends_on_task_id.parse().map_err(|_| {
                    rusqlite::Error::InvalidColumnType(
                        1,
                        "depends_on_task_id".to_string(),
                        rusqlite::types::Type::Text,
                    )
                })?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn assign_task(
        &self,
        task_id: TaskId,
        expected_version: i64,
        assignee_bot_id: Option<BotId>,
    ) -> Result<Task, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let task = find_task_tx(&transaction, task_id)?.ok_or_else(|| StorageError::NotFound {
            kind: "task",
            id: task_id.to_string(),
        })?;
        if task.version != expected_version {
            return Err(StorageError::VersionConflict {
                kind: "task",
                id: task_id.to_string(),
                expected: expected_version,
                actual: task.version,
            });
        }
        if let Some(bot_id) = assignee_bot_id {
            let bot_project: Option<String> = transaction
                .query_row(
                    "SELECT project_id FROM bots WHERE id = ?1",
                    [bot_id.to_string()],
                    |row| row.get(0),
                )
                .optional()?;
            if bot_project.as_deref() != Some(&task.project_id.to_string()) {
                return Err(StorageError::InvalidIdentifier(
                    "assignee bot does not belong to task project".to_string(),
                ));
            }
        }
        if has_active_run_tx(&transaction, task_id)? {
            return Err(StorageError::TaskHasActiveRun { task_id });
        }
        let now = Utc::now();
        let next_version = task.version + 1;
        transaction.execute(
            "UPDATE tasks SET assignee_bot_id = ?1, updated_at = ?2, version = ?3 WHERE id = ?4 AND version = ?5",
            params![
                assignee_bot_id.map(|id| id.to_string()),
                now.to_rfc3339(),
                next_version,
                task_id.to_string(),
                expected_version,
            ],
        )?;
        let updated = Task {
            assignee_bot_id,
            updated_at: now,
            version: next_version,
            ..task
        };
        append_event_tx(
            &transaction,
            "task.assigned",
            "task",
            task_id.to_string(),
            serde_json::json!({
                "assignee_bot_id": assignee_bot_id,
                "version": next_version,
            }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(updated)
    }

    pub fn dispatch_task(
        &self,
        project_id: ProjectId,
        task_id: TaskId,
        bot_id: BotId,
        worktree_path: Option<String>,
    ) -> Result<(Task, BotRun), StorageError> {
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
        if task.project_id != project_id || bot.project_id != project_id {
            return Err(StorageError::InvalidIdentifier(
                "task, bot, and project must belong to the same project".to_string(),
            ));
        }
        if task.assignee_bot_id != Some(bot_id) {
            return Err(StorageError::InvalidIdentifier(
                "bot is not assigned to task".to_string(),
            ));
        }
        if task.status != TaskStatus::Ready {
            return Err(StorageError::TaskNotReady {
                status: task.status,
            });
        }
        if has_unfinished_dependencies_tx(&transaction, task_id)? {
            return Err(StorageError::DependenciesNotComplete);
        }
        if has_active_run_tx(&transaction, task_id)? {
            return Err(StorageError::TaskHasActiveRun { task_id });
        }
        let now = Utc::now();
        let task_version = task.version + 1;
        transaction.execute(
            "UPDATE tasks SET status = ?1, updated_at = ?2, version = ?3 WHERE id = ?4 AND version = ?5",
            params![
                encode_task_status(TaskStatus::Dispatching),
                now.to_rfc3339(),
                task_version,
                task_id.to_string(),
                task.version,
            ],
        )?;
        let dispatched_task = Task {
            status: TaskStatus::Dispatching,
            updated_at: now,
            version: task_version,
            ..task
        };
        append_event_tx(
            &transaction,
            "task.status_changed",
            "task",
            task_id.to_string(),
            serde_json::json!({
                "from": encode_task_status(TaskStatus::Ready),
                "to": encode_task_status(TaskStatus::Dispatching),
                "version": task_version,
            }),
            now,
        )?;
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
        enqueue_outbox_effect_tx(
            &transaction,
            "task.dispatch".to_string(),
            "task".to_string(),
            task_id.to_string(),
            serde_json::json!({
                "project_id": project_id,
                "task_id": task_id,
                "run_id": run.id,
                "bot_id": bot_id,
                "version": task_version,
            }),
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok((dispatched_task, run))
    }

    pub fn transition_delivery(
        &self,
        task_id: TaskId,
        expected_version: i64,
        next_status: DeliveryStatus,
    ) -> Result<Task, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let task = find_task_tx(&transaction, task_id)?.ok_or_else(|| StorageError::NotFound {
            kind: "task",
            id: task_id.to_string(),
        })?;
        if task.version != expected_version {
            return Err(StorageError::VersionConflict {
                kind: "task",
                id: task_id.to_string(),
                expected: expected_version,
                actual: task.version,
            });
        }
        if next_status == DeliveryStatus::Proposed
            && !matches!(task.status, TaskStatus::Review | TaskStatus::Completed)
        {
            return Err(StorageError::InvalidIdentifier(
                "delivery can only be proposed for a reviewed or completed task".to_string(),
            ));
        }
        transition_delivery_status(task.delivery_status, next_status).map_err(
            |error| match error {
                agentd_domain::DomainError::InvalidDeliveryTransition { from, to } => {
                    StorageError::InvalidDeliveryTransition { from, to }
                }
                _ => StorageError::InvalidDeliveryTransition {
                    from: task.delivery_status,
                    to: next_status,
                },
            },
        )?;
        let now = Utc::now();
        let next_version = task.version + 1;
        transaction.execute(
            "UPDATE tasks SET delivery_status = ?1, updated_at = ?2, version = ?3 WHERE id = ?4 AND version = ?5",
            params![
                encode_delivery_status(next_status),
                now.to_rfc3339(),
                next_version,
                task_id.to_string(),
                expected_version,
            ],
        )?;
        let updated = Task {
            delivery_status: next_status,
            updated_at: now,
            version: next_version,
            ..task
        };
        append_event_tx(
            &transaction,
            "task.delivery_status_changed",
            "task",
            task_id.to_string(),
            serde_json::json!({
                "from": encode_delivery_status(task.delivery_status),
                "to": encode_delivery_status(next_status),
                "version": next_version,
            }),
            now,
        )?;
        enqueue_outbox_effect_tx(
            &transaction,
            "task.delivery".to_string(),
            "task".to_string(),
            task_id.to_string(),
            serde_json::json!({
                "task_id": task_id,
                "status": encode_delivery_status(next_status),
                "version": next_version,
            }),
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(updated)
    }

    pub fn transition_task(
        &self,
        task_id: TaskId,
        expected_version: i64,
        next_status: TaskStatus,
    ) -> Result<Task, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let task = find_task_tx(&transaction, task_id)?.ok_or_else(|| StorageError::NotFound {
            kind: "task",
            id: task_id.to_string(),
        })?;
        if task.version != expected_version {
            return Err(StorageError::VersionConflict {
                kind: "task",
                id: task_id.to_string(),
                expected: expected_version,
                actual: task.version,
            });
        }
        if next_status == TaskStatus::Ready
            && has_unfinished_dependencies_tx(&transaction, task_id)?
        {
            return Err(StorageError::DependenciesNotComplete);
        }
        transition_task_status(task.status, next_status).map_err(|error| match error {
            agentd_domain::DomainError::InvalidTaskTransition { from, to } => {
                StorageError::InvalidTaskTransition { from, to }
            }
            agentd_domain::DomainError::VersionConflict { .. } => {
                StorageError::InvalidTaskTransition {
                    from: task.status,
                    to: next_status,
                }
            }
            agentd_domain::DomainError::InvalidDeliveryTransition { .. } => {
                unreachable!("task status transition cannot produce a delivery transition error")
            }
        })?;
        let now = Utc::now();
        let next_version = task.version + 1;
        transaction.execute(
            "UPDATE tasks SET status = ?1, updated_at = ?2, version = ?3 WHERE id = ?4 AND version = ?5",
            params![
                encode_task_status(next_status),
                now.to_rfc3339(),
                next_version,
                task_id.to_string(),
                expected_version,
            ],
        )?;
        let updated = Task {
            status: next_status,
            updated_at: now,
            version: next_version,
            ..task
        };
        append_event_tx(
            &transaction,
            "task.status_changed",
            "task",
            task_id.to_string(),
            serde_json::json!({
                "from": encode_task_status(task.status),
                "to": encode_task_status(next_status),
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
