use super::*;

impl Database {
    pub fn list_events_after(&self, sequence: i64) -> Result<Vec<DomainEvent>, StorageError> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT sequence, id, name, entity_kind, entity_id, payload, occurred_at FROM events WHERE sequence > ?1 ORDER BY sequence ASC",
        )?;
        let rows = statement.query_map([sequence], map_event)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    pub fn latest_event_sequence(&self) -> Result<i64, StorageError> {
        let connection = self.lock();
        connection
            .query_row("SELECT COALESCE(MAX(sequence), 0) FROM events", [], |row| {
                row.get(0)
            })
            .map_err(StorageError::from)
    }

    pub(crate) fn notify_events(&self) {
        if let Ok(sequence) = self.latest_event_sequence() {
            self.event_updates.send_replace(sequence);
        }
    }

    pub fn get_command_receipt(
        &self,
        request_id: Uuid,
    ) -> Result<Option<serde_json::Value>, StorageError> {
        let connection = self.lock();
        connection
            .query_row(
                "SELECT response FROM command_receipts WHERE request_id = ?1",
                [request_id.to_string()],
                |row| {
                    let response: String = row.get(0)?;
                    serde_json::from_str(&response).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            response.len(),
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })
                },
            )
            .optional()
            .map_err(StorageError::from)
    }

    pub fn save_command_receipt(
        &self,
        request_id: Uuid,
        response: &serde_json::Value,
    ) -> Result<(), StorageError> {
        let connection = self.lock();
        connection.execute(
            "INSERT OR IGNORE INTO command_receipts (request_id, response, created_at) VALUES (?1, ?2, ?3)",
            params![
                request_id.to_string(),
                serde_json::to_string(response)?,
                Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Atomically replace a command receipt while retaining the request ID as
    /// the idempotency key. This is used to settle an in-flight receipt.
    pub fn replace_command_receipt(
        &self,
        request_id: Uuid,
        response: &serde_json::Value,
    ) -> Result<(), StorageError> {
        let connection = self.lock();
        connection.execute(
            "INSERT INTO command_receipts (request_id, response, created_at) VALUES (?1, ?2, ?3) ON CONFLICT(request_id) DO UPDATE SET response = excluded.response",
            params![request_id.to_string(), serde_json::to_string(response)?, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn record_file_changed(
        &self,
        project_id: ProjectId,
        relative_path: &str,
        sha256: &str,
        size_bytes: u64,
    ) -> Result<(), StorageError> {
        let now = Utc::now();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        append_event_tx(
            &transaction,
            "file.changed",
            "project",
            project_id.to_string(),
            serde_json::json!({
                "path": relative_path,
                "sha256": sha256,
                "size_bytes": size_bytes,
            }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(())
    }

    pub fn record_file_deleted(
        &self,
        project_id: ProjectId,
        relative_path: &str,
        sha256: &str,
        size_bytes: u64,
    ) -> Result<(), StorageError> {
        let now = Utc::now();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        append_event_tx(
            &transaction,
            "file.deleted",
            "project",
            project_id.to_string(),
            serde_json::json!({
                "path": relative_path,
                "sha256": sha256,
                "size_bytes": size_bytes,
            }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(())
    }

    pub fn record_directory_created(
        &self,
        project_id: ProjectId,
        relative_path: &str,
    ) -> Result<(), StorageError> {
        let now = Utc::now();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        append_event_tx(
            &transaction,
            "directory.created",
            "project",
            project_id.to_string(),
            serde_json::json!({ "path": relative_path }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(())
    }

    pub fn record_file_transferred(
        &self,
        project_id: ProjectId,
        event_name: &str,
        source_path: &str,
        destination_path: &str,
        sha256: &str,
        size_bytes: u64,
    ) -> Result<(), StorageError> {
        let now = Utc::now();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        append_event_tx(
            &transaction,
            event_name,
            "project",
            project_id.to_string(),
            serde_json::json!({
                "source": source_path,
                "destination": destination_path,
                "sha256": sha256,
                "size_bytes": size_bytes,
            }),
            now,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::append_event_tx;
    use crate::events::EVENT_SNAPSHOT_REASON_CURSOR_TOO_OLD;
    use serde_json::json;

    fn append_events(database: &Database, count: usize) {
        let mut connection = database.lock();
        let transaction = connection.transaction().expect("event transaction opens");
        for index in 0..count {
            append_event_tx(
                &transaction,
                "test.event",
                "test",
                format!("entity-{index}"),
                json!({ "index": index }),
                Utc::now(),
            )
            .expect("event appends");
        }
        transaction.commit().expect("event transaction commits");
    }

    #[test]
    fn list_events_after_preserves_legacy_snapshot_reads() {
        let database = Database::open_in_memory().expect("database opens");
        append_events(&database, EVENT_REPLAY_WINDOW as usize + 1);

        let page = database.event_page(0).expect("bounds page reads");
        assert!(page.snapshot_required);
        assert_eq!(page.reason(), Some(EVENT_SNAPSHOT_REASON_CURSOR_TOO_OLD));

        let stale = database
            .list_events_after(0)
            .expect("stale list cursor preserves retained events");
        assert_eq!(stale.len(), EVENT_REPLAY_WINDOW as usize);
        assert_eq!(
            stale.first().expect("first retained event").sequence,
            page.oldest_event_seq
        );

        let negative = database
            .list_events_after(-1)
            .expect("negative list cursor preserves retained events");
        assert_eq!(negative.len(), EVENT_REPLAY_WINDOW as usize);

        assert!(database
            .list_events_after(page.last_event_seq + 1)
            .expect("ahead list cursor returns no events")
            .is_empty());

        let replay = database
            .list_events_after(page.event_floor())
            .expect("floor list cursor replays retained events");
        assert_eq!(replay.len(), EVENT_REPLAY_WINDOW as usize);
        assert_eq!(
            replay.first().expect("first replay event").sequence,
            page.oldest_event_seq
        );
    }
}
