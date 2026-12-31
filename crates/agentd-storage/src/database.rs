use super::*;

impl Database {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let connection = Connection::open(path)?;
        connection.busy_timeout(std::time::Duration::from_millis(5000))?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "synchronous", "NORMAL")?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        let (event_updates, _) = watch::channel(0_i64);
        let database = Self {
            connection: Mutex::new(connection),
            event_updates,
        };
        database.migrate()?;
        database.ensure_host()?;
        database
            .event_updates
            .send_replace(database.latest_event_sequence()?);
        Ok(database)
    }

    pub fn open_in_memory() -> Result<Self, StorageError> {
        let connection = Connection::open_in_memory()?;
        connection.busy_timeout(std::time::Duration::from_millis(5000))?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        let (event_updates, _) = watch::channel(0_i64);
        let database = Self {
            connection: Mutex::new(connection),
            event_updates,
        };
        database.migrate()?;
        database.ensure_host()?;
        database
            .event_updates
            .send_replace(database.latest_event_sequence()?);
        Ok(database)
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Connection> {
        self.connection
            .lock()
            .expect("database mutex must not be poisoned")
    }

    fn migrate(&self) -> Result<(), StorageError> {
        let mut connection = self.lock();
        connection.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS projects (
                id TEXT PRIMARY KEY NOT NULL,
                name TEXT NOT NULL,
                root_path TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                version INTEGER NOT NULL DEFAULT 1,
                merge_policy TEXT NOT NULL DEFAULT 'manual',
                worktree_root TEXT
            );

            CREATE TABLE IF NOT EXISTS host_meta (
                id TEXT PRIMARY KEY NOT NULL,
                name TEXT NOT NULL,
                platform TEXT NOT NULL,
                hostname TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                version INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS bots (
                id TEXT PRIMARY KEY NOT NULL,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                role TEXT NOT NULL,
                agent_kind TEXT NOT NULL,
                system_prompt TEXT NOT NULL DEFAULT '',
                soul_markdown TEXT NOT NULL DEFAULT '',
                memory_markdown TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                version INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS bot_memory_notes (
                id TEXT PRIMARY KEY NOT NULL,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                topic TEXT NOT NULL,
                content TEXT NOT NULL,
                sha256 TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                version INTEGER NOT NULL DEFAULT 1,
                UNIQUE(bot_id, topic)
            );

            CREATE TABLE IF NOT EXISTS memory_proposals (
                id TEXT PRIMARY KEY NOT NULL, host_id TEXT NOT NULL REFERENCES host_meta(id) ON DELETE RESTRICT CHECK (trim(host_id) <> ''), project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL, run_id TEXT REFERENCES bot_runs(id) ON DELETE SET NULL,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE, summary TEXT NOT NULL, content TEXT NOT NULL,
                source_start INTEGER, source_end INTEGER, source_marker TEXT, content_hash TEXT NOT NULL,
                state TEXT NOT NULL, request_id TEXT NOT NULL UNIQUE, version INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL, updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS memory_proposals_project_idx ON memory_proposals(project_id);

            CREATE TABLE IF NOT EXISTS tasks (
                id TEXT PRIMARY KEY NOT NULL,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                title TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL,
                delivery_status TEXT NOT NULL,
                assignee_bot_id TEXT REFERENCES bots(id) ON DELETE SET NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                version INTEGER NOT NULL DEFAULT 1,
                merge_policy_override TEXT
            );

            CREATE TABLE IF NOT EXISTS task_dependencies (
                task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
                depends_on_task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
                PRIMARY KEY (task_id, depends_on_task_id),
                CHECK (task_id <> depends_on_task_id)
            );

            CREATE TABLE IF NOT EXISTS bot_runs (
                id TEXT PRIMARY KEY NOT NULL,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
                bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE RESTRICT,
                agent_kind TEXT NOT NULL,
                worktree_path TEXT,
                process_id TEXT,
                status TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                version INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS worktrees (
                id TEXT PRIMARY KEY NOT NULL,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
                path TEXT NOT NULL,
                branch TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                version INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS artifacts (
                id TEXT PRIMARY KEY NOT NULL,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
                kind TEXT NOT NULL,
                path TEXT NOT NULL,
                sha256 TEXT,
                mime_type TEXT,
                size_bytes INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS artifact_uploads (
                id TEXT PRIMARY KEY NOT NULL,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
                kind TEXT NOT NULL,
                mime_type TEXT,
                expected_size_bytes INTEGER NOT NULL,
                expected_sha256 TEXT,
                path TEXT NOT NULL,
                received_bytes INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS artifact_uploads_project_id_idx
                ON artifact_uploads(project_id);

            CREATE TABLE IF NOT EXISTS messages (
                id TEXT PRIMARY KEY NOT NULL,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
                run_id TEXT REFERENCES bot_runs(id) ON DELETE CASCADE,
                sender_bot_id TEXT REFERENCES bots(id) ON DELETE SET NULL,
                recipient_bot_id TEXT REFERENCES bots(id) ON DELETE SET NULL,
                role TEXT NOT NULL DEFAULT 'user',
                source_sequence INTEGER,
                body TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS message_deliveries (
                id TEXT PRIMARY KEY NOT NULL, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE, bot_id TEXT REFERENCES bots(id) ON DELETE SET NULL,
                task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL, run_id TEXT REFERENCES bot_runs(id) ON DELETE SET NULL,
                status TEXT NOT NULL, attempt INTEGER NOT NULL DEFAULT 0, request_id TEXT NOT NULL UNIQUE,
                version INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL, updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS message_deliveries_message_idx ON message_deliveries(message_id);
            CREATE INDEX IF NOT EXISTS message_deliveries_task_idx ON message_deliveries(task_id);
            CREATE INDEX IF NOT EXISTS message_deliveries_project_idx ON message_deliveries(project_id);
            CREATE TABLE IF NOT EXISTS human_decisions (
                id TEXT PRIMARY KEY NOT NULL, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                message_id TEXT REFERENCES messages(id) ON DELETE SET NULL, bot_id TEXT REFERENCES bots(id) ON DELETE SET NULL,
                task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL, run_id TEXT REFERENCES bot_runs(id) ON DELETE SET NULL,
                question TEXT NOT NULL, options TEXT NOT NULL, default_option TEXT, status TEXT NOT NULL DEFAULT 'pending',
                answer TEXT, request_id TEXT NOT NULL DEFAULT '', version INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL, updated_at TEXT NOT NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS human_decisions_request_idx ON human_decisions(request_id);
            CREATE INDEX IF NOT EXISTS human_decisions_project_idx ON human_decisions(project_id);
            CREATE INDEX IF NOT EXISTS human_decisions_task_idx ON human_decisions(task_id);

            CREATE TABLE IF NOT EXISTS events (
                sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                id TEXT NOT NULL UNIQUE,
                name TEXT NOT NULL,
                entity_kind TEXT NOT NULL,
                entity_id TEXT NOT NULL,
                payload TEXT NOT NULL,
                occurred_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS command_receipts (
                request_id TEXT PRIMARY KEY NOT NULL,
                response TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS operations (
                id TEXT PRIMARY KEY NOT NULL,
                request_id TEXT NOT NULL UNIQUE,
                host_id TEXT NOT NULL REFERENCES host_meta(id) ON DELETE RESTRICT,
                project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
                task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
                run_id TEXT REFERENCES bot_runs(id) ON DELETE SET NULL,
                kind TEXT NOT NULL,
                phase TEXT NOT NULL DEFAULT 'intent',
                intent_json TEXT NOT NULL,
                external_ref TEXT,
                attempt INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL,
                error_code TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                last_heartbeat TEXT,
                version INTEGER NOT NULL DEFAULT 1
            );

            CREATE INDEX IF NOT EXISTS operations_status_idx
                ON operations(status, updated_at);
            CREATE INDEX IF NOT EXISTS operations_project_id_idx
                ON operations(project_id, created_at);

            CREATE TABLE IF NOT EXISTS outbox_effects (
                id TEXT PRIMARY KEY NOT NULL,
                kind TEXT NOT NULL,
                entity_kind TEXT NOT NULL,
                entity_id TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                status TEXT NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS outbox_effects_status_idx
                ON outbox_effects(status, created_at);

            CREATE TABLE IF NOT EXISTS pairing_grants (
                id TEXT PRIMARY KEY NOT NULL,
                token_hash TEXT NOT NULL UNIQUE,
                client_name TEXT NOT NULL,
                requested_scopes TEXT NOT NULL,
                expires_at TEXT NOT NULL,
                used_at TEXT,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS remote_clients (
                id TEXT PRIMARY KEY NOT NULL,
                host_id TEXT NOT NULL REFERENCES host_meta(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                refresh_token_hash TEXT NOT NULL UNIQUE,
                granted_scopes TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                last_seen_at TEXT,
                revoked_at TEXT,
                version INTEGER NOT NULL DEFAULT 1
            );

            CREATE INDEX IF NOT EXISTS bots_project_id_idx ON bots(project_id);
            CREATE INDEX IF NOT EXISTS bot_memory_notes_bot_id_idx
                ON bot_memory_notes(bot_id, updated_at DESC, topic ASC);
            CREATE INDEX IF NOT EXISTS tasks_project_id_idx ON tasks(project_id);
            CREATE INDEX IF NOT EXISTS bot_runs_task_id_idx ON bot_runs(task_id);
            CREATE INDEX IF NOT EXISTS worktrees_project_id_idx ON worktrees(project_id);
            CREATE INDEX IF NOT EXISTS artifacts_task_id_idx ON artifacts(task_id);
            CREATE INDEX IF NOT EXISTS messages_task_id_idx ON messages(task_id);
            CREATE INDEX IF NOT EXISTS events_entity_idx ON events(entity_kind, entity_id);
            CREATE INDEX IF NOT EXISTS remote_clients_host_id_idx ON remote_clients(host_id);

            CREATE TABLE IF NOT EXISTS message_read_cursors (
                client_id TEXT NOT NULL REFERENCES remote_clients(id) ON DELETE CASCADE,
                run_id TEXT NOT NULL REFERENCES bot_runs(id) ON DELETE CASCADE,
                message_id TEXT REFERENCES messages(id) ON DELETE SET NULL,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (client_id, run_id)
            );

            CREATE INDEX IF NOT EXISTS message_read_cursors_run_id_idx
                ON message_read_cursors(run_id);
            "#,
        )?;
        ensure_project_columns(&connection)?;
        ensure_task_columns(&connection)?;
        ensure_bot_columns(&connection)?;
        ensure_message_columns(&connection)?;
        ensure_outbox_columns(&mut connection)?;
        migrate_memory_proposals(&mut connection)?;
        connection.execute_batch(
            "CREATE INDEX IF NOT EXISTS messages_run_id_idx ON messages(run_id);\n             CREATE UNIQUE INDEX IF NOT EXISTS messages_run_source_idx
                ON messages(run_id, source_sequence)
                WHERE run_id IS NOT NULL AND source_sequence IS NOT NULL;\n             ",
        )?;
        connection.execute_batch(
            "CREATE INDEX IF NOT EXISTS memory_proposals_project_idx ON memory_proposals(project_id);",
        )?;
        Ok(())
    }

    fn ensure_host(&self) -> Result<(), StorageError> {
        let connection = self.lock();
        let existing: Option<String> = connection
            .query_row("SELECT id FROM host_meta LIMIT 1", [], |row| row.get(0))
            .optional()?;
        if existing.is_some() {
            return Ok(());
        }
        let now = Utc::now();
        let name = std::env::var("AGENTD_HOST_NAME").unwrap_or_else(|_| "Local host".to_string());
        let hostname = std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".to_string());
        connection.execute(
            "INSERT INTO host_meta (id, name, platform, hostname, created_at, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                HostId::new_v4().to_string(),
                name,
                std::env::consts::OS,
                hostname,
                now.to_rfc3339(),
                now.to_rfc3339(),
                1_i64,
            ],
        )?;
        Ok(())
    }
}

const MEMORY_PROPOSAL_HOST_MIGRATION_ERROR: &str =
    "memory proposal host migration requires an unambiguous host";

fn migrate_memory_proposals(connection: &mut Connection) -> Result<(), StorageError> {
    let mut columns = connection.prepare("PRAGMA table_info(memory_proposals)")?;
    let column_info = columns
        .query_map([], |row| {
            Ok((row.get::<_, String>(1)?, row.get::<_, i64>(3)? != 0))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(columns);

    let has_host_id = column_info.iter().any(|(name, _)| name == "host_id");
    let host_id_is_not_null = column_info
        .iter()
        .find(|(name, _)| name == "host_id")
        .map(|(_, not_null)| *not_null)
        .unwrap_or(false);
    let host_fk_count: i64 = connection.query_row(
        "SELECT count(*) FROM pragma_foreign_key_list('memory_proposals')
         WHERE \"table\" = 'host_meta' AND \"from\" = 'host_id'",
        [],
        |row| row.get(0),
    )?;
    let table_sql: String = connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'memory_proposals'",
            [],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or_default();
    let has_host_check = table_sql
        .to_ascii_lowercase()
        .contains("check (trim(host_id) <> '')");

    let host_ids = {
        let mut statement = connection.prepare("SELECT id FROM host_meta ORDER BY rowid")?;
        let ids = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        ids
    };
    if host_ids
        .iter()
        .any(|host_id| Uuid::parse_str(host_id).is_err())
    {
        return Err(StorageError::InvalidIdentifier(
            MEMORY_PROPOSAL_HOST_MIGRATION_ERROR.into(),
        ));
    }

    let null_host_count: i64 = if has_host_id {
        connection.query_row(
            "SELECT count(*) FROM memory_proposals WHERE host_id IS NULL OR trim(host_id) = ''",
            [],
            |row| row.get(0),
        )?
    } else {
        connection.query_row("SELECT count(*) FROM memory_proposals", [], |row| {
            row.get(0)
        })?
    };

    let fallback_host = if null_host_count == 0 {
        None
    } else if host_ids.len() == 1 {
        Some(host_ids[0].clone())
    } else {
        return Err(StorageError::InvalidIdentifier(
            MEMORY_PROPOSAL_HOST_MIGRATION_ERROR.into(),
        ));
    };

    if has_host_id {
        let invalid_host_count: i64 = connection.query_row(
            "SELECT count(*) FROM memory_proposals AS proposal
             LEFT JOIN host_meta AS host ON host.id = trim(proposal.host_id)
             WHERE proposal.host_id IS NOT NULL
               AND trim(proposal.host_id) <> ''
               AND host.id IS NULL",
            [],
            |row| row.get(0),
        )?;
        if invalid_host_count != 0 {
            return Err(StorageError::InvalidIdentifier(
                MEMORY_PROPOSAL_HOST_MIGRATION_ERROR.into(),
            ));
        }
    }

    if host_id_is_not_null && null_host_count == 0 && host_fk_count != 0 && has_host_check {
        return Ok(());
    }

    let fallback = fallback_host.unwrap_or_default();
    let host_expression = if has_host_id {
        "COALESCE(NULLIF(trim(host_id), ''), ?1)"
    } else {
        "?1"
    };

    let transaction = connection.transaction()?;
    transaction.execute_batch(
        "CREATE TABLE memory_proposals_host_scope_new (
            id TEXT PRIMARY KEY NOT NULL,
            host_id TEXT NOT NULL REFERENCES host_meta(id) ON DELETE RESTRICT CHECK (trim(host_id) <> ''),
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
            run_id TEXT REFERENCES bot_runs(id) ON DELETE SET NULL,
            bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
            summary TEXT NOT NULL,
            content TEXT NOT NULL,
            source_start INTEGER,
            source_end INTEGER,
            source_marker TEXT,
            content_hash TEXT NOT NULL,
            state TEXT NOT NULL,
            request_id TEXT NOT NULL UNIQUE,
            version INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        )",
    )?;
    transaction.execute(
        &format!(
            "INSERT INTO memory_proposals_host_scope_new
             (id, host_id, project_id, task_id, run_id, bot_id, summary, content,
              source_start, source_end, source_marker, content_hash, state, request_id,
              version, created_at, updated_at)
             SELECT id, {host_expression}, project_id, task_id, run_id, bot_id, summary, content,
                    source_start, source_end, source_marker, content_hash, state, request_id,
                    version, created_at, updated_at
             FROM memory_proposals",
        ),
        [fallback],
    )?;
    transaction.execute_batch(
        "DROP TABLE memory_proposals;
         ALTER TABLE memory_proposals_host_scope_new RENAME TO memory_proposals;
         CREATE INDEX memory_proposals_project_idx ON memory_proposals(project_id);",
    )?;
    transaction.commit()?;
    Ok(())
}

fn ensure_project_columns(connection: &Connection) -> Result<(), StorageError> {
    let mut statement = connection.prepare("PRAGMA table_info(projects)")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    if !columns.iter().any(|column| column == "merge_policy") {
        connection.execute(
            "ALTER TABLE projects ADD COLUMN merge_policy TEXT NOT NULL DEFAULT 'manual'",
            [],
        )?;
    }
    if !columns.iter().any(|column| column == "worktree_root") {
        connection.execute("ALTER TABLE projects ADD COLUMN worktree_root TEXT", [])?;
    }
    Ok(())
}

fn ensure_task_columns(connection: &Connection) -> Result<(), StorageError> {
    let mut statement = connection.prepare("PRAGMA table_info(tasks)")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    if !columns
        .iter()
        .any(|column| column == "merge_policy_override")
    {
        connection.execute(
            "ALTER TABLE tasks ADD COLUMN merge_policy_override TEXT",
            [],
        )?;
    }
    Ok(())
}

fn ensure_bot_columns(connection: &Connection) -> Result<(), StorageError> {
    let mut statement = connection.prepare("PRAGMA table_info(bots)")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    if !columns.iter().any(|column| column == "soul_markdown") {
        connection.execute(
            "ALTER TABLE bots ADD COLUMN soul_markdown TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    if !columns.iter().any(|column| column == "memory_markdown") {
        connection.execute(
            "ALTER TABLE bots ADD COLUMN memory_markdown TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    Ok(())
}

fn ensure_message_columns(connection: &Connection) -> Result<(), StorageError> {
    let mut statement = connection.prepare("PRAGMA table_info(messages)")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    if !columns.iter().any(|column| column == "run_id") {
        connection.execute(
            "ALTER TABLE messages ADD COLUMN run_id TEXT REFERENCES bot_runs(id) ON DELETE CASCADE",
            [],
        )?;
    }
    if !columns.iter().any(|column| column == "role") {
        connection.execute(
            "ALTER TABLE messages ADD COLUMN role TEXT NOT NULL DEFAULT 'user'",
            [],
        )?;
    }
    if !columns.iter().any(|column| column == "source_sequence") {
        connection.execute(
            "ALTER TABLE messages ADD COLUMN source_sequence INTEGER",
            [],
        )?;
    }
    Ok(())
}

fn ensure_outbox_columns(connection: &mut Connection) -> Result<(), StorageError> {
    let transaction = connection.transaction()?;
    let mut statement = transaction.prepare("PRAGMA table_info(outbox_effects)")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);

    if !columns.iter().any(|column| column == "lease_id") {
        transaction.execute("ALTER TABLE outbox_effects ADD COLUMN lease_id TEXT", [])?;
    }
    if !columns.iter().any(|column| column == "lease_owner") {
        transaction.execute("ALTER TABLE outbox_effects ADD COLUMN lease_owner TEXT", [])?;
    }
    if !columns.iter().any(|column| column == "lease_expires_at") {
        transaction.execute(
            "ALTER TABLE outbox_effects ADD COLUMN lease_expires_at TEXT",
            [],
        )?;
    }
    if !columns.iter().any(|column| column == "next_attempt_at") {
        transaction.execute(
            "ALTER TABLE outbox_effects ADD COLUMN next_attempt_at TEXT",
            [],
        )?;
    }
    transaction.execute(
        "UPDATE outbox_effects
         SET last_error = CASE last_error
             WHEN 'timeout' THEN 'timeout'
             WHEN 'lease_expired' THEN 'lease_expired'
             WHEN 'temporary_failure' THEN 'temporary_failure'
             WHEN 'permanent_failure' THEN 'permanent_failure'
             WHEN 'needs_reconcile' THEN 'needs_reconcile'
             WHEN 'max_attempts' THEN 'max_attempts'
             ELSE 'effect_failed'
         END
         WHERE last_error IS NOT NULL",
        [],
    )?;
    transaction.execute(
        "UPDATE outbox_effects
         SET status = 'dead', next_attempt_at = NULL,
             lease_id = NULL, lease_owner = NULL, lease_expires_at = NULL,
             last_error = 'max_attempts'
         WHERE status = 'failed' AND attempts >= 5",
        [],
    )?;
    transaction.execute_batch(
        "CREATE INDEX IF NOT EXISTS outbox_effects_claim_idx
         ON outbox_effects(status, next_attempt_at, created_at, id);",
    )?;
    transaction.commit()?;
    Ok(())
}
