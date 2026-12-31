use super::*;
use crate::bot_memory::ensure_memory_size;
use agentd_domain::prepend_memory_fact;
use sha2::{Digest, Sha256};

pub const MAX_PROPOSAL_SUMMARY_BYTES: usize = 1024;
pub const MAX_PROPOSAL_CONTENT_BYTES: usize = 256 * 1024;

const PROPOSAL_SELECT: &str = "id,host_id,project_id,task_id,run_id,bot_id,summary,content,source_start,source_end,source_marker,content_hash,state,request_id,version,created_at,updated_at";
const MEMORY_PROPOSAL_HOST_UNAVAILABLE: &str = "memory proposal host is unavailable";
const MEMORY_PROPOSAL_HOST_MISMATCH: &str = "memory proposal host scope mismatch";
const MEMORY_PROPOSAL_SCOPE_MISMATCH: &str = "memory proposal scope mismatch";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryProposalState {
    Suggested,
    Accepted,
    Rejected,
    Superseded,
}

#[derive(Debug, Clone)]
pub struct MemoryProposal {
    pub id: uuid::Uuid,
    pub host_id: Option<uuid::Uuid>,
    pub project_id: ProjectId,
    pub task_id: Option<TaskId>,
    pub run_id: Option<RunId>,
    pub bot_id: BotId,
    pub summary: String,
    pub content: String,
    pub source_start: Option<i64>,
    pub source_end: Option<i64>,
    pub source_marker: Option<String>,
    pub content_hash: String,
    pub state: MemoryProposalState,
    pub request_id: String,
    pub version: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct MemoryProposalInput {
    pub id: uuid::Uuid,
    pub host_id: Option<uuid::Uuid>,
    pub project_id: ProjectId,
    pub task_id: Option<TaskId>,
    pub run_id: Option<RunId>,
    pub bot_id: BotId,
    pub summary: String,
    pub content: String,
    pub source_start: Option<i64>,
    pub source_end: Option<i64>,
    pub source_marker: Option<String>,
    pub request_id: String,
}

fn clean(s: &str, max: usize) -> String {
    let x = s.chars().filter(|c| !c.is_control()).collect::<String>();
    let x = x.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut e = x.len().min(max);
    while e > 0 && !x.is_char_boundary(e) {
        e -= 1;
    }
    x[..e].to_string()
}

fn state(s: &str) -> MemoryProposalState {
    match s {
        "accepted" => MemoryProposalState::Accepted,
        "rejected" => MemoryProposalState::Rejected,
        "superseded" => MemoryProposalState::Superseded,
        _ => MemoryProposalState::Suggested,
    }
}

fn map_proposal(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryProposal> {
    Ok(MemoryProposal {
        id: parse_uuid(r.get::<_, String>(0)?)?,
        host_id: r.get::<_, Option<String>>(1)?.map(parse_uuid).transpose()?,
        project_id: parse_uuid(r.get::<_, String>(2)?)?,
        task_id: r.get::<_, Option<String>>(3)?.map(parse_uuid).transpose()?,
        run_id: r.get::<_, Option<String>>(4)?.map(parse_uuid).transpose()?,
        bot_id: parse_uuid(r.get::<_, String>(5)?)?,
        summary: r.get(6)?,
        content: r.get(7)?,
        source_start: r.get(8)?,
        source_end: r.get(9)?,
        source_marker: r.get(10)?,
        content_hash: r.get(11)?,
        state: state(&r.get::<_, String>(12)?),
        request_id: r.get(13)?,
        version: r.get(14)?,
        created_at: parse_time(r.get::<_, String>(15)?)?,
        updated_at: parse_time(r.get::<_, String>(16)?)?,
    })
}

fn host_ids(connection: &Connection) -> Result<Vec<uuid::Uuid>, StorageError> {
    let mut statement = connection.prepare("SELECT id FROM host_meta ORDER BY rowid")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    rows.map(|row| {
        let value = row?;
        uuid::Uuid::parse_str(&value)
            .map_err(|_| StorageError::InvalidIdentifier(MEMORY_PROPOSAL_HOST_UNAVAILABLE.into()))
    })
    .collect::<Result<Vec<_>, _>>()
}

fn resolve_host(
    connection: &Connection,
    candidate: Option<uuid::Uuid>,
) -> Result<uuid::Uuid, StorageError> {
    let hosts = host_ids(connection)?;
    let local = hosts
        .first()
        .copied()
        .ok_or_else(|| StorageError::InvalidIdentifier(MEMORY_PROPOSAL_HOST_UNAVAILABLE.into()))?;
    match candidate {
        Some(host_id) if host_id == local => Ok(host_id),
        Some(_) => Err(StorageError::InvalidIdentifier(
            MEMORY_PROPOSAL_HOST_MISMATCH.into(),
        )),
        None if hosts.len() == 1 => Ok(local),
        None => Err(StorageError::InvalidIdentifier(
            MEMORY_PROPOSAL_HOST_UNAVAILABLE.into(),
        )),
    }
}

fn validate_scope_values(
    connection: &Connection,
    project_id: ProjectId,
    task_id: Option<TaskId>,
    run_id: Option<RunId>,
    bot_id: BotId,
) -> Result<(), StorageError> {
    let project_exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)",
        [project_id.to_string()],
        |row| row.get(0),
    )?;
    if !project_exists {
        return Err(StorageError::NotFound {
            kind: "project",
            id: project_id.to_string(),
        });
    }

    let bot_project: Option<String> = connection
        .query_row(
            "SELECT project_id FROM bots WHERE id = ?1",
            [bot_id.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(bot_project) = bot_project else {
        return Err(StorageError::NotFound {
            kind: "bot",
            id: bot_id.to_string(),
        });
    };
    if bot_project != project_id.to_string() {
        return Err(StorageError::InvalidIdentifier(
            MEMORY_PROPOSAL_SCOPE_MISMATCH.into(),
        ));
    }

    if let Some(task_id) = task_id {
        let task_project: Option<String> = connection
            .query_row(
                "SELECT project_id FROM tasks WHERE id = ?1",
                [task_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        let Some(task_project) = task_project else {
            return Err(StorageError::NotFound {
                kind: "task",
                id: task_id.to_string(),
            });
        };
        if task_project != project_id.to_string() {
            return Err(StorageError::InvalidIdentifier(
                MEMORY_PROPOSAL_SCOPE_MISMATCH.into(),
            ));
        }
    }

    if let Some(run_id) = run_id {
        let run_owner: Option<(String, String, String)> = connection
            .query_row(
                "SELECT project_id,task_id,bot_id FROM bot_runs WHERE id = ?1",
                [run_id.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((run_project, run_task, run_bot)) = run_owner else {
            return Err(StorageError::NotFound {
                kind: "run",
                id: run_id.to_string(),
            });
        };
        if run_project != project_id.to_string()
            || run_bot != bot_id.to_string()
            || task_id.is_some_and(|task| run_task != task.to_string())
        {
            return Err(StorageError::InvalidIdentifier(
                MEMORY_PROPOSAL_SCOPE_MISMATCH.into(),
            ));
        }
        let run_task_project: Option<String> = connection
            .query_row(
                "SELECT project_id FROM tasks WHERE id = ?1",
                [&run_task],
                |row| row.get(0),
            )
            .optional()?;
        if run_task_project.as_deref() != Some(project_id.to_string().as_str()) {
            return Err(StorageError::InvalidIdentifier(
                MEMORY_PROPOSAL_SCOPE_MISMATCH.into(),
            ));
        }
    }

    Ok(())
}

fn validate_proposal_scope(
    connection: &Connection,
    proposal: &MemoryProposal,
) -> Result<(), StorageError> {
    let host_id = proposal
        .host_id
        .ok_or_else(|| StorageError::InvalidIdentifier(MEMORY_PROPOSAL_HOST_UNAVAILABLE.into()))?;
    resolve_host(connection, Some(host_id))?;
    validate_scope_values(
        connection,
        proposal.project_id,
        proposal.task_id,
        proposal.run_id,
        proposal.bot_id,
    )
}

impl Database {
    pub fn transition_memory_proposal_with_request_id(
        &self,
        id: uuid::Uuid,
        expected: i64,
        target: MemoryProposalState,
        request_id: &str,
    ) -> Result<MemoryProposal, StorageError> {
        let current = self.get_memory_proposal(id)?;
        if current.request_id != request_id {
            return Err(StorageError::MemoryProposalRequestConflict {
                request_id: request_id.to_string(),
            });
        }
        if current.state == target {
            return Ok(current);
        }
        self.transition_memory_proposal(id, expected, target)
    }

    pub fn create_memory_proposal(
        &self,
        input: MemoryProposalInput,
    ) -> Result<MemoryProposal, StorageError> {
        let summary = clean(&input.summary, MAX_PROPOSAL_SUMMARY_BYTES);
        let content = clean(&input.content, MAX_PROPOSAL_CONTENT_BYTES);
        if summary.is_empty() || content.is_empty() {
            return Err(StorageError::InvalidBotMemory {
                kind: "proposal",
                reason: "empty content",
            });
        }
        let hash = Sha256::digest(content.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let now = Utc::now();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let host_id = resolve_host(&transaction, input.host_id)?;

        let existing = transaction
            .query_row(
                &format!("SELECT {PROPOSAL_SELECT} FROM memory_proposals WHERE request_id = ?1"),
                [&input.request_id],
                map_proposal,
            )
            .optional()?;
        if let Some(existing) = existing {
            validate_proposal_scope(&transaction, &existing)?;
            if existing.host_id != Some(host_id)
                || existing.project_id != input.project_id
                || existing.task_id != input.task_id
                || existing.bot_id != input.bot_id
                || existing.run_id != input.run_id
            {
                return Err(StorageError::MemoryProposalRequestConflict {
                    request_id: input.request_id,
                });
            }
            transaction.commit()?;
            return Ok(existing);
        }

        validate_scope_values(
            &transaction,
            input.project_id,
            input.task_id,
            input.run_id,
            input.bot_id,
        )?;
        transaction.execute(
            "INSERT INTO memory_proposals (id,host_id,project_id,task_id,run_id,bot_id,summary,content,source_start,source_end,source_marker,content_hash,state,request_id,version,created_at,updated_at) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                input.id.to_string(),
                host_id.to_string(),
                input.project_id.to_string(),
                input.task_id.map(|x| x.to_string()),
                input.run_id.map(|x| x.to_string()),
                input.bot_id.to_string(),
                summary,
                content,
                input.source_start,
                input.source_end,
                input.source_marker,
                hash,
                "suggested",
                input.request_id,
                1,
                now.to_rfc3339(),
                now.to_rfc3339()
            ],
        )?;
        append_event_tx(
            &transaction,
            "memory_proposal.suggested",
            "memory_proposal",
            input.id.to_string(),
            serde_json::json!({
                "host_id": host_id,
                "project_id": input.project_id,
                "bot_id": input.bot_id,
                "state": "suggested"
            }),
            now,
        )?;
        let proposal = transaction.query_row(
            &format!("SELECT {PROPOSAL_SELECT} FROM memory_proposals WHERE id = ?1"),
            [input.id.to_string()],
            map_proposal,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(proposal)
    }

    pub fn get_memory_proposal(&self, id: uuid::Uuid) -> Result<MemoryProposal, StorageError> {
        let connection = self.lock();
        let proposal = connection
            .query_row(
                &format!("SELECT {PROPOSAL_SELECT} FROM memory_proposals WHERE id = ?1"),
                [id.to_string()],
                map_proposal,
            )
            .optional()?
            .ok_or(StorageError::NotFound {
                kind: "memory proposal",
                id: id.to_string(),
            })?;
        validate_proposal_scope(&connection, &proposal)?;
        Ok(proposal)
    }

    pub fn transition_memory_proposal(
        &self,
        id: uuid::Uuid,
        expected: i64,
        target: MemoryProposalState,
    ) -> Result<MemoryProposal, StorageError> {
        let now = Utc::now();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let proposal = transaction
            .query_row(
                &format!("SELECT {PROPOSAL_SELECT} FROM memory_proposals WHERE id = ?1"),
                [id.to_string()],
                map_proposal,
            )
            .optional()?
            .ok_or(StorageError::NotFound {
                kind: "memory proposal",
                id: id.to_string(),
            })?;
        validate_proposal_scope(&transaction, &proposal)?;
        if proposal.version != expected {
            return Err(StorageError::VersionConflict {
                kind: "memory proposal",
                id: id.to_string(),
                expected,
                actual: proposal.version,
            });
        }
        if !matches!(
            (proposal.state, target),
            (
                MemoryProposalState::Suggested,
                MemoryProposalState::Accepted
            ) | (
                MemoryProposalState::Suggested,
                MemoryProposalState::Rejected
            ) | (
                MemoryProposalState::Suggested,
                MemoryProposalState::Superseded
            )
        ) {
            return Err(StorageError::InvalidIdentifier(
                "invalid proposal transition".into(),
            ));
        }
        let state = match target {
            MemoryProposalState::Accepted => "accepted",
            MemoryProposalState::Rejected => "rejected",
            MemoryProposalState::Superseded => "superseded",
            MemoryProposalState::Suggested => "suggested",
        };
        let host_id = proposal.host_id.ok_or_else(|| {
            StorageError::InvalidIdentifier(MEMORY_PROPOSAL_HOST_UNAVAILABLE.into())
        })?;

        if target == MemoryProposalState::Accepted {
            let (memory, bot_version): (String, i64) = transaction
                .query_row(
                    "SELECT memory_markdown,version FROM bots WHERE id=?1 AND project_id=?2",
                    params![proposal.bot_id.to_string(), proposal.project_id.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?
                .ok_or(StorageError::NotFound {
                    kind: "bot",
                    id: proposal.bot_id.to_string(),
                })?;
            let fact = format!("{} [proposal:{}]", proposal.content, proposal.id);
            let updated = prepend_memory_fact(
                &memory,
                &now.date_naive().format("%Y-%m-%d").to_string(),
                &fact,
            )
            .map_err(|reason| StorageError::InvalidBotMemory {
                kind: "proposal",
                reason,
            })?;
            ensure_memory_size("memory", &updated)?;
            transaction.execute(
                "UPDATE bots SET memory_markdown=?1,updated_at=?2,version=?3 WHERE id=?4 AND version=?5",
                params![
                    updated,
                    now.to_rfc3339(),
                    bot_version + 1,
                    proposal.bot_id.to_string(),
                    bot_version
                ],
            )?;
            append_event_tx(
                &transaction,
                "bot.memory_updated",
                "bot",
                proposal.bot_id.to_string(),
                serde_json::json!({
                    "host_id": host_id,
                    "bot_id": proposal.bot_id,
                    "project_id": proposal.project_id,
                    "version": bot_version + 1,
                    "proposal_id": proposal.id,
                    "provenance_run_id": proposal.run_id
                }),
                now,
            )?;
        }
        transaction.execute(
            "UPDATE memory_proposals SET state=?1,version=version+1,updated_at=?2 WHERE id=?3 AND version=?4",
            params![state, now.to_rfc3339(), id.to_string(), expected],
        )?;
        append_event_tx(
            &transaction,
            "memory_proposal.updated",
            "memory_proposal",
            id.to_string(),
            serde_json::json!({
                "host_id": host_id,
                "project_id": proposal.project_id,
                "bot_id": proposal.bot_id,
                "state": state,
                "version": expected + 1
            }),
            now,
        )?;
        let output = transaction.query_row(
            &format!("SELECT {PROPOSAL_SELECT} FROM memory_proposals WHERE id = ?1"),
            [id.to_string()],
            map_proposal,
        )?;
        transaction.commit()?;
        drop(connection);
        self.notify_events();
        Ok(output)
    }
}
