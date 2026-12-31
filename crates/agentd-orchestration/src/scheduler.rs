use agentd_domain::{Bot, BotId, BotRun, ProjectId, Task, TaskId};
use agentd_storage::{Database, StorageError};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use thiserror::Error;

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
                    reason: "task has no assignee bot".to_string(),
                });
                continue;
            };
            if bot_id == coordinator_bot_id {
                result.blocked.push(BlockedTask {
                    task_id: task.id,
                    reason: "coordinator bot cannot run a worker task".to_string(),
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
                    reason: error.to_string(),
                }),
                Err(error) => return Err(OrchestrationError::Storage(error)),
            }
        }
        Ok(result)
    }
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
