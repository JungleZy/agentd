use super::*;
use crate::bot_memory::ensure_memory_size;
use agentd_domain::prepend_memory_fact;
use sha2::{Digest, Sha256};

pub const MAX_PROPOSAL_SUMMARY_BYTES: usize = 1024;
pub const MAX_PROPOSAL_CONTENT_BYTES: usize = 256 * 1024;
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
impl Database {
    pub fn transition_memory_proposal_with_request_id(
        &self,
        id: uuid::Uuid,
        expected: i64,
        target: MemoryProposalState,
        request_id: &str,
    ) -> Result<MemoryProposal, StorageError> {
        let current = self.get_memory_proposal(id)?;
        if current.request_id == request_id
            && current.version == expected
            && current.state == target
        {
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
        let mut c = self.lock();
        let tx = c.transaction()?;
        if let Some(existing)=tx.query_row("SELECT id,host_id,project_id,task_id,run_id,bot_id,summary,content,source_start,source_end,source_marker,content_hash,state,request_id,version,created_at,updated_at FROM memory_proposals WHERE request_id=?1",[&input.request_id],map_proposal).optional()? { if existing.project_id!=input.project_id||existing.task_id!=input.task_id||existing.bot_id!=input.bot_id||existing.run_id!=input.run_id{return Err(StorageError::MemoryProposalRequestConflict{request_id:input.request_id});} tx.commit()?; return Ok(existing); }
        tx.execute("INSERT INTO memory_proposals (id,host_id,project_id,task_id,run_id,bot_id,summary,content,source_start,source_end,source_marker,content_hash,state,request_id,version,created_at,updated_at) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",params![input.id.to_string(),input.host_id.map(|x|x.to_string()),input.project_id.to_string(),input.task_id.map(|x|x.to_string()),input.run_id.map(|x|x.to_string()),input.bot_id.to_string(),summary,content,input.source_start,input.source_end,input.source_marker,hash,"suggested",input.request_id,1,now.to_rfc3339(),now.to_rfc3339()])?;
        append_event_tx(
            &tx,
            "memory_proposal.suggested",
            "memory_proposal",
            input.id.to_string(),
            serde_json::json!({"project_id":input.project_id,"bot_id":input.bot_id,"state":"suggested"}),
            now,
        )?;
        let p=tx.query_row("SELECT id,host_id,project_id,task_id,run_id,bot_id,summary,content,source_start,source_end,source_marker,content_hash,state,request_id,version,created_at,updated_at FROM memory_proposals WHERE id=?1",[input.id.to_string()],map_proposal)?;
        tx.commit()?;
        drop(c);
        self.notify_events();
        Ok(p)
    }
    pub fn get_memory_proposal(&self, id: uuid::Uuid) -> Result<MemoryProposal, StorageError> {
        let c = self.lock();
        c.query_row("SELECT id,host_id,project_id,task_id,run_id,bot_id,summary,content,source_start,source_end,source_marker,content_hash,state,request_id,version,created_at,updated_at FROM memory_proposals WHERE id=?1",[id.to_string()],map_proposal).optional()?.ok_or(StorageError::NotFound{kind:"memory proposal",id:id.to_string()})
    }
    pub fn transition_memory_proposal(
        &self,
        id: uuid::Uuid,
        expected: i64,
        target: MemoryProposalState,
    ) -> Result<MemoryProposal, StorageError> {
        let now = Utc::now();
        let mut c = self.lock();
        let tx = c.transaction()?;
        let p = tx
            .query_row("SELECT id,host_id,project_id,task_id,run_id,bot_id,summary,content,source_start,source_end,source_marker,content_hash,state,request_id,version,created_at,updated_at FROM memory_proposals WHERE id=?1", [id.to_string()], map_proposal)
            .optional()?
            .ok_or(StorageError::NotFound { kind: "memory proposal", id: id.to_string() })?;
        if p.version != expected {
            return Err(StorageError::VersionConflict {
                kind: "memory proposal",
                id: id.to_string(),
                expected,
                actual: p.version,
            });
        }
        if !matches!(
            (p.state, target),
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
        let s = match target {
            MemoryProposalState::Accepted => "accepted",
            MemoryProposalState::Rejected => "rejected",
            MemoryProposalState::Superseded => "superseded",
            _ => "suggested",
        };
        if target == MemoryProposalState::Accepted {
            let (project, task, run): (ProjectId, Option<TaskId>, Option<RunId>) =
                (p.project_id, p.task_id, p.run_id);
            if let Some(task_id) = task {
                let owner: ProjectId = tx.query_row(
                    "SELECT project_id FROM tasks WHERE id=?1",
                    [task_id.to_string()],
                    |r| r.get::<_, String>(0).and_then(parse_uuid),
                )?;
                if owner != project {
                    return Err(StorageError::InvalidIdentifier(
                        "proposal task ownership mismatch".into(),
                    ));
                }
            }
            if let Some(run_id) = run {
                let owner: (ProjectId, BotId) = tx.query_row(
                    "SELECT project_id,bot_id FROM bot_runs WHERE id=?1",
                    [run_id.to_string()],
                    |r| {
                        Ok((
                            parse_uuid(r.get::<_, String>(0)?)?,
                            parse_uuid(r.get::<_, String>(1)?)?,
                        ))
                    },
                )?;
                if owner.0 != project || owner.1 != p.bot_id {
                    return Err(StorageError::InvalidIdentifier(
                        "proposal run ownership mismatch".into(),
                    ));
                }
            }
            let (memory, bot_version): (String, i64) = tx
                .query_row(
                    "SELECT memory_markdown,version FROM bots WHERE id=?1 AND project_id=?2",
                    params![p.bot_id.to_string(), project.to_string()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .ok_or(StorageError::NotFound {
                    kind: "bot",
                    id: p.bot_id.to_string(),
                })?;
            let fact = format!("{} [proposal:{}]", p.content, p.id);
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
            tx.execute("UPDATE bots SET memory_markdown=?1,updated_at=?2,version=?3 WHERE id=?4 AND version=?5", params![updated,now.to_rfc3339(),bot_version+1,p.bot_id.to_string(),bot_version])?;
            append_event_tx(
                &tx,
                "bot.memory_updated",
                "bot",
                p.bot_id.to_string(),
                serde_json::json!({"bot_id":p.bot_id,"project_id":project,"version":bot_version+1,"proposal_id":p.id,"provenance_run_id":run}),
                now,
            )?;
        }
        tx.execute("UPDATE memory_proposals SET state=?1,version=version+1,updated_at=?2 WHERE id=?3 AND version=?4",params![s,now.to_rfc3339(),id.to_string(),expected])?;
        append_event_tx(
            &tx,
            "memory_proposal.updated",
            "memory_proposal",
            id.to_string(),
            serde_json::json!({"project_id":p.project_id,"bot_id":p.bot_id,"state":s,"version":expected+1}),
            now,
        )?;
        let out=tx.query_row("SELECT id,host_id,project_id,task_id,run_id,bot_id,summary,content,source_start,source_end,source_marker,content_hash,state,request_id,version,created_at,updated_at FROM memory_proposals WHERE id=?1",[id.to_string()],map_proposal)?;
        tx.commit()?;
        drop(c);
        self.notify_events();
        Ok(out)
    }
}
