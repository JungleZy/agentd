use super::*;
use agentd_domain::{prepend_memory_fact, validate_memory_topic};
use sha2::{Digest, Sha256};

pub(crate) const MAX_BOT_MEMORY_BYTES: i64 = 256 * 1024;
const MAX_SEARCH_SNIPPET_BYTES: usize = 256;
const MAX_JOURNAL_SUMMARY_BYTES: usize = 1_024;
const MAX_JOURNAL_TASK_TITLE_BYTES: usize = 256;
const MAX_JOURNAL_QUERY_LIMIT: usize = 200;

pub(crate) fn ensure_memory_size(kind: &'static str, content: &str) -> Result<(), StorageError> {
    let size_bytes = content.len() as i64;
    if size_bytes > MAX_BOT_MEMORY_BYTES {
        return Err(StorageError::BotMemoryTooLarge {
            kind,
            size_bytes,
            max_bytes: MAX_BOT_MEMORY_BYTES,
        });
    }
    Ok(())
}

fn invalid_memory(kind: &'static str, reason: &'static str) -> StorageError {
    StorageError::InvalidBotMemory { kind, reason }
}

fn digest(content: &str) -> String {
    let hash = Sha256::digest(content.as_bytes());
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn normalize_journal_text(value: &str, max_bytes: usize) -> String {
    let mut normalized = String::with_capacity(value.len().min(max_bytes));
    for character in value.chars() {
        if character == '\r' || character == '\n' {
            normalized.push(' ');
        } else if !character.is_control() {
            normalized.push(character);
        }
    }
    let normalized = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.len() <= max_bytes {
        return normalized;
    }

    let mut end = max_bytes;
    while end > 0 && !normalized.is_char_boundary(end) {
        end -= 1;
    }
    normalized[..end].trim_end().to_string()
}

impl Database {
    /// Read journal rows without exposing note content or other sensitive fields.
    pub fn query_run_journal(
        &self,
        query: RunJournalQuery,
    ) -> Result<Vec<RunJournalEntry>, StorageError> {
        let limit = query.limit.min(MAX_JOURNAL_QUERY_LIMIT);
        if limit == 0 {
            return Ok(Vec::new());
        }
        if let Some(host_id) = query.host_id {
            let local = self.host()?.id;
            if host_id != local {
                return Err(StorageError::InvalidIdentifier(
                    "host does not match storage host".into(),
                ));
            }
        }
        let connection = self.lock();
        let mut sql = String::from("SELECT DISTINCT n.topic,n.content,n.updated_at,r.id,r.status,e.sequence FROM bot_memory_notes n JOIN bot_runs r ON n.bot_id=r.bot_id AND n.project_id=r.project_id AND instr(n.content, '[run:' || r.id || ']') > 0 LEFT JOIN events e ON e.name='bot.memory_note_saved' AND json_extract(e.payload,'$.run_id')=r.id WHERE n.topic LIKE 'journal/%'");
        let mut args: Vec<String> = Vec::new();
        for (column, value) in [
            ("r.project_id", query.project_id.map(|v| v.to_string())),
            ("r.task_id", query.task_id.map(|v| v.to_string())),
            ("r.id", query.run_id.map(|v| v.to_string())),
            ("r.bot_id", query.bot_id.map(|v| v.to_string())),
        ] {
            if let Some(value) = value {
                sql.push_str(" AND ");
                sql.push_str(column);
                sql.push_str(" = ?");
                args.push(value);
            }
        }
        sql.push_str(" ORDER BY n.updated_at DESC, COALESCE(e.sequence,0) DESC, r.id ASC LIMIT ?");
        let mut statement = connection.prepare(&sql)?;
        let mut values: Vec<&dyn rusqlite::ToSql> =
            args.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
        let limit_i64 = limit as i64;
        values.push(&limit_i64);
        let mut rows = statement.query(&*values)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let raw_topic: String = row.get(0)?;
            let topic = validate_memory_topic(&raw_topic)
                .ok()
                .filter(|v| v.starts_with("journal/"))
                .unwrap_or_else(|| "journal/legacy".to_string());
            let content: String = row.get(1)?;
            let updated: String = row.get(2)?;
            let run_id: RunId = Uuid::parse_str(&row.get::<_, String>(3)?)
                .map_err(|_| StorageError::InvalidIdentifier("malformed journal run id".into()))?;
            let status: String = row.get(4)?;
            let sequence: Option<i64> = row.get(5)?;
            let marker = format!("[run:{run_id}]");
            let line = content.lines().find(|line| line.contains(&marker));
            let timestamp = DateTime::parse_from_rfc3339(&updated)
                .map(|v| v.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now());
            let (result, failure, reconcile) = match line {
                Some(line) if line.starts_with("- [") => {
                    let value = line
                        .splitn(4, "] ")
                        .nth(3)
                        .unwrap_or("")
                        .split(&marker)
                        .next()
                        .unwrap_or("");
                    let value = normalize_journal_text(value, MAX_JOURNAL_SUMMARY_BYTES);
                    let value = value
                        .split_whitespace()
                        .map(|word| {
                            if word.starts_with('/') || word.contains("\\") {
                                "[redacted]"
                            } else {
                                word
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    if value.is_empty() {
                        (None, Some("malformed_legacy_note".into()), true)
                    } else {
                        (Some(value), None, false)
                    }
                }
                _ => (None, Some("malformed_legacy_note".into()), true),
            };
            out.push(RunJournalEntry {
                run_id,
                topic,
                timestamp,
                status,
                result,
                source_sequence: sequence.and_then(|v| u64::try_from(v).ok()),
                failure,
                needs_reconcile: reconcile,
            });
        }
        Ok(out)
    }
    pub fn update_bot_soul(
        &self,
        bot_id: BotId,
        expected_version: i64,
        soul_markdown: String,
    ) -> Result<Bot, StorageError> {
        self.update_bot_document(
            bot_id,
            expected_version,
            soul_markdown,
            "soul_markdown",
            "soul",
            "bot.soul_updated",
        )
    }

    pub fn update_bot_memory(
        &self,
        bot_id: BotId,
        expected_version: i64,
        memory_markdown: String,
    ) -> Result<Bot, StorageError> {
        self.update_bot_document(
            bot_id,
            expected_version,
            memory_markdown,
            "memory_markdown",
            "memory",
            "bot.memory_updated",
        )
    }

    fn update_bot_document(
        &self,
        bot_id: BotId,
        expected_version: i64,
        content: String,
        column: &'static str,
        kind: &'static str,
        event_name: &'static str,
    ) -> Result<Bot, StorageError> {
        ensure_memory_size(kind, &content)?;
        let hash = digest(&content);
        let size_bytes = content.len() as i64;
        let now = Utc::now();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let current = find_bot_tx(&transaction, bot_id)?.ok_or_else(|| StorageError::NotFound {
            kind: "bot",
            id: bot_id.to_string(),
        })?;
        if current.version != expected_version {
            return Err(StorageError::VersionConflict {
                kind: "bot",
                id: bot_id.to_string(),
                expected: expected_version,
                actual: current.version,
            });
        }
        let next_version = current.version + 1;
        let query = format!(
            "UPDATE bots SET {column} = ?1, updated_at = ?2, version = ?3 WHERE id = ?4 AND version = ?5"
        );
        let changed = transaction.execute(
            &query,
            params![
                content,
                now.to_rfc3339(),
                next_version,
                bot_id.to_string(),
                expected_version
            ],
        )?;
        if changed != 1 {
            return Err(StorageError::VersionConflict {
                kind: "bot",
                id: bot_id.to_string(),
                expected: expected_version,
                actual: current.version,
            });
        }
        append_event_tx(
            &transaction,
            event_name,
            "bot",
            bot_id.to_string(),
            serde_json::json!({
                "bot_id": bot_id,
                "project_id": current.project_id,
                "version": next_version,
                "sha256": hash,
                "size_bytes": size_bytes,
            }),
            now,
        )?;
        let updated = find_bot_tx(&transaction, bot_id)?.ok_or_else(|| StorageError::NotFound {
            kind: "bot",
            id: bot_id.to_string(),
        })?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(updated)
    }

    pub fn append_bot_memory_fact(
        &self,
        bot_id: BotId,
        expected_version: i64,
        fact: String,
    ) -> Result<Bot, StorageError> {
        let now = Utc::now();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let current = find_bot_tx(&transaction, bot_id)?.ok_or_else(|| StorageError::NotFound {
            kind: "bot",
            id: bot_id.to_string(),
        })?;
        if current.version != expected_version {
            return Err(StorageError::VersionConflict {
                kind: "bot",
                id: bot_id.to_string(),
                expected: expected_version,
                actual: current.version,
            });
        }
        let date = now.date_naive().format("%Y-%m-%d").to_string();
        let memory_markdown = prepend_memory_fact(&current.memory_markdown, &date, &fact)
            .map_err(|reason| invalid_memory("fact", reason))?;
        ensure_memory_size("memory", &memory_markdown)?;
        let hash = digest(&memory_markdown);
        let size_bytes = memory_markdown.len() as i64;
        let next_version = current.version + 1;
        let changed = transaction.execute(
            "UPDATE bots SET memory_markdown = ?1, updated_at = ?2, version = ?3 WHERE id = ?4 AND version = ?5",
            params![
                memory_markdown,
                now.to_rfc3339(),
                next_version,
                bot_id.to_string(),
                expected_version,
            ],
        )?;
        if changed != 1 {
            return Err(StorageError::VersionConflict {
                kind: "bot",
                id: bot_id.to_string(),
                expected: expected_version,
                actual: current.version,
            });
        }
        append_event_tx(
            &transaction,
            "bot.memory_updated",
            "bot",
            bot_id.to_string(),
            serde_json::json!({
                "bot_id": bot_id,
                "project_id": current.project_id,
                "version": next_version,
                "sha256": hash,
                "size_bytes": size_bytes,
            }),
            now,
        )?;
        let updated = find_bot_tx(&transaction, bot_id)?.ok_or_else(|| StorageError::NotFound {
            kind: "bot",
            id: bot_id.to_string(),
        })?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(updated)
    }

    /// Record one bounded, single-line entry in the bot's daily run journal.
    ///
    /// The run marker is the idempotency key. It is checked and the note
    /// update plus event append happen in one transaction so a retry cannot
    /// create a second entry or a second event.
    pub fn record_bot_run_journal(
        &self,
        run_id: RunId,
        summary: &str,
    ) -> Result<BotMemoryNote, StorageError> {
        let summary = normalize_journal_text(summary, MAX_JOURNAL_SUMMARY_BYTES);
        if summary.is_empty() {
            return Err(invalid_memory(
                "journal summary",
                "summary must be a non-empty single line",
            ));
        }

        let now = Utc::now();
        let topic = format!("journal/{}", now.format("%Y-%m-%d"));
        let marker = format!("[run:{run_id}]");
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
        let task =
            find_task_tx(&transaction, run.task_id)?.ok_or_else(|| StorageError::NotFound {
                kind: "task",
                id: run.task_id.to_string(),
            })?;
        if task.project_id != run.project_id {
            return Err(StorageError::InvalidIdentifier(
                "run and task must belong to the same project".to_string(),
            ));
        }

        if let Some(existing) = find_bot_memory_note(&transaction, run.bot_id, &topic)? {
            if existing.content.contains(&marker) {
                transaction.commit()?;
                drop(connection);
                return Ok(existing);
            }
        }

        let task_title = normalize_journal_text(&task.title, MAX_JOURNAL_TASK_TITLE_BYTES);
        let task_title = if task_title.is_empty() {
            "untitled"
        } else {
            task_title.as_str()
        };
        let line = format!(
            "- [{}] [task:{}] [status:{}] {} {}",
            now.format("%H:%MZ"),
            task_title,
            encode_run_status(run.status),
            summary,
            marker,
        );
        let existing = find_bot_memory_note(&transaction, run.bot_id, &topic)?;
        let (content, note_id, next_version, created_at) = match existing {
            Some(note) => {
                let mut content = note.content;
                if content.is_empty() {
                    content.push_str(&line);
                    content.push('\n');
                } else {
                    if !content.ends_with(['\r', '\n']) {
                        content.push('\n');
                    }
                    content.push_str(&line);
                    content.push('\n');
                }
                (content, note.id, note.version + 1, note.created_at)
            }
            None => (format!("{line}\n"), Uuid::new_v4(), 1_i64, now),
        };
        ensure_memory_size("journal", &content)?;
        let hash = digest(&content);
        let size_bytes = content.len() as i64;
        if note_id == Uuid::nil() {
            unreachable!("journal note id must not be nil");
        }
        let existing_note = find_bot_memory_note(&transaction, run.bot_id, &topic)?;
        if let Some(existing_note) = existing_note {
            transaction.execute(
                "UPDATE bot_memory_notes SET content = ?1, sha256 = ?2, size_bytes = ?3, updated_at = ?4, version = ?5 WHERE bot_id = ?6 AND topic = ?7 AND version = ?8",
                params![
                    &content,
                    &hash,
                    size_bytes,
                    now.to_rfc3339(),
                    next_version,
                    run.bot_id.to_string(),
                    &topic,
                    existing_note.version,
                ],
            )?;
        } else {
            transaction.execute(
                "INSERT INTO bot_memory_notes (id, bot_id, project_id, topic, content, sha256, size_bytes, created_at, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    note_id.to_string(),
                    run.bot_id.to_string(),
                    run.project_id.to_string(),
                    &topic,
                    &content,
                    &hash,
                    size_bytes,
                    created_at.to_rfc3339(),
                    now.to_rfc3339(),
                    next_version,
                ],
            )?;
        }
        append_event_tx(
            &transaction,
            "bot.memory_note_saved",
            "bot_memory_note",
            note_id.to_string(),
            serde_json::json!({
                "bot_id": run.bot_id,
                "project_id": run.project_id,
                "topic": topic,
                "version": next_version,
                "sha256": hash,
                "size_bytes": size_bytes,
                "run_id": run_id,
            }),
            now,
        )?;
        let note = find_bot_memory_note(&transaction, run.bot_id, &topic)?.ok_or_else(|| {
            StorageError::NotFound {
                kind: "bot memory note",
                id: format!("{}/{topic}", run.bot_id),
            }
        })?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(note)
    }

    pub fn list_bot_memory_notes(&self, bot_id: BotId) -> Result<Vec<BotMemoryNote>, StorageError> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT id, bot_id, project_id, topic, content, sha256, size_bytes, created_at, updated_at, version FROM bot_memory_notes WHERE bot_id = ?1 ORDER BY updated_at DESC, topic ASC",
        )?;
        let rows = statement.query_map([bot_id.to_string()], map_bot_memory_note)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn get_bot_memory_note<T: AsRef<str>>(
        &self,
        bot_id: BotId,
        topic: T,
    ) -> Result<BotMemoryNote, StorageError> {
        let topic = validate_memory_topic(topic.as_ref())
            .map_err(|reason| invalid_memory("topic", reason))?;
        let connection = self.lock();
        find_bot_memory_note(&connection, bot_id, &topic)?.ok_or_else(|| StorageError::NotFound {
            kind: "bot memory note",
            id: format!("{bot_id}/{topic}"),
        })
    }

    pub fn upsert_bot_memory_note<T: AsRef<str>>(
        &self,
        bot_id: BotId,
        topic: T,
        content: String,
        expected_version: Option<i64>,
    ) -> Result<BotMemoryNote, StorageError> {
        let topic = validate_memory_topic(topic.as_ref())
            .map_err(|reason| invalid_memory("topic", reason))?;
        ensure_memory_size("note", &content)?;
        let hash = digest(&content);
        let size_bytes = content.len() as i64;
        let now = Utc::now();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let bot = find_bot_tx(&transaction, bot_id)?.ok_or_else(|| StorageError::NotFound {
            kind: "bot",
            id: bot_id.to_string(),
        })?;
        let existing = find_bot_memory_note(&transaction, bot_id, &topic)?;
        let note = if let Some(existing) = existing {
            let expected = expected_version.unwrap_or(0);
            if expected != existing.version {
                return Err(StorageError::VersionConflict {
                    kind: "bot memory note",
                    id: format!("{bot_id}/{topic}"),
                    expected,
                    actual: existing.version,
                });
            }
            let next_version = existing.version + 1;
            transaction.execute(
                "UPDATE bot_memory_notes SET content = ?1, sha256 = ?2, size_bytes = ?3, updated_at = ?4, version = ?5 WHERE bot_id = ?6 AND topic = ?7 AND version = ?8",
                params![
                    &content,
                    &hash,
                    size_bytes,
                    now.to_rfc3339(),
                    next_version,
                    bot_id.to_string(),
                    &topic,
                    existing.version,
                ],
            )?;
            append_event_tx(
                &transaction,
                "bot.memory_note_saved",
                "bot_memory_note",
                existing.id.to_string(),
                serde_json::json!({
                    "bot_id": bot_id,
                    "project_id": bot.project_id,
                    "topic": topic,
                    "version": next_version,
                    "sha256": hash,
                    "size_bytes": size_bytes,
                }),
                now,
            )?;
            find_bot_memory_note(&transaction, bot_id, &topic)?.ok_or_else(|| {
                StorageError::NotFound {
                    kind: "bot memory note",
                    id: format!("{bot_id}/{topic}"),
                }
            })?
        } else {
            if let Some(expected) = expected_version {
                return Err(StorageError::VersionConflict {
                    kind: "bot memory note",
                    id: format!("{bot_id}/{topic}"),
                    expected,
                    actual: 0,
                });
            }
            let id = Uuid::new_v4();
            transaction.execute(
                "INSERT INTO bot_memory_notes (id, bot_id, project_id, topic, content, sha256, size_bytes, created_at, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    id.to_string(),
                    bot_id.to_string(),
                    bot.project_id.to_string(),
                    &topic,
                    &content,
                    &hash,
                    size_bytes,
                    now.to_rfc3339(),
                    now.to_rfc3339(),
                    1_i64,
                ],
            )?;
            append_event_tx(
                &transaction,
                "bot.memory_note_saved",
                "bot_memory_note",
                id.to_string(),
                serde_json::json!({
                    "bot_id": bot_id,
                    "project_id": bot.project_id,
                    "topic": topic,
                    "version": 1_i64,
                    "sha256": hash,
                    "size_bytes": size_bytes,
                }),
                now,
            )?;
            find_bot_memory_note(&transaction, bot_id, &topic)?.ok_or_else(|| {
                StorageError::NotFound {
                    kind: "bot memory note",
                    id: format!("{bot_id}/{topic}"),
                }
            })?
        };
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(note)
    }

    pub fn delete_bot_memory_note<T: AsRef<str>>(
        &self,
        bot_id: BotId,
        topic: T,
        expected_version: i64,
    ) -> Result<(), StorageError> {
        let topic = validate_memory_topic(topic.as_ref())
            .map_err(|reason| invalid_memory("topic", reason))?;
        let now = Utc::now();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let note = find_bot_memory_note(&transaction, bot_id, &topic)?.ok_or_else(|| {
            StorageError::NotFound {
                kind: "bot memory note",
                id: format!("{bot_id}/{topic}"),
            }
        })?;
        if note.version != expected_version {
            return Err(StorageError::VersionConflict {
                kind: "bot memory note",
                id: format!("{bot_id}/{topic}"),
                expected: expected_version,
                actual: note.version,
            });
        }
        transaction.execute(
            "DELETE FROM bot_memory_notes WHERE bot_id = ?1 AND topic = ?2 AND version = ?3",
            params![bot_id.to_string(), &topic, expected_version],
        )?;
        append_event_tx(
            &transaction,
            "bot.memory_note_deleted",
            "bot_memory_note",
            note.id.to_string(),
            serde_json::json!({
                "bot_id": bot_id,
                "project_id": note.project_id,
                "topic": topic,
                "version": note.version,
            }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(())
    }

    pub fn search_bot_memory<T: AsRef<str>>(
        &self,
        bot_id: BotId,
        query: T,
        limit: usize,
    ) -> Result<Vec<BotMemorySearchHit>, StorageError> {
        let limit = limit.clamp(1, 50);
        let bot = self.get_bot(bot_id)?;
        let needle = query.as_ref().to_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let mut hits = Vec::new();
        for (line_index, line) in bot.memory_markdown.lines().enumerate() {
            if line.to_lowercase().contains(&needle) {
                hits.push(BotMemorySearchHit {
                    source: BotMemorySearchSource::MainMemory,
                    line_number: line_index + 1,
                    snippet: bounded_snippet(line),
                });
                if hits.len() >= limit {
                    return Ok(hits);
                }
            }
        }

        for note in self.list_bot_memory_notes(bot_id)? {
            for (line_index, line) in note.content.lines().enumerate() {
                if line.to_lowercase().contains(&needle) {
                    hits.push(BotMemorySearchHit {
                        source: BotMemorySearchSource::Note {
                            topic: note.topic.clone(),
                        },
                        line_number: line_index + 1,
                        snippet: bounded_snippet(line),
                    });
                    if hits.len() >= limit {
                        return Ok(hits);
                    }
                }
            }
        }
        Ok(hits)
    }
}

fn find_bot_memory_note(
    connection: &Connection,
    bot_id: BotId,
    topic: &str,
) -> Result<Option<BotMemoryNote>, StorageError> {
    connection
        .query_row(
            "SELECT id, bot_id, project_id, topic, content, sha256, size_bytes, created_at, updated_at, version FROM bot_memory_notes WHERE bot_id = ?1 AND topic = ?2",
            params![bot_id.to_string(), topic],
            map_bot_memory_note,
        )
        .optional()
        .map_err(StorageError::from)
}

fn map_bot_memory_note(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotMemoryNote> {
    Ok(BotMemoryNote {
        id: parse_uuid(row.get::<_, String>(0)?)?,
        bot_id: parse_uuid(row.get::<_, String>(1)?)?,
        project_id: parse_uuid(row.get::<_, String>(2)?)?,
        topic: row.get(3)?,
        content: row.get(4)?,
        sha256: row.get(5)?,
        size_bytes: row.get(6)?,
        created_at: parse_time(row.get::<_, String>(7)?)?,
        updated_at: parse_time(row.get::<_, String>(8)?)?,
        version: row.get(9)?,
    })
}

fn bounded_snippet(line: &str) -> String {
    if line.len() <= MAX_SEARCH_SNIPPET_BYTES {
        return line.to_string();
    }
    const ELLIPSIS_BYTES: usize = 3;
    let content_limit = MAX_SEARCH_SNIPPET_BYTES.saturating_sub(ELLIPSIS_BYTES);
    let mut end = 0;
    for (index, character) in line.char_indices() {
        let next = index + character.len_utf8();
        if next > content_limit {
            break;
        }
        end = next;
    }
    format!("{}…", &line[..end])
}
