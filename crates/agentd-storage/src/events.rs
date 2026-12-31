use crate::{
    map_event, map_host, map_project, map_run, map_task, map_worktree, Database, StorageError,
};
use agentd_domain::{
    AgentKind, BotId, BotRun, DomainEvent, Host, Project, ProjectId, Task, Worktree,
};
use chrono::{DateTime, Utc};
use rusqlite::params;
use serde::Serialize;
use tokio::sync::watch;
use uuid::Uuid;

pub const EVENT_REPLAY_WINDOW: i64 = 1_024;
pub const EVENT_PAGE_SIZE: i64 = 256;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SnapshotBot {
    pub id: BotId,
    pub project_id: ProjectId,
    pub name: String,
    pub role: String,
    pub agent_kind: AgentKind,
    pub has_soul: bool,
    pub has_memory: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub version: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Snapshot {
    pub host: Host,
    pub projects: Vec<Project>,
    pub bots: Vec<SnapshotBot>,
    pub tasks: Vec<Task>,
    pub runs: Vec<BotRun>,
    pub worktrees: Vec<Worktree>,
    pub last_event_seq: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct EventPage {
    pub events: Vec<DomainEvent>,
    pub last_event_seq: i64,
    pub snapshot_required: bool,
    pub oldest_event_seq: i64,
    /// A stable reason is included whenever the cursor cannot be replayed.
    ///
    /// The cursor floor is the sequence immediately before the oldest retained
    /// event. A cursor at the floor is valid and returns that oldest event.
    pub snapshot_reason: Option<String>,
}

pub const EVENT_SNAPSHOT_REASON_INVALID_CURSOR: &str = "invalid_cursor";
pub const EVENT_SNAPSHOT_REASON_CURSOR_TOO_OLD: &str = "cursor_too_old";
pub const EVENT_SNAPSHOT_REASON_CURSOR_AHEAD: &str = "cursor_ahead";

impl EventPage {
    /// Return the lowest cursor that can be replayed without a snapshot.
    pub fn event_floor(&self) -> i64 {
        if self.oldest_event_seq > 0 {
            self.oldest_event_seq - 1
        } else {
            0
        }
    }

    /// Return the reason associated with a snapshot requirement, if any.
    pub fn reason(&self) -> Option<&str> {
        self.snapshot_reason.as_deref()
    }
}

pub(crate) fn event_bounds(connection: &rusqlite::Connection) -> Result<(i64, i64), StorageError> {
    connection
        .query_row(
            "SELECT COALESCE(MIN(sequence), 0), COALESCE(MAX(sequence), 0) FROM events",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(StorageError::from)
}

/// Classify a cursor against one event-window snapshot.
///
/// The floor is `oldest_event_seq - 1`, which preserves the first retained
/// event for a client whose cursor is immediately before it. Negative cursors
/// are malformed even when they would also be below that floor.
pub(crate) fn event_cursor_reason(
    after: i64,
    oldest_event_seq: i64,
    last_event_seq: i64,
) -> Option<&'static str> {
    if after < 0 {
        Some(EVENT_SNAPSHOT_REASON_INVALID_CURSOR)
    } else if after > last_event_seq {
        Some(EVENT_SNAPSHOT_REASON_CURSOR_AHEAD)
    } else if oldest_event_seq > 0 && after < oldest_event_seq.saturating_sub(1) {
        Some(EVENT_SNAPSHOT_REASON_CURSOR_TOO_OLD)
    } else {
        None
    }
}

impl Database {
    pub fn snapshot(&self) -> Result<Snapshot, StorageError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;

        let host = transaction.query_row(
            "SELECT id, name, platform, hostname, created_at, updated_at, version FROM host_meta LIMIT 1",
            [],
            map_host,
        )?;
        let projects = {
            let mut statement = transaction.prepare(
                "SELECT id, name, root_path, created_at, updated_at, version, merge_policy, worktree_root FROM projects ORDER BY created_at DESC",
            )?;
            let rows = statement.query_map([], map_project)?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let bots = {
            let mut statement = transaction.prepare(
                "SELECT id, project_id, name, role, agent_kind, soul_markdown, memory_markdown, created_at, updated_at, version FROM bots ORDER BY created_at ASC",
            )?;
            let rows = statement.query_map([], map_snapshot_bot)?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let tasks = {
            let mut statement = transaction.prepare(
                "SELECT id, project_id, title, description, status, delivery_status, assignee_bot_id, merge_policy_override, created_at, updated_at, version FROM tasks ORDER BY created_at ASC",
            )?;
            let rows = statement.query_map([], map_task)?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let runs = {
            let mut statement = transaction.prepare(
                "SELECT id, project_id, task_id, bot_id, agent_kind, worktree_path, process_id, status, created_at, updated_at, version FROM bot_runs ORDER BY created_at ASC",
            )?;
            let rows = statement.query_map([], map_run)?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let worktrees = {
            let mut statement = transaction.prepare(
                "SELECT id, project_id, task_id, path, branch, status, created_at, updated_at, version FROM worktrees ORDER BY created_at ASC",
            )?;
            let rows = statement.query_map([], map_worktree)?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let last_event_seq =
            transaction.query_row("SELECT COALESCE(MAX(sequence), 0) FROM events", [], |row| {
                row.get(0)
            })?;

        transaction.commit()?;
        Ok(Snapshot {
            host,
            projects,
            bots,
            tasks,
            runs,
            worktrees,
            last_event_seq,
        })
    }

    pub fn event_page(&self, after: i64) -> Result<EventPage, StorageError> {
        let connection = self.lock();
        let (oldest_event_seq, last_event_seq) = event_bounds(&connection)?;
        let snapshot_reason =
            event_cursor_reason(after, oldest_event_seq, last_event_seq).map(str::to_string);
        if snapshot_reason.is_some() {
            return Ok(EventPage {
                events: Vec::new(),
                last_event_seq,
                snapshot_required: true,
                oldest_event_seq,
                snapshot_reason,
            });
        }

        let mut statement = connection.prepare(
            "SELECT sequence, id, name, entity_kind, entity_id, payload, occurred_at FROM events WHERE sequence > ?1 ORDER BY sequence ASC LIMIT ?2",
        )?;
        let events = statement
            .query_map(params![after, EVENT_PAGE_SIZE], map_event)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(EventPage {
            events,
            last_event_seq,
            snapshot_required: false,
            oldest_event_seq,
            snapshot_reason: None,
        })
    }

    pub fn subscribe_events(&self) -> watch::Receiver<i64> {
        self.event_updates.subscribe()
    }
}

fn map_snapshot_bot(row: &rusqlite::Row<'_>) -> rusqlite::Result<SnapshotBot> {
    Ok(SnapshotBot {
        id: parse_uuid(row.get::<_, String>(0)?)?,
        project_id: parse_uuid(row.get::<_, String>(1)?)?,
        name: row.get(2)?,
        role: row.get(3)?,
        agent_kind: decode_agent_kind(row.get::<_, String>(4)?)?,
        has_soul: !row.get::<_, String>(5)?.is_empty(),
        has_memory: !row.get::<_, String>(6)?.is_empty(),
        created_at: parse_time(row.get::<_, String>(7)?)?,
        updated_at: parse_time(row.get::<_, String>(8)?)?,
        version: row.get(9)?,
    })
}

fn parse_uuid(value: String) -> rusqlite::Result<Uuid> {
    Uuid::parse_str(&value).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}

fn parse_time(value: String) -> rusqlite::Result<DateTime<Utc>> {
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

fn decode_agent_kind(value: String) -> rusqlite::Result<AgentKind> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::append_event_tx;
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
    fn empty_event_page_has_a_valid_zero_ceiling() {
        let database = Database::open_in_memory().expect("database opens");

        let page = database.event_page(0).expect("empty page reads");
        assert!(page.events.is_empty());
        assert_eq!(page.oldest_event_seq, 0);
        assert_eq!(page.last_event_seq, 0);
        assert!(!page.snapshot_required);
        assert_eq!(page.reason(), None);
        assert_eq!(page.event_floor(), 0);

        let invalid = database.event_page(-1).expect("invalid cursor reads");
        assert!(invalid.snapshot_required);
        assert_eq!(invalid.reason(), Some(EVENT_SNAPSHOT_REASON_INVALID_CURSOR));
        assert!(invalid.events.is_empty());

        let ahead = database.event_page(1).expect("ahead cursor reads");
        assert!(ahead.snapshot_required);
        assert_eq!(ahead.reason(), Some(EVENT_SNAPSHOT_REASON_CURSOR_AHEAD));
        assert_eq!(ahead.last_event_seq, 0);
    }

    #[test]
    fn retention_cleanup_exposes_floor_and_ceiling() {
        let database = Database::open_in_memory().expect("database opens");
        append_events(&database, EVENT_REPLAY_WINDOW as usize + 2);

        let initial = database.event_page(0).expect("initial page reads");
        assert!(initial.snapshot_required);
        assert_eq!(initial.reason(), Some(EVENT_SNAPSHOT_REASON_CURSOR_TOO_OLD));
        assert_eq!(initial.oldest_event_seq, 3);
        assert_eq!(initial.last_event_seq, (EVENT_REPLAY_WINDOW + 2));
        assert_eq!(initial.event_floor(), 2);

        let at_floor = database
            .event_page(initial.event_floor())
            .expect("floor page reads");
        assert!(!at_floor.snapshot_required);
        assert_eq!(at_floor.reason(), None);
        assert_eq!(at_floor.events[0].sequence, initial.oldest_event_seq);

        let retained = database
            .list_events_after(initial.event_floor())
            .expect("retained events list reads");
        assert_eq!(retained.len(), EVENT_REPLAY_WINDOW as usize);
        assert_eq!(retained[0].sequence, initial.oldest_event_seq);
        assert_eq!(
            retained.last().expect("last retained event").sequence,
            initial.last_event_seq
        );

        let too_old = database
            .event_page(initial.event_floor() - 1)
            .expect("old cursor page reads");
        assert!(too_old.snapshot_required);
        assert_eq!(too_old.reason(), Some(EVENT_SNAPSHOT_REASON_CURSOR_TOO_OLD));

        let at_last = database
            .event_page(initial.last_event_seq)
            .expect("last cursor page reads");
        assert!(!at_last.snapshot_required);
        assert!(at_last.events.is_empty());
        assert_eq!(at_last.last_event_seq, initial.last_event_seq);
        assert_eq!(at_last.reason(), None);

        let ahead = database
            .event_page(initial.last_event_seq + 1)
            .expect("ahead cursor page reads");
        assert!(ahead.snapshot_required);
        assert_eq!(ahead.reason(), Some(EVENT_SNAPSHOT_REASON_CURSOR_AHEAD));
        assert_eq!(ahead.last_event_seq, initial.last_event_seq);
    }

    #[test]
    fn event_pages_replay_consecutive_sequences() {
        let database = Database::open_in_memory().expect("database opens");
        let count = (EVENT_PAGE_SIZE as usize * 2) + 3;
        append_events(&database, count);

        let mut cursor = 0;
        let mut sequences = Vec::new();
        loop {
            let page = database.event_page(cursor).expect("replay page reads");
            assert!(!page.snapshot_required);
            sequences.extend(page.events.iter().map(|event| event.sequence));
            if page.events.is_empty() {
                assert_eq!(cursor, page.last_event_seq);
                break;
            }
            cursor = page.events.last().expect("page has last event").sequence;
        }

        let expected = (1..=count as i64).collect::<Vec<_>>();
        assert_eq!(sequences, expected);
    }
}
