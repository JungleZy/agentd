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
        let last_event_seq: i64 =
            connection.query_row("SELECT COALESCE(MAX(sequence), 0) FROM events", [], |row| {
                row.get(0)
            })?;
        let oldest_event_seq: i64 = connection
            .query_row("SELECT MIN(sequence) FROM events", [], |row| {
                row.get::<_, Option<i64>>(0)
            })?
            .unwrap_or(0);
        let snapshot_required = after < 0
            || after > last_event_seq
            || (oldest_event_seq > 0 && after < oldest_event_seq - 1);
        if snapshot_required {
            return Ok(EventPage {
                events: Vec::new(),
                last_event_seq,
                snapshot_required,
                oldest_event_seq,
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
