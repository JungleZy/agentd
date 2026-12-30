use super::*;

const MESSAGE_COLUMNS: &str = "id, project_id, task_id, run_id, sender_bot_id, recipient_bot_id, role, source_sequence, body, created_at";

struct NewMessage {
    project_id: ProjectId,
    task_id: Option<TaskId>,
    run_id: Option<RunId>,
    sender_bot_id: Option<BotId>,
    recipient_bot_id: Option<BotId>,
    role: MessageRole,
    source_sequence: Option<u64>,
    body: String,
}

impl Database {
    pub fn create_message(
        &self,
        project_id: ProjectId,
        task_id: Option<TaskId>,
        sender_bot_id: Option<BotId>,
        recipient_bot_id: Option<BotId>,
        body: String,
    ) -> Result<Message, StorageError> {
        self.insert_message(NewMessage {
            project_id,
            task_id,
            run_id: None,
            sender_bot_id,
            recipient_bot_id,
            role: if sender_bot_id.is_some() {
                MessageRole::Agent
            } else {
                MessageRole::User
            },
            source_sequence: None,
            body,
        })
    }

    pub fn create_run_message(
        &self,
        run_id: RunId,
        role: MessageRole,
        body: String,
        source_sequence: Option<u64>,
    ) -> Result<Message, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let (project_id, task_id, bot_id): (ProjectId, Option<TaskId>, BotId) = transaction
            .query_row(
                "SELECT project_id, task_id, bot_id FROM bot_runs WHERE id = ?1",
                [run_id.to_string()],
                |row| {
                    Ok((
                        parse_uuid(row.get::<_, String>(0)?)?,
                        row.get::<_, Option<String>>(1)?
                            .map(parse_uuid)
                            .transpose()?,
                        parse_uuid(row.get::<_, String>(2)?)?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound {
                kind: "run",
                id: run_id.to_string(),
            })?;
        let message = insert_message_tx(
            &transaction,
            NewMessage {
                project_id,
                task_id,
                run_id: Some(run_id),
                sender_bot_id: (role == MessageRole::Agent).then_some(bot_id),
                recipient_bot_id: None,
                role,
                source_sequence,
                body,
            },
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(message)
    }

    pub fn list_messages(
        &self,
        project_id: ProjectId,
        task_id: Option<TaskId>,
    ) -> Result<Vec<Message>, StorageError> {
        let connection = self.lock();
        let mut statement = connection.prepare(&format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages WHERE project_id = ?1 AND (?2 IS NULL OR task_id = ?2) ORDER BY created_at ASC, id ASC"
        ))?;
        let rows = statement.query_map(
            params![project_id.to_string(), task_id.map(|id| id.to_string())],
            map_message,
        )?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn list_run_messages(&self, run_id: RunId) -> Result<Vec<Message>, StorageError> {
        let connection = self.lock();
        let mut statement = connection.prepare(&format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages WHERE run_id = ?1 ORDER BY created_at ASC, id ASC"
        ))?;
        let rows = statement.query_map([run_id.to_string()], map_message)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn list_run_messages_page(
        &self,
        run_id: RunId,
        before: Option<MessageId>,
        search: Option<&str>,
        limit: usize,
    ) -> Result<MessagePage, StorageError> {
        let connection = self.lock();
        let cursor_created_at = if let Some(before) = before {
            let cursor = connection
                .query_row(
                    "SELECT run_id, created_at FROM messages WHERE id = ?1",
                    [before.to_string()],
                    |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?)),
                )
                .optional()?
                .ok_or_else(|| StorageError::NotFound {
                    kind: "message",
                    id: before.to_string(),
                })?;
            if cursor.0.as_deref() != Some(&run_id.to_string()) {
                return Err(StorageError::InvalidIdentifier(
                    "message cursor does not belong to run".to_string(),
                ));
            }
            Some(cursor.1)
        } else {
            None
        };
        let limit = limit.clamp(1, 100);
        let pattern = search.map(|value| format!("%{}%", escape_like_pattern(value)));
        let mut statement = connection.prepare(&format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages
             WHERE run_id = ?1
               AND (?2 IS NULL OR lower(body) LIKE lower(?2) ESCAPE '\\')
               AND (?3 IS NULL OR created_at < ?3 OR (created_at = ?3 AND id < ?4))
             ORDER BY created_at DESC, id DESC LIMIT ?5"
        ))?;
        let mut rows = statement.query(params![
            run_id.to_string(),
            pattern,
            cursor_created_at,
            before.map(|id| id.to_string()),
            (limit + 1) as i64,
        ])?;
        let mut messages = Vec::new();
        while let Some(row) = rows.next()? {
            messages.push(map_message(row)?);
        }
        let next_cursor = if messages.len() > limit {
            messages.truncate(limit);
            messages.last().map(|message| message.id)
        } else {
            None
        };
        messages.reverse();
        Ok(MessagePage {
            messages,
            next_cursor,
        })
    }

    pub fn unread_run_message_count(
        &self,
        client_id: Uuid,
        run_id: RunId,
    ) -> Result<usize, StorageError> {
        let connection = self.lock();
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM messages AS message
             LEFT JOIN message_read_cursors AS cursor
               ON cursor.client_id = ?1 AND cursor.run_id = message.run_id
             LEFT JOIN messages AS marker ON marker.id = cursor.message_id
             WHERE message.run_id = ?2 AND message.role = 'agent'
               AND (cursor.message_id IS NULL
                    OR message.created_at > marker.created_at
                    OR (message.created_at = marker.created_at AND message.id > marker.id))",
            params![client_id.to_string(), run_id.to_string()],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    pub fn mark_run_messages_read(
        &self,
        client_id: Uuid,
        run_id: RunId,
        message_id: Option<MessageId>,
    ) -> Result<(), StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let client_exists: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM remote_clients WHERE id = ?1)",
            [client_id.to_string()],
            |row| row.get(0),
        )?;
        if !client_exists {
            return Err(StorageError::InvalidIdentifier(
                "read cursor client does not exist".to_string(),
            ));
        }
        let marker = if let Some(message_id) = message_id {
            let marker_run: Option<String> = transaction
                .query_row(
                    "SELECT run_id FROM messages WHERE id = ?1",
                    [message_id.to_string()],
                    |row| row.get(0),
                )
                .optional()?;
            if marker_run.as_deref() != Some(&run_id.to_string()) {
                return Err(StorageError::InvalidIdentifier(
                    "read marker does not belong to run".to_string(),
                ));
            }
            Some(message_id)
        } else {
            transaction
                .query_row(
                    "SELECT id FROM messages WHERE run_id = ?1 ORDER BY created_at DESC, id DESC LIMIT 1",
                    [run_id.to_string()],
                    |row| parse_uuid(row.get::<_, String>(0)?),
                )
                .optional()?
        };
        if let Some(marker) = marker {
            transaction.execute(
                "INSERT INTO message_read_cursors (client_id, run_id, message_id, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(client_id, run_id) DO UPDATE SET message_id = excluded.message_id, updated_at = excluded.updated_at",
                params![
                    client_id.to_string(),
                    run_id.to_string(),
                    marker.to_string(),
                    Utc::now().to_rfc3339()
                ],
            )?;
        } else {
            transaction.execute(
                "DELETE FROM message_read_cursors WHERE client_id = ?1 AND run_id = ?2",
                params![client_id.to_string(), run_id.to_string()],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    fn insert_message(&self, input: NewMessage) -> Result<Message, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let message = insert_message_tx(&transaction, input)?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(message)
    }
}

fn insert_message_tx(
    transaction: &Transaction<'_>,
    input: NewMessage,
) -> Result<Message, StorageError> {
    let NewMessage {
        project_id,
        task_id,
        run_id,
        sender_bot_id,
        recipient_bot_id,
        role,
        source_sequence,
        body,
    } = input;
    if let Some(task_id) = task_id {
        let task_project: Option<String> = transaction
            .query_row(
                "SELECT project_id FROM tasks WHERE id = ?1",
                [task_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        if task_project.as_deref() != Some(&project_id.to_string()) {
            return Err(StorageError::InvalidIdentifier(
                "task does not belong to project".to_string(),
            ));
        }
    }
    if let Some(run_id) = run_id {
        let run_project: Option<String> = transaction
            .query_row(
                "SELECT project_id FROM bot_runs WHERE id = ?1",
                [run_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        if run_project.as_deref() != Some(&project_id.to_string()) {
            return Err(StorageError::InvalidIdentifier(
                "run does not belong to project".to_string(),
            ));
        }
        if let Some(source_sequence) = source_sequence {
            let source_sequence = i64::try_from(source_sequence).map_err(|_| {
                StorageError::InvalidIdentifier("message source sequence is too large".to_string())
            })?;
            if let Some(existing) = transaction
                .query_row(
                    &format!("SELECT {MESSAGE_COLUMNS} FROM messages WHERE run_id = ?1 AND source_sequence = ?2"),
                    params![run_id.to_string(), source_sequence],
                    map_message,
                )
                .optional()?
            {
                return Ok(existing);
            }
        }
    }
    for bot_id in [sender_bot_id, recipient_bot_id].into_iter().flatten() {
        let bot_project: Option<String> = transaction
            .query_row(
                "SELECT project_id FROM bots WHERE id = ?1",
                [bot_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        if bot_project.as_deref() != Some(&project_id.to_string()) {
            return Err(StorageError::InvalidIdentifier(
                "bot does not belong to project".to_string(),
            ));
        }
    }
    let now = Utc::now();
    let message = Message {
        id: MessageId::new_v4(),
        project_id,
        task_id,
        run_id,
        sender_bot_id,
        recipient_bot_id,
        role: role.clone(),
        source_sequence,
        body,
        created_at: now,
    };
    let source_sequence_i64 = source_sequence
        .map(i64::try_from)
        .transpose()
        .map_err(|_| {
            StorageError::InvalidIdentifier("message source sequence is too large".to_string())
        })?;
    transaction.execute(
        "INSERT INTO messages (id, project_id, task_id, run_id, sender_bot_id, recipient_bot_id, role, source_sequence, body, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            message.id.to_string(),
            project_id.to_string(),
            task_id.map(|id| id.to_string()),
            run_id.map(|id| id.to_string()),
            sender_bot_id.map(|id| id.to_string()),
            recipient_bot_id.map(|id| id.to_string()),
            message_role_name(&role),
            source_sequence_i64,
            &message.body,
            now.to_rfc3339(),
        ],
    )?;
    append_event_tx(
        transaction,
        "message.created",
        "message",
        message.id.to_string(),
        serde_json::json!({
            "project_id": project_id,
            "task_id": task_id,
            "run_id": run_id,
            "sender_bot_id": sender_bot_id,
            "recipient_bot_id": recipient_bot_id,
            "role": message_role_name(&role),
            "source_sequence": source_sequence,
            "created_at": now,
        }),
        now,
    )?;
    Ok(message)
}

fn message_role_name(role: &MessageRole) -> &'static str {
    match role {
        MessageRole::User => "user",
        MessageRole::Agent => "agent",
        MessageRole::System => "system",
    }
}

fn escape_like_pattern(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}
