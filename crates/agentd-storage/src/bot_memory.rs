use super::*;
use agentd_domain::{prepend_memory_fact, validate_memory_topic};
use sha2::{Digest, Sha256};

pub(crate) const MAX_BOT_MEMORY_BYTES: i64 = 256 * 1024;
const MAX_SEARCH_SNIPPET_BYTES: usize = 256;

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

impl Database {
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
