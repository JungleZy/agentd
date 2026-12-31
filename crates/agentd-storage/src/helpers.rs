use super::*;

pub(crate) fn append_event_tx(
    transaction: &Transaction<'_>,
    name: &str,
    entity_kind: &str,
    entity_id: String,
    payload: Value,
    occurred_at: DateTime<Utc>,
) -> Result<(), StorageError> {
    transaction.execute(
        "INSERT INTO events (id, name, entity_kind, entity_id, payload, occurred_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            EventId::new_v4().to_string(),
            name,
            entity_kind,
            entity_id,
            serde_json::to_string(&payload)?,
            occurred_at.to_rfc3339(),
        ],
    )?;
    transaction.execute(
        "DELETE FROM events WHERE sequence <= (SELECT COALESCE(MAX(sequence) - ?1, 0) FROM events)",
        [EVENT_REPLAY_WINDOW],
    )?;
    Ok(())
}

pub(crate) fn find_task_tx(
    transaction: &Transaction<'_>,
    task_id: TaskId,
) -> Result<Option<Task>, StorageError> {
    transaction
        .query_row(
            "SELECT id, project_id, title, description, status, delivery_status, assignee_bot_id, merge_policy_override, created_at, updated_at, version FROM tasks WHERE id = ?1",
            [task_id.to_string()],
            map_task,
        )
        .optional()
        .map_err(StorageError::from)
}

pub(crate) fn find_task(
    connection: &Connection,
    task_id: TaskId,
) -> Result<Option<Task>, StorageError> {
    connection
        .query_row(
            "SELECT id, project_id, title, description, status, delivery_status, assignee_bot_id, merge_policy_override, created_at, updated_at, version FROM tasks WHERE id = ?1",
            [task_id.to_string()],
            map_task,
        )
        .optional()
        .map_err(StorageError::from)
}

pub(crate) fn has_unfinished_dependencies_tx(
    transaction: &Transaction<'_>,
    task_id: TaskId,
) -> Result<bool, StorageError> {
    let unfinished: i64 = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_dependencies JOIN tasks AS dependency ON dependency.id = task_dependencies.depends_on_task_id WHERE task_dependencies.task_id = ?1 AND dependency.status NOT IN ('completed', 'archived'))",
        [task_id.to_string()],
        |row| row.get(0),
    )?;
    Ok(unfinished != 0)
}

pub(crate) fn has_active_run_tx(
    transaction: &Transaction<'_>,
    task_id: TaskId,
) -> Result<bool, StorageError> {
    let active: i64 = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_runs WHERE task_id = ?1 AND status IN ('queued', 'starting', 'running', 'waiting_user', 'cancel_requested'))",
        [task_id.to_string()],
        |row| row.get(0),
    )?;
    Ok(active != 0)
}

pub(crate) fn find_bot_tx(
    transaction: &Transaction<'_>,
    bot_id: BotId,
) -> Result<Option<Bot>, StorageError> {
    transaction
        .query_row(
            "SELECT id, project_id, name, role, agent_kind, system_prompt, soul_markdown, memory_markdown, created_at, updated_at, version FROM bots WHERE id = ?1",
            [bot_id.to_string()],
            map_bot,
        )
        .optional()
        .map_err(StorageError::from)
}

pub(crate) fn find_bot(
    connection: &Connection,
    bot_id: BotId,
) -> Result<Option<Bot>, StorageError> {
    connection
        .query_row(
            "SELECT id, project_id, name, role, agent_kind, system_prompt, soul_markdown, memory_markdown, created_at, updated_at, version FROM bots WHERE id = ?1",
            [bot_id.to_string()],
            map_bot,
        )
        .optional()
        .map_err(StorageError::from)
}

pub(crate) fn map_project(row: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: parse_uuid(row.get::<_, String>(0)?)?,
        name: row.get(1)?,
        root_path: row.get(2)?,
        created_at: parse_time(row.get::<_, String>(3)?)?,
        updated_at: parse_time(row.get::<_, String>(4)?)?,
        version: row.get(5)?,
        merge_policy: decode_merge_policy(row.get::<_, String>(6)?)?,
        worktree_root: row.get(7)?,
    })
}

pub(crate) fn map_outbox_effect(row: &rusqlite::Row<'_>) -> rusqlite::Result<OutboxEffect> {
    Ok(OutboxEffect {
        id: parse_uuid(row.get::<_, String>(0)?)?,
        kind: row.get(1)?,
        entity_kind: row.get(2)?,
        entity_id: row.get(3)?,
        payload_json: row.get(4)?,
        status: decode_outbox_status(row.get::<_, String>(5)?)?,
        attempts: row.get(6)?,
        last_error: row.get(7)?,
        created_at: parse_time(row.get::<_, String>(8)?)?,
        updated_at: parse_time(row.get::<_, String>(9)?)?,
    })
}

pub(crate) fn map_host(row: &rusqlite::Row<'_>) -> rusqlite::Result<Host> {
    Ok(Host {
        id: parse_uuid(row.get::<_, String>(0)?)?,
        name: row.get(1)?,
        platform: row.get(2)?,
        hostname: row.get(3)?,
        created_at: parse_time(row.get::<_, String>(4)?)?,
        updated_at: parse_time(row.get::<_, String>(5)?)?,
        version: row.get(6)?,
    })
}

pub(crate) fn map_bot(row: &rusqlite::Row<'_>) -> rusqlite::Result<Bot> {
    Ok(Bot {
        id: parse_uuid(row.get::<_, String>(0)?)?,
        project_id: parse_uuid(row.get::<_, String>(1)?)?,
        name: row.get(2)?,
        role: row.get(3)?,
        agent_kind: decode_agent_kind(row.get::<_, String>(4)?)?,
        system_prompt: row.get(5)?,
        soul_markdown: row.get(6)?,
        memory_markdown: row.get(7)?,
        created_at: parse_time(row.get::<_, String>(8)?)?,
        updated_at: parse_time(row.get::<_, String>(9)?)?,
        version: row.get(10)?,
    })
}

pub(crate) fn map_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: parse_uuid(row.get::<_, String>(0)?)?,
        project_id: parse_uuid(row.get::<_, String>(1)?)?,
        title: row.get(2)?,
        description: row.get(3)?,
        status: decode_task_status(row.get::<_, String>(4)?)?,
        delivery_status: decode_delivery_status(row.get::<_, String>(5)?)?,
        assignee_bot_id: row
            .get::<_, Option<String>>(6)?
            .map(parse_uuid)
            .transpose()?,
        merge_policy_override: row
            .get::<_, Option<String>>(7)?
            .map(decode_merge_policy)
            .transpose()?,
        created_at: parse_time(row.get::<_, String>(8)?)?,
        updated_at: parse_time(row.get::<_, String>(9)?)?,
        version: row.get(10)?,
    })
}

pub(crate) fn map_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotRun> {
    Ok(BotRun {
        id: parse_uuid(row.get::<_, String>(0)?)?,
        project_id: parse_uuid(row.get::<_, String>(1)?)?,
        task_id: parse_uuid(row.get::<_, String>(2)?)?,
        bot_id: parse_uuid(row.get::<_, String>(3)?)?,
        agent_kind: decode_agent_kind(row.get::<_, String>(4)?)?,
        worktree_path: row.get(5)?,
        process_id: row
            .get::<_, Option<String>>(6)?
            .map(parse_uuid)
            .transpose()?,
        status: decode_run_status(row.get::<_, String>(7)?)?,
        created_at: parse_time(row.get::<_, String>(8)?)?,
        updated_at: parse_time(row.get::<_, String>(9)?)?,
        version: row.get(10)?,
    })
}

pub(crate) fn map_worktree(row: &rusqlite::Row<'_>) -> rusqlite::Result<agentd_domain::Worktree> {
    Ok(agentd_domain::Worktree {
        id: parse_uuid(row.get::<_, String>(0)?)?,
        project_id: parse_uuid(row.get::<_, String>(1)?)?,
        task_id: row
            .get::<_, Option<String>>(2)?
            .map(parse_uuid)
            .transpose()?,
        path: row.get(3)?,
        branch: row.get(4)?,
        status: decode_worktree_status(row.get::<_, String>(5)?)?,
        created_at: parse_time(row.get::<_, String>(6)?)?,
        updated_at: parse_time(row.get::<_, String>(7)?)?,
        version: row.get(8)?,
    })
}

pub(crate) fn map_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    Ok(Message {
        id: parse_uuid(row.get::<_, String>(0)?)?,
        project_id: parse_uuid(row.get::<_, String>(1)?)?,
        task_id: row
            .get::<_, Option<String>>(2)?
            .map(parse_uuid)
            .transpose()?,
        run_id: row
            .get::<_, Option<String>>(3)?
            .map(parse_uuid)
            .transpose()?,
        sender_bot_id: row
            .get::<_, Option<String>>(4)?
            .map(parse_uuid)
            .transpose()?,
        recipient_bot_id: row
            .get::<_, Option<String>>(5)?
            .map(parse_uuid)
            .transpose()?,
        role: decode_message_role(row.get::<_, String>(6)?)?,
        source_sequence: row
            .get::<_, Option<i64>>(7)?
            .map(|sequence| sequence as u64),
        body: row.get(8)?,
        created_at: parse_time(row.get::<_, String>(9)?)?,
    })
}

pub(crate) fn decode_message_role(value: String) -> rusqlite::Result<MessageRole> {
    match value.as_str() {
        "user" => Ok(MessageRole::User),
        "agent" => Ok(MessageRole::Agent),
        "system" => Ok(MessageRole::System),
        _ => Err(rusqlite::Error::FromSqlConversionFailure(
            value.len(),
            rusqlite::types::Type::Text,
            format!("unknown message role {value}").into(),
        )),
    }
}

pub(crate) fn map_artifact(row: &rusqlite::Row<'_>) -> rusqlite::Result<Artifact> {
    Ok(Artifact {
        id: parse_uuid(row.get::<_, String>(0)?)?,
        project_id: parse_uuid(row.get::<_, String>(1)?)?,
        task_id: row
            .get::<_, Option<String>>(2)?
            .map(parse_uuid)
            .transpose()?,
        kind: row.get(3)?,
        path: row.get(4)?,
        sha256: row.get(5)?,
        mime_type: row.get(6)?,
        size_bytes: row.get(7)?,
        created_at: parse_time(row.get::<_, String>(8)?)?,
    })
}

pub(crate) fn map_artifact_upload(row: &rusqlite::Row<'_>) -> rusqlite::Result<ArtifactUpload> {
    Ok(ArtifactUpload {
        id: parse_uuid(row.get::<_, String>(0)?)?,
        project_id: parse_uuid(row.get::<_, String>(1)?)?,
        task_id: row
            .get::<_, Option<String>>(2)?
            .map(parse_uuid)
            .transpose()?,
        kind: row.get(3)?,
        mime_type: row.get(4)?,
        expected_size_bytes: row.get(5)?,
        expected_sha256: row.get(6)?,
        path: row.get(7)?,
        received_bytes: row.get(8)?,
        created_at: parse_time(row.get::<_, String>(9)?)?,
        updated_at: parse_time(row.get::<_, String>(10)?)?,
    })
}

pub(crate) fn map_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<DomainEvent> {
    Ok(DomainEvent {
        sequence: row.get(0)?,
        id: parse_uuid(row.get::<_, String>(1)?)?,
        name: row.get(2)?,
        entity_kind: row.get(3)?,
        entity_id: row.get(4)?,
        payload: serde_json::from_str(&row.get::<_, String>(5)?).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                5,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
        occurred_at: parse_time(row.get::<_, String>(6)?)?,
    })
}

pub(crate) fn parse_uuid(value: String) -> rusqlite::Result<Uuid> {
    Uuid::parse_str(&value).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}

pub(crate) fn parse_time(value: String) -> rusqlite::Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(&value)
        .map(|time| time.with_timezone(&Utc))
        .map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })
}

pub(crate) fn encode_agent_kind(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Codex => "codex",
        AgentKind::Claude => "claude",
        AgentKind::OpenCode => "opencode",
        AgentKind::Agy => "agy",
        AgentKind::Custom => "custom",
    }
}

pub(crate) fn decode_agent_kind(value: String) -> rusqlite::Result<AgentKind> {
    match value.as_str() {
        "codex" => Ok(AgentKind::Codex),
        "claude" => Ok(AgentKind::Claude),
        "opencode" => Ok(AgentKind::OpenCode),
        "agy" => Ok(AgentKind::Agy),
        "custom" => Ok(AgentKind::Custom),
        _ => Err(rusqlite::Error::InvalidColumnType(
            0,
            "agent_kind".to_string(),
            rusqlite::types::Type::Text,
        )),
    }
}

pub(crate) fn encode_merge_policy(policy: agentd_domain::MergePolicy) -> &'static str {
    match policy {
        agentd_domain::MergePolicy::Manual => "manual",
        agentd_domain::MergePolicy::AutoAfterTests => "auto_after_tests",
        agentd_domain::MergePolicy::AutoAfterReview => "auto_after_review",
        agentd_domain::MergePolicy::CoordinatorDecides => "coordinator_decides",
    }
}

pub(crate) fn decode_merge_policy(value: String) -> rusqlite::Result<agentd_domain::MergePolicy> {
    match value.as_str() {
        "manual" => Ok(agentd_domain::MergePolicy::Manual),
        "auto_after_tests" => Ok(agentd_domain::MergePolicy::AutoAfterTests),
        "auto_after_review" => Ok(agentd_domain::MergePolicy::AutoAfterReview),
        "coordinator_decides" => Ok(agentd_domain::MergePolicy::CoordinatorDecides),
        _ => Err(rusqlite::Error::InvalidColumnType(
            0,
            "merge_policy".to_string(),
            rusqlite::types::Type::Text,
        )),
    }
}

pub(crate) fn encode_task_status(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Backlog => "backlog",
        TaskStatus::Ready => "ready",
        TaskStatus::Dispatching => "dispatching",
        TaskStatus::Running => "running",
        TaskStatus::WaitingUser => "waiting_user",
        TaskStatus::Review => "review",
        TaskStatus::CancelRequested => "cancel_requested",
        TaskStatus::Cancelled => "cancelled",
        TaskStatus::Failed => "failed",
        TaskStatus::Completed => "completed",
        TaskStatus::Archived => "archived",
    }
}

pub(crate) fn decode_task_status(value: String) -> rusqlite::Result<TaskStatus> {
    match value.as_str() {
        "backlog" => Ok(TaskStatus::Backlog),
        "ready" => Ok(TaskStatus::Ready),
        "dispatching" => Ok(TaskStatus::Dispatching),
        "running" => Ok(TaskStatus::Running),
        "waiting_user" => Ok(TaskStatus::WaitingUser),
        "review" => Ok(TaskStatus::Review),
        "cancel_requested" => Ok(TaskStatus::CancelRequested),
        "cancelled" => Ok(TaskStatus::Cancelled),
        "failed" => Ok(TaskStatus::Failed),
        "completed" => Ok(TaskStatus::Completed),
        "archived" => Ok(TaskStatus::Archived),
        _ => Err(rusqlite::Error::InvalidColumnType(
            0,
            "status".to_string(),
            rusqlite::types::Type::Text,
        )),
    }
}

pub(crate) fn encode_delivery_status(status: DeliveryStatus) -> &'static str {
    match status {
        DeliveryStatus::None => "none",
        DeliveryStatus::Proposed => "proposed",
        DeliveryStatus::Approved => "approved",
        DeliveryStatus::Merging => "merging",
        DeliveryStatus::Merged => "merged",
        DeliveryStatus::Rejected => "rejected",
        DeliveryStatus::MergeFailed => "merge_failed",
    }
}

pub(crate) fn encode_outbox_status(status: OutboxStatus) -> &'static str {
    match status {
        OutboxStatus::Pending => "pending",
        OutboxStatus::Processing => "processing",
        OutboxStatus::Completed => "completed",
        OutboxStatus::Failed => "failed",
    }
}

pub(crate) fn decode_outbox_status(value: String) -> rusqlite::Result<OutboxStatus> {
    match value.as_str() {
        "pending" => Ok(OutboxStatus::Pending),
        "processing" => Ok(OutboxStatus::Processing),
        "completed" => Ok(OutboxStatus::Completed),
        "failed" => Ok(OutboxStatus::Failed),
        _ => Err(rusqlite::Error::FromSqlConversionFailure(
            value.len(),
            rusqlite::types::Type::Text,
            format!("unknown outbox status {value}").into(),
        )),
    }
}

pub(crate) fn decode_delivery_status(value: String) -> rusqlite::Result<DeliveryStatus> {
    match value.as_str() {
        "none" => Ok(DeliveryStatus::None),
        "proposed" => Ok(DeliveryStatus::Proposed),
        "approved" => Ok(DeliveryStatus::Approved),
        "merging" => Ok(DeliveryStatus::Merging),
        "merged" => Ok(DeliveryStatus::Merged),
        "rejected" => Ok(DeliveryStatus::Rejected),
        "merge_failed" => Ok(DeliveryStatus::MergeFailed),
        _ => Err(rusqlite::Error::InvalidColumnType(
            0,
            "delivery_status".to_string(),
            rusqlite::types::Type::Text,
        )),
    }
}

pub(crate) fn encode_run_status(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Queued => "queued",
        RunStatus::Starting => "starting",
        RunStatus::Running => "running",
        RunStatus::WaitingUser => "waiting_user",
        RunStatus::Completed => "completed",
        RunStatus::Failed => "failed",
        RunStatus::CancelRequested => "cancel_requested",
        RunStatus::Cancelled => "cancelled",
    }
}

pub(crate) fn decode_run_status(value: String) -> rusqlite::Result<RunStatus> {
    match value.as_str() {
        "queued" => Ok(RunStatus::Queued),
        "starting" => Ok(RunStatus::Starting),
        "running" => Ok(RunStatus::Running),
        "waiting_user" => Ok(RunStatus::WaitingUser),
        "completed" => Ok(RunStatus::Completed),
        "failed" => Ok(RunStatus::Failed),
        "cancel_requested" => Ok(RunStatus::CancelRequested),
        "cancelled" => Ok(RunStatus::Cancelled),
        _ => Err(rusqlite::Error::InvalidColumnType(
            0,
            "run_status".to_string(),
            rusqlite::types::Type::Text,
        )),
    }
}

pub(crate) fn encode_worktree_status(status: agentd_domain::WorktreeStatus) -> &'static str {
    match status {
        agentd_domain::WorktreeStatus::Provisioning => "provisioning",
        agentd_domain::WorktreeStatus::Ready => "ready",
        agentd_domain::WorktreeStatus::Active => "active",
        agentd_domain::WorktreeStatus::Review => "review",
        agentd_domain::WorktreeStatus::Retained => "retained",
        agentd_domain::WorktreeStatus::Removing => "removing",
        agentd_domain::WorktreeStatus::Removed => "removed",
        agentd_domain::WorktreeStatus::RetainedWithError => "retained_with_error",
    }
}

pub(crate) fn decode_worktree_status(
    value: String,
) -> rusqlite::Result<agentd_domain::WorktreeStatus> {
    match value.as_str() {
        "provisioning" => Ok(agentd_domain::WorktreeStatus::Provisioning),
        "ready" => Ok(agentd_domain::WorktreeStatus::Ready),
        "active" => Ok(agentd_domain::WorktreeStatus::Active),
        "review" => Ok(agentd_domain::WorktreeStatus::Review),
        "retained" => Ok(agentd_domain::WorktreeStatus::Retained),
        "removing" => Ok(agentd_domain::WorktreeStatus::Removing),
        "removed" => Ok(agentd_domain::WorktreeStatus::Removed),
        "retained_with_error" => Ok(agentd_domain::WorktreeStatus::RetainedWithError),
        _ => Err(rusqlite::Error::InvalidColumnType(
            0,
            "worktree_status".to_string(),
            rusqlite::types::Type::Text,
        )),
    }
}
