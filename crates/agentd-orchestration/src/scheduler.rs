use agentd_domain::{Bot, BotId, BotRun, ProjectId, Task, TaskId};
use agentd_storage::{Database, OperationRecord, OperationStatus, StorageError};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DispatchRecord {
    pub task: Task,
    pub run: BotRun,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BlockedTask {
    pub task_id: TaskId,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScheduleResult {
    pub project_id: ProjectId,
    pub coordinator_bot_id: BotId,
    pub dispatched: Vec<DispatchRecord>,
    pub blocked: Vec<BlockedTask>,
}

/// The redacted identity of one run dispatched by an operation-backed
/// schedule.  Task titles, descriptions, worktree paths, process IDs, and
/// provider diagnostics are deliberately absent so this value is safe to
/// persist as an operation external reference.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScheduleDispatchSummary {
    pub task_id: TaskId,
    pub run_id: agentd_domain::RunId,
}

/// A bounded, redacted scheduling result that can be returned for a repeated
/// request ID.  It is separate from [`ScheduleResult`] so the compatibility
/// API can continue returning full domain records to existing callers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScheduleSummary {
    pub project_id: ProjectId,
    pub coordinator_bot_id: BotId,
    pub dispatched: Vec<ScheduleDispatchSummary>,
    pub blocked: Vec<BlockedTask>,
}

/// Operation receipt and its safe scheduling summary.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScheduleOperationResult {
    pub operation: OperationRecord,
    pub summary: ScheduleSummary,
}

/// Alias for callers that refer to the operation result as a receipt.
pub type ScheduleOperationReceipt = ScheduleOperationResult;

#[derive(Debug, Error)]
pub enum OrchestrationError {
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("bot is not a coordinator")]
    NotCoordinator,
    #[error("coordinator bot belongs to another project")]
    CoordinatorProjectMismatch,
}

#[derive(Clone)]
pub struct CoordinatorScheduler {
    database: Arc<Database>,
}

impl CoordinatorScheduler {
    pub fn new(database: Arc<Database>) -> Self {
        Self { database }
    }

    pub fn schedule_project(
        &self,
        project_id: ProjectId,
        coordinator_bot_id: BotId,
    ) -> Result<ScheduleResult, OrchestrationError> {
        self.schedule_ready_tasks(project_id, coordinator_bot_id, false)
    }

    /// Schedule ready tasks behind a caller supplied, scoped operation.
    ///
    /// The operation is created before any task dispatch and claimed using its
    /// optimistic version.  A repeated request ID reuses the original
    /// operation and redacted summary.  A concurrent claimant that loses the
    /// version race waits briefly for the winner to settle, then returns the
    /// operation without dispatching anything itself.
    pub fn schedule_project_with_operation(
        &self,
        project_id: ProjectId,
        coordinator_bot_id: BotId,
        request_id: Uuid,
    ) -> Result<ScheduleOperationResult, OrchestrationError> {
        let coordinator = self.database.get_bot(coordinator_bot_id)?;
        if coordinator.project_id != project_id {
            return Err(OrchestrationError::CoordinatorProjectMismatch);
        }
        if !is_coordinator(&coordinator) {
            return Err(OrchestrationError::NotCoordinator);
        }

        let intent = ScheduleIntent {
            project_id,
            coordinator_bot_id,
        };
        let expected_intent_json = intent_json(project_id, coordinator_bot_id);
        let operation = self.database.create_or_get_operation_scoped(
            request_id,
            "coordinator.schedule",
            intent,
            Some(project_id),
            None,
            None,
        )?;
        // Storage scopes operations by project/task/run.  The coordinator is
        // part of this operation's intent, so validate it explicitly too.
        if operation.intent_json != expected_intent_json {
            return Err(OrchestrationError::Storage(
                StorageError::OperationRequestConflict { request_id },
            ));
        }

        match operation.status {
            OperationStatus::Succeeded => Ok(ScheduleOperationResult {
                summary: decode_schedule_summary(
                    &operation.external_ref,
                    project_id,
                    coordinator_bot_id,
                )
                .map_err(|_| OrchestrationError::Storage(StorageError::InvalidOperationIntent))?,
                operation,
            }),
            OperationStatus::Running => {
                self.wait_for_schedule_operation(operation, project_id, coordinator_bot_id)
            }
            OperationStatus::Pending
            | OperationStatus::Failed
            | OperationStatus::NeedsReconcile => {
                match self
                    .database
                    .claim_operation(operation.id, operation.version)
                {
                    Ok(claimed) => {
                        let full_result =
                            match self.schedule_ready_tasks(project_id, coordinator_bot_id, true) {
                                Ok(result) => result,
                                Err(error) => {
                                    // Keep the operation journal truthful without
                                    // exposing the underlying storage diagnostic.
                                    let _ = self.database.fail_operation(
                                        claimed.id,
                                        claimed.version,
                                        "coordinator_schedule_failed",
                                    );
                                    return Err(error);
                                }
                            };
                        let summary = redacted_summary(&full_result);
                        let external_ref = encode_schedule_summary(&summary);
                        let operation = self.database.succeed_operation(
                            claimed.id,
                            claimed.version,
                            external_ref,
                        )?;
                        Ok(ScheduleOperationResult { operation, summary })
                    }
                    Err(error) if is_operation_version_conflict(&error) => self
                        .wait_for_schedule_operation(
                            self.database
                                .get_operation(operation.id)?
                                .unwrap_or(operation),
                            project_id,
                            coordinator_bot_id,
                        ),
                    Err(error) => Err(OrchestrationError::Storage(error)),
                }
            }
        }
    }

    /// Compatibility spelling for callers that name the idempotency key in
    /// the method rather than the persisted operation.
    pub fn schedule_project_with_request_id(
        &self,
        project_id: ProjectId,
        coordinator_bot_id: BotId,
        request_id: Uuid,
    ) -> Result<ScheduleOperationResult, OrchestrationError> {
        self.schedule_project_with_operation(project_id, coordinator_bot_id, request_id)
    }

    fn wait_for_schedule_operation(
        &self,
        mut operation: OperationRecord,
        project_id: ProjectId,
        coordinator_bot_id: BotId,
    ) -> Result<ScheduleOperationResult, OrchestrationError> {
        // A normal dispatch settles in one or two storage transactions.  The
        // bounded wait lets a concurrent caller return the same summary while
        // still allowing a crashed owner to remain visibly running.
        for _ in 0..100 {
            if operation.status == OperationStatus::Succeeded {
                let summary = decode_schedule_summary(
                    &operation.external_ref,
                    project_id,
                    coordinator_bot_id,
                )
                .map_err(|_| OrchestrationError::Storage(StorageError::InvalidOperationIntent))?;
                return Ok(ScheduleOperationResult { operation, summary });
            }
            if operation.status != OperationStatus::Running {
                break;
            }
            thread::sleep(Duration::from_millis(5));
            operation = self
                .database
                .get_operation(operation.id)?
                .unwrap_or(operation);
        }
        Ok(ScheduleOperationResult {
            operation,
            summary: ScheduleSummary {
                project_id,
                coordinator_bot_id,
                dispatched: Vec::new(),
                blocked: Vec::new(),
            },
        })
    }

    fn schedule_ready_tasks(
        &self,
        project_id: ProjectId,
        coordinator_bot_id: BotId,
        redact_block_reasons: bool,
    ) -> Result<ScheduleResult, OrchestrationError> {
        let coordinator = self.database.get_bot(coordinator_bot_id)?;
        if coordinator.project_id != project_id {
            return Err(OrchestrationError::CoordinatorProjectMismatch);
        }
        if !is_coordinator(&coordinator) {
            return Err(OrchestrationError::NotCoordinator);
        }

        let mut result = ScheduleResult {
            project_id,
            coordinator_bot_id,
            dispatched: Vec::new(),
            blocked: Vec::new(),
        };
        for task in self.database.list_tasks(project_id)? {
            if task.status != agentd_domain::TaskStatus::Ready {
                continue;
            }
            let Some(bot_id) = task.assignee_bot_id else {
                result.blocked.push(BlockedTask {
                    task_id: task.id,
                    reason: if redact_block_reasons {
                        "task_unassigned".to_string()
                    } else {
                        "task has no assignee bot".to_string()
                    },
                });
                continue;
            };
            if bot_id == coordinator_bot_id {
                result.blocked.push(BlockedTask {
                    task_id: task.id,
                    reason: if redact_block_reasons {
                        "coordinator_task".to_string()
                    } else {
                        "coordinator bot cannot run a worker task".to_string()
                    },
                });
                continue;
            }
            match self
                .database
                .dispatch_task(project_id, task.id, bot_id, None)
            {
                Ok((task, run)) => result.dispatched.push(DispatchRecord {
                    task,
                    run,
                    worktree_error: None,
                }),
                Err(error) if is_expected_block(&error) => result.blocked.push(BlockedTask {
                    task_id: task.id,
                    reason: if redact_block_reasons {
                        redacted_block_reason(&error)
                    } else {
                        error.to_string()
                    },
                }),
                Err(error) => return Err(OrchestrationError::Storage(error)),
            }
        }
        Ok(result)
    }
}

#[derive(Debug, Clone, Serialize)]
struct ScheduleIntent {
    project_id: ProjectId,
    coordinator_bot_id: BotId,
}

fn intent_json(project_id: ProjectId, coordinator_bot_id: BotId) -> String {
    // Storage normalizes operation objects through serde_json::Map, whose
    // default ordering is lexical.  Keep this comparison canonical without
    // decoding untrusted intent text in the orchestration layer.
    format!(r#"{{"coordinator_bot_id":"{coordinator_bot_id}","project_id":"{project_id}"}}"#)
}

fn redacted_summary(result: &ScheduleResult) -> ScheduleSummary {
    let mut summary = ScheduleSummary {
        project_id: result.project_id,
        coordinator_bot_id: result.coordinator_bot_id,
        dispatched: result
            .dispatched
            .iter()
            .map(|record| ScheduleDispatchSummary {
                task_id: record.task.id,
                run_id: record.run.id,
            })
            .collect(),
        blocked: result
            .blocked
            .iter()
            .map(|blocked| BlockedTask {
                task_id: blocked.task_id,
                reason: redacted_block_reason_text(&blocked.reason),
            })
            .collect(),
    };
    bound_schedule_summary(&mut summary);
    summary
}

const MAX_SCHEDULE_EXTERNAL_REF_BYTES: usize = 8 * 1024;
const MAX_SCHEDULE_SUMMARY_ITEMS: usize = 64;

fn bound_schedule_summary(summary: &mut ScheduleSummary) {
    summary.dispatched.truncate(MAX_SCHEDULE_SUMMARY_ITEMS);
    summary.blocked.truncate(MAX_SCHEDULE_SUMMARY_ITEMS);
    while encode_schedule_summary(summary).len() > MAX_SCHEDULE_EXTERNAL_REF_BYTES {
        if summary.blocked.len() >= summary.dispatched.len() && !summary.blocked.is_empty() {
            summary.blocked.pop();
        } else if !summary.dispatched.is_empty() {
            summary.dispatched.pop();
        } else {
            break;
        }
    }
}

fn redacted_block_reason(error: &StorageError) -> String {
    match error {
        StorageError::DependenciesNotComplete => "dependencies_not_complete".to_string(),
        StorageError::TaskNotReady { .. } => "task_not_ready".to_string(),
        StorageError::TaskHasActiveRun { .. } => "task_has_active_run".to_string(),
        StorageError::InvalidIdentifier(_) => "invalid_dispatch".to_string(),
        _ => "dispatch_blocked".to_string(),
    }
}

fn redacted_block_reason_text(reason: &str) -> String {
    match reason {
        "task_unassigned" | "task has no assignee bot" => "task_unassigned".to_string(),
        "coordinator_task" | "coordinator bot cannot run a worker task" => {
            "coordinator_task".to_string()
        }
        _ if reason.contains("dependencies") => "dependencies_not_complete".to_string(),
        _ if reason.contains("not ready") => "task_not_ready".to_string(),
        _ if reason.contains("active run") => "task_has_active_run".to_string(),
        _ if reason.contains("invalid") => "invalid_dispatch".to_string(),
        _ => "dispatch_blocked".to_string(),
    }
}

fn encode_schedule_summary(summary: &ScheduleSummary) -> String {
    let dispatched = summary
        .dispatched
        .iter()
        .map(|entry| format!("{}~{}", entry.task_id, entry.run_id))
        .collect::<Vec<_>>()
        .join(",");
    let blocked = summary
        .blocked
        .iter()
        .map(|entry| {
            format!(
                "{}~{}",
                entry.task_id,
                redacted_block_reason_text(&entry.reason)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "coordinator.schedule.v1|project={}|coordinator={}|dispatched={}|blocked={}",
        summary.project_id, summary.coordinator_bot_id, dispatched, blocked
    )
}

fn decode_schedule_summary(
    external_ref: &Option<String>,
    project_id: ProjectId,
    coordinator_bot_id: BotId,
) -> Result<ScheduleSummary, ()> {
    let Some(external_ref) = external_ref.as_deref() else {
        return Ok(ScheduleSummary {
            project_id,
            coordinator_bot_id,
            dispatched: Vec::new(),
            blocked: Vec::new(),
        });
    };
    let mut fields = external_ref.split('|');
    if fields.next() != Some("coordinator.schedule.v1") {
        return Err(());
    }
    let mut stored_project = None;
    let mut stored_coordinator = None;
    let mut dispatched = Vec::new();
    let mut blocked = Vec::new();
    for field in fields {
        let Some((key, value)) = field.split_once('=') else {
            return Err(());
        };
        match key {
            "project" => stored_project = Some(Uuid::parse_str(value).map_err(|_| ())?),
            "coordinator" => stored_coordinator = Some(Uuid::parse_str(value).map_err(|_| ())?),
            "dispatched" => {
                if !value.is_empty() {
                    for entry in value.split(',') {
                        let (task_id, run_id) = entry.split_once('~').ok_or(())?;
                        dispatched.push(ScheduleDispatchSummary {
                            task_id: Uuid::parse_str(task_id).map_err(|_| ())?,
                            run_id: Uuid::parse_str(run_id).map_err(|_| ())?,
                        });
                    }
                }
            }
            "blocked" => {
                if !value.is_empty() {
                    for entry in value.split(',') {
                        let (task_id, reason) = entry.split_once('~').ok_or(())?;
                        blocked.push(BlockedTask {
                            task_id: Uuid::parse_str(task_id).map_err(|_| ())?,
                            reason: redacted_block_reason_text(reason),
                        });
                    }
                }
            }
            _ => return Err(()),
        }
    }
    if stored_project != Some(project_id) || stored_coordinator != Some(coordinator_bot_id) {
        return Err(());
    }
    let mut summary = ScheduleSummary {
        project_id,
        coordinator_bot_id,
        dispatched,
        blocked,
    };
    bound_schedule_summary(&mut summary);
    Ok(summary)
}

fn is_operation_version_conflict(error: &StorageError) -> bool {
    matches!(
        error,
        StorageError::VersionConflict {
            kind: "operation",
            ..
        }
    )
}

fn is_coordinator(bot: &Bot) -> bool {
    bot.role.trim().eq_ignore_ascii_case("coordinator")
}

fn is_expected_block(error: &StorageError) -> bool {
    matches!(
        error,
        StorageError::DependenciesNotComplete
            | StorageError::TaskNotReady { .. }
            | StorageError::TaskHasActiveRun { .. }
            | StorageError::InvalidIdentifier(_)
    )
}
