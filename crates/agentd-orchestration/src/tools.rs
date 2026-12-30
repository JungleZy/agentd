use agentd_domain::{
    Artifact, Bot, BotId, BotMemoryNote, BotMemorySearchHit, BotRun, DeliveryStatus, Message,
    Project, ProjectId, RunId, Task, TaskDependency, TaskId, TaskStatus, Worktree, WorktreeId,
};
use agentd_storage::{ArtifactInput, Database, StorageError};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use thiserror::Error;

/// The role used for project-tool authorization.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolActorRole {
    Worker,
    Coordinator,
    AuthorizedUser,
}

/// Identity and scopes supplied by the MCP or host transport layer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolActorContext {
    pub project_id: ProjectId,
    pub bot_id: Option<BotId>,
    pub role: ToolActorRole,
    #[serde(default)]
    pub scopes: Vec<String>,
}

/// A project tool and the authorization metadata required by its transport.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolDescriptor {
    pub name: String,
    pub required_scopes: Vec<String>,
    pub requires_coordinator_or_user: bool,
    pub high_privilege: bool,
    pub description: String,
}

/// Strongly typed project-tool requests.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "tool", rename_all = "snake_case")]
pub enum ProjectToolRequest {
    #[serde(rename = "project.read")]
    ProjectRead { project_id: ProjectId },
    #[serde(rename = "bot.list")]
    BotList { project_id: ProjectId },
    #[serde(rename = "bot.soul.read")]
    BotSoulRead {
        project_id: ProjectId,
        bot_id: BotId,
    },
    #[serde(rename = "bot.soul.update")]
    BotSoulUpdate {
        project_id: ProjectId,
        bot_id: BotId,
        expected_version: i64,
        soul_markdown: String,
    },
    #[serde(rename = "bot.memory.read")]
    BotMemoryRead {
        project_id: ProjectId,
        bot_id: BotId,
    },
    #[serde(rename = "bot.memory.append_fact")]
    BotMemoryAppendFact {
        project_id: ProjectId,
        bot_id: BotId,
        expected_version: i64,
        fact: String,
    },
    #[serde(rename = "bot.memory.search")]
    BotMemorySearch {
        project_id: ProjectId,
        bot_id: BotId,
        query: String,
        limit: usize,
    },
    #[serde(rename = "bot.memory.note.list")]
    BotMemoryNoteList {
        project_id: ProjectId,
        bot_id: BotId,
    },
    #[serde(rename = "bot.memory.note.read")]
    BotMemoryNoteRead {
        project_id: ProjectId,
        bot_id: BotId,
        topic: String,
    },
    #[serde(rename = "bot.memory.note.write")]
    BotMemoryNoteWrite {
        project_id: ProjectId,
        bot_id: BotId,
        topic: String,
        content: String,
        expected_version: Option<i64>,
    },
    #[serde(rename = "task.list")]
    TaskList { project_id: ProjectId },
    #[serde(rename = "task.create")]
    TaskCreate {
        project_id: ProjectId,
        title: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        assignee_bot_id: Option<BotId>,
    },
    #[serde(rename = "task.assign")]
    TaskAssign {
        project_id: ProjectId,
        task_id: TaskId,
        expected_version: i64,
        assignee_bot_id: Option<BotId>,
    },
    #[serde(rename = "task.update")]
    TaskUpdate {
        project_id: ProjectId,
        task_id: TaskId,
        expected_version: i64,
        status: Option<TaskStatus>,
        delivery_status: Option<DeliveryStatus>,
    },
    #[serde(rename = "task.add_dependency")]
    TaskAddDependency {
        project_id: ProjectId,
        task_id: TaskId,
        depends_on_task_id: TaskId,
    },
    #[serde(rename = "project.schedule")]
    ProjectSchedule {
        project_id: ProjectId,
        coordinator_bot_id: BotId,
    },
    #[serde(rename = "message.send")]
    MessageSend {
        project_id: ProjectId,
        task_id: Option<TaskId>,
        recipient_bot_id: Option<BotId>,
        body: String,
    },
    #[serde(rename = "artifact.publish")]
    ArtifactPublish {
        project_id: ProjectId,
        task_id: Option<TaskId>,
        kind: String,
        path: String,
        sha256: Option<String>,
        mime_type: Option<String>,
        size_bytes: i64,
    },
    #[serde(rename = "worktree.diff")]
    WorktreeDiff {
        project_id: ProjectId,
        worktree_id: WorktreeId,
    },
    #[serde(rename = "run.status")]
    RunStatus {
        project_id: ProjectId,
        run_id: RunId,
    },
    #[serde(rename = "run.request_input")]
    RunRequestInput {
        project_id: ProjectId,
        run_id: RunId,
        input: String,
    },
    #[serde(rename = "human.ask")]
    HumanAsk {
        project_id: ProjectId,
        task_id: Option<TaskId>,
        question: String,
    },
    /// Approve a proposed delivery. Performing the actual Git merge remains a
    /// separate host operation after this persisted state transition.
    #[serde(rename = "task.merge")]
    TaskMerge {
        project_id: ProjectId,
        task_id: TaskId,
        expected_version: i64,
    },
    #[serde(rename = "project.push")]
    ProjectPush {
        project_id: ProjectId,
        branch: Option<String>,
    },
    #[serde(rename = "worktree.cleanup")]
    WorktreeCleanup {
        project_id: ProjectId,
        worktree_id: WorktreeId,
        expected_version: i64,
        force: bool,
    },
}

/// Strongly typed responses returned by [`ProjectToolExecutor`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "response", content = "data", rename_all = "snake_case")]
pub enum ProjectToolResponse {
    Project {
        project: Project,
    },
    Bots {
        bots: Vec<Bot>,
    },
    Bot {
        bot: Bot,
    },
    Tasks {
        tasks: Vec<Task>,
    },
    Task {
        task: Task,
    },
    Dependency {
        dependency: TaskDependency,
    },
    Schedule {
        result: ScheduleResult,
    },
    Message {
        message: Message,
    },
    Artifact {
        artifact: Artifact,
    },
    Run {
        run: BotRun,
    },
    /// This response is reserved for future host-side operations. The current
    /// executor does not claim that a Git side effect completed.
    Accepted {
        tool: String,
    },
    Worktree {
        worktree: Worktree,
    },
    BotMemorySearch {
        hits: Vec<BotMemorySearchHit>,
    },
    BotMemoryNotes {
        notes: Vec<BotMemoryNote>,
    },
    BotMemoryNote {
        note: BotMemoryNote,
    },
}

/// Errors returned by the project-tool authorization and execution layer.
///
/// The displayed messages intentionally omit storage details such as paths,
/// SQL text, and record identifiers. The source storage error remains attached
/// for host-side diagnostics without exposing it through the protocol response.
#[derive(Debug, Error)]
pub enum ToolError {
    #[error("project tool is not authorized")]
    PermissionDenied,
    #[error("project tool is missing a required scope")]
    MissingScope { scope: String },
    #[error("actor role is not permitted for this project tool")]
    RoleDenied,
    #[error("project does not match the actor context")]
    ProjectMismatch,
    #[error("resource does not belong to the actor project")]
    ResourceProjectMismatch,
    #[error("project tool request is invalid")]
    InvalidRequest,
    #[error("project tool is unavailable in this executor")]
    Unavailable,
    #[error("optimistic concurrency conflict")]
    VersionConflict,
    #[error("project tool storage operation failed")]
    Storage(#[source] StorageError),
}

/// The scheduler result is re-exported in the response without introducing a
/// second wire representation.
pub use crate::scheduler::ScheduleResult;

/// Return the complete project-tool catalog.
pub fn project_tool_descriptors() -> Vec<ToolDescriptor> {
    vec![
        descriptor(
            "project.read",
            &["project:read"],
            false,
            false,
            "Read the selected project metadata",
        ),
        descriptor(
            "bot.list",
            &["project:read"],
            false,
            false,
            "List Bots belonging to the selected project",
        ),
        descriptor(
            "bot.soul.read",
            &["project:read"],
            false,
            false,
            "Read a Bot soul and version from the selected project",
        ),
        descriptor(
            "bot.soul.update",
            &["project:write"],
            true,
            false,
            "Update a Bot soul with optimistic concurrency",
        ),
        descriptor(
            "bot.memory.read",
            &["project:read"],
            false,
            false,
            "Read a Bot main memory and version from the selected project",
        ),
        descriptor(
            "bot.memory.append_fact",
            &["task:write"],
            false,
            false,
            "Prepend a dated fact to a Bot main memory",
        ),
        descriptor(
            "bot.memory.search",
            &["project:read"],
            false,
            false,
            "Search a Bot main memory and notes with a bounded keyword query",
        ),
        descriptor(
            "bot.memory.note.list",
            &["project:read"],
            false,
            false,
            "List memory notes for a Bot",
        ),
        descriptor(
            "bot.memory.note.read",
            &["project:read"],
            false,
            false,
            "Read one Bot memory note by topic",
        ),
        descriptor(
            "bot.memory.note.write",
            &["task:write"],
            false,
            false,
            "Create or update one Bot memory note",
        ),
        descriptor(
            "task.list",
            &["project:read"],
            false,
            false,
            "List Tasks belonging to the selected project",
        ),
        descriptor(
            "task.create",
            &["task:write"],
            true,
            false,
            "Create a Task in the selected project",
        ),
        descriptor(
            "task.assign",
            &["task:write"],
            true,
            false,
            "Assign or clear a Task Worker Bot",
        ),
        descriptor(
            "task.update",
            &["task:write"],
            false,
            false,
            "Advance a Task workflow or delivery status",
        ),
        descriptor(
            "task.add_dependency",
            &["task:write"],
            true,
            false,
            "Add an acyclic dependency between Tasks in one project",
        ),
        descriptor(
            "project.schedule",
            &["task:write"],
            true,
            false,
            "Schedule ready Tasks through the project Coordinator",
        ),
        descriptor(
            "message.send",
            &["task:write"],
            false,
            false,
            "Send a project-scoped collaboration message",
        ),
        descriptor(
            "artifact.publish",
            &["project:write"],
            false,
            false,
            "Publish an artifact recorded for the selected project",
        ),
        descriptor(
            "worktree.diff",
            &["project:read"],
            false,
            false,
            "Read a project Worktree diff through the host",
        ),
        descriptor(
            "run.status",
            &["project:read"],
            false,
            false,
            "Read the status of a project Run",
        ),
        descriptor(
            "run.request_input",
            &["run:control"],
            true,
            false,
            "Request input for a project Run",
        ),
        descriptor(
            "human.ask",
            &["task:write"],
            false,
            false,
            "Record a request for human input",
        ),
        descriptor(
            "task.merge",
            &["task:write"],
            true,
            true,
            "Approve a proposed Task delivery before host-side merge",
        ),
        descriptor(
            "project.push",
            &["project:write"],
            true,
            true,
            "Push the selected project branch through the host",
        ),
        descriptor(
            "worktree.cleanup",
            &["project:write"],
            true,
            true,
            "Clean up a managed project Worktree through the host",
        ),
    ]
}

/// Alias retained for transports that call the catalog a tool descriptor list.
pub fn tool_descriptors() -> Vec<ToolDescriptor> {
    project_tool_descriptors()
}

fn descriptor(
    name: &str,
    required_scopes: &[&str],
    requires_coordinator_or_user: bool,
    high_privilege: bool,
    description: &str,
) -> ToolDescriptor {
    ToolDescriptor {
        name: name.to_string(),
        required_scopes: required_scopes
            .iter()
            .map(|scope| (*scope).to_string())
            .collect(),
        requires_coordinator_or_user,
        high_privilege,
        description: description.to_string(),
    }
}

/// An executor for project-scoped, database-backed tools.
#[derive(Clone)]
pub struct ProjectToolExecutor {
    database: Arc<Database>,
}

impl ProjectToolExecutor {
    pub fn new(database: Arc<Database>) -> Self {
        Self { database }
    }

    /// Return the complete catalog. This associated function is useful to MCP
    /// transports that need a catalog before constructing an actor context.
    pub fn descriptors() -> Vec<ToolDescriptor> {
        project_tool_descriptors()
    }

    /// Alias for [`Self::descriptors`].
    pub fn catalog() -> Vec<ToolDescriptor> {
        project_tool_descriptors()
    }

    /// Return the tools visible to an actor. Visibility is only a convenience.
    /// [`Self::execute`] repeats every authorization check.
    pub fn list_tools(&self, actor: &ToolActorContext) -> Vec<ToolDescriptor> {
        project_tool_descriptors()
            .into_iter()
            .filter(|descriptor| {
                (!descriptor.requires_coordinator_or_user || actor.role != ToolActorRole::Worker)
                    && (descriptor.name == "task.merge"
                        && actor
                            .scopes
                            .iter()
                            .any(|scope| scope == "task:write" || scope == "delivery:approve")
                        || descriptor.name != "task.merge"
                            && descriptor
                                .required_scopes
                                .iter()
                                .all(|scope| actor.scopes.iter().any(|granted| granted == scope)))
            })
            .collect()
    }

    /// Execute one project tool after re-checking project, scope, role, and
    /// resource ownership constraints.
    pub fn execute(
        &self,
        actor: &ToolActorContext,
        request: ProjectToolRequest,
    ) -> Result<ProjectToolResponse, ToolError> {
        let tool_name = request.tool_name();
        let descriptor = project_tool_descriptors()
            .into_iter()
            .find(|descriptor| descriptor.name == tool_name)
            .ok_or(ToolError::Unavailable)?;
        self.authorize(actor, &descriptor, request.project_id())?;

        match request {
            ProjectToolRequest::ProjectRead { project_id } => Ok(ProjectToolResponse::Project {
                project: self.database.get_project(project_id).map_err(map_storage)?,
            }),
            ProjectToolRequest::BotList { project_id } => Ok(ProjectToolResponse::Bots {
                bots: self.database.list_bots(project_id).map_err(map_storage)?,
            }),
            ProjectToolRequest::BotSoulRead { project_id, bot_id }
            | ProjectToolRequest::BotMemoryRead { project_id, bot_id } => {
                let bot = self.ensure_bot_project(bot_id, project_id)?;
                Ok(ProjectToolResponse::Bot { bot })
            }
            ProjectToolRequest::BotSoulUpdate {
                project_id,
                bot_id,
                expected_version,
                soul_markdown,
            } => {
                self.ensure_bot_project(bot_id, project_id)?;
                if actor.role == ToolActorRole::Worker {
                    return Err(ToolError::RoleDenied);
                }
                Ok(ProjectToolResponse::Bot {
                    bot: self
                        .database
                        .update_bot_soul(bot_id, expected_version, soul_markdown)
                        .map_err(map_storage)?,
                })
            }
            ProjectToolRequest::BotMemoryAppendFact {
                project_id,
                bot_id,
                expected_version,
                fact,
            } => {
                self.ensure_bot_project(bot_id, project_id)?;
                self.ensure_worker_bot_write(actor, bot_id)?;
                Ok(ProjectToolResponse::Bot {
                    bot: self
                        .database
                        .append_bot_memory_fact(bot_id, expected_version, fact)
                        .map_err(map_storage)?,
                })
            }
            ProjectToolRequest::BotMemorySearch {
                project_id,
                bot_id,
                query,
                limit,
            } => {
                self.ensure_bot_project(bot_id, project_id)?;
                Ok(ProjectToolResponse::BotMemorySearch {
                    hits: self
                        .database
                        .search_bot_memory(bot_id, query, limit)
                        .map_err(map_storage)?,
                })
            }
            ProjectToolRequest::BotMemoryNoteList { project_id, bot_id } => {
                self.ensure_bot_project(bot_id, project_id)?;
                Ok(ProjectToolResponse::BotMemoryNotes {
                    notes: self
                        .database
                        .list_bot_memory_notes(bot_id)
                        .map_err(map_storage)?,
                })
            }
            ProjectToolRequest::BotMemoryNoteRead {
                project_id,
                bot_id,
                topic,
            } => {
                self.ensure_bot_project(bot_id, project_id)?;
                Ok(ProjectToolResponse::BotMemoryNote {
                    note: self
                        .database
                        .get_bot_memory_note(bot_id, topic)
                        .map_err(map_storage)?,
                })
            }
            ProjectToolRequest::BotMemoryNoteWrite {
                project_id,
                bot_id,
                topic,
                content,
                expected_version,
            } => {
                self.ensure_bot_project(bot_id, project_id)?;
                self.ensure_worker_bot_write(actor, bot_id)?;
                Ok(ProjectToolResponse::BotMemoryNote {
                    note: self
                        .database
                        .upsert_bot_memory_note(bot_id, topic, content, expected_version)
                        .map_err(map_storage)?,
                })
            }
            ProjectToolRequest::TaskList { project_id } => Ok(ProjectToolResponse::Tasks {
                tasks: self.database.list_tasks(project_id).map_err(map_storage)?,
            }),
            ProjectToolRequest::TaskCreate {
                project_id,
                title,
                description,
                assignee_bot_id,
            } => {
                if title.trim().is_empty() {
                    return Err(ToolError::InvalidRequest);
                }
                Ok(ProjectToolResponse::Task {
                    task: self
                        .database
                        .create_task(project_id, title, description, assignee_bot_id)
                        .map_err(map_storage)?,
                })
            }
            ProjectToolRequest::TaskAssign {
                project_id,
                task_id,
                expected_version,
                assignee_bot_id,
            } => {
                self.ensure_task_project(task_id, project_id)?;
                Ok(ProjectToolResponse::Task {
                    task: self
                        .database
                        .assign_task(task_id, expected_version, assignee_bot_id)
                        .map_err(map_storage)?,
                })
            }
            ProjectToolRequest::TaskUpdate {
                project_id,
                task_id,
                expected_version,
                status,
                delivery_status,
            } => {
                if status.is_none() == delivery_status.is_none() {
                    return Err(ToolError::InvalidRequest);
                }
                let task = self.ensure_task_project(task_id, project_id)?;
                if actor.role == ToolActorRole::Worker {
                    if task.assignee_bot_id != actor.bot_id {
                        return Err(ToolError::RoleDenied);
                    }
                    if delivery_status.is_some()
                        || !matches!(status, Some(TaskStatus::Review | TaskStatus::WaitingUser))
                    {
                        return Err(ToolError::RoleDenied);
                    }
                }
                if let Some(status) = status {
                    return Ok(ProjectToolResponse::Task {
                        task: self
                            .database
                            .transition_task(task_id, expected_version, status)
                            .map_err(map_storage)?,
                    });
                }
                Ok(ProjectToolResponse::Task {
                    task: self
                        .database
                        .transition_delivery(
                            task_id,
                            expected_version,
                            delivery_status.ok_or(ToolError::InvalidRequest)?,
                        )
                        .map_err(map_storage)?,
                })
            }
            ProjectToolRequest::TaskAddDependency {
                project_id,
                task_id,
                depends_on_task_id,
            } => {
                self.ensure_task_project(task_id, project_id)?;
                self.ensure_task_project(depends_on_task_id, project_id)?;
                Ok(ProjectToolResponse::Dependency {
                    dependency: self
                        .database
                        .add_task_dependency(task_id, depends_on_task_id)
                        .map_err(map_storage)?,
                })
            }
            ProjectToolRequest::ProjectSchedule {
                project_id,
                coordinator_bot_id,
            } => {
                self.ensure_bot_project(coordinator_bot_id, project_id)?;
                let result = crate::scheduler::CoordinatorScheduler::new(self.database.clone())
                    .schedule_project(project_id, coordinator_bot_id)
                    .map_err(|error| match error {
                        crate::scheduler::OrchestrationError::Storage(error) => map_storage(error),
                        crate::scheduler::OrchestrationError::NotCoordinator
                        | crate::scheduler::OrchestrationError::CoordinatorProjectMismatch => {
                            ToolError::RoleDenied
                        }
                    })?;
                Ok(ProjectToolResponse::Schedule { result })
            }
            ProjectToolRequest::MessageSend {
                project_id,
                task_id,
                recipient_bot_id,
                body,
            } => {
                if body.trim().is_empty() {
                    return Err(ToolError::InvalidRequest);
                }
                if let Some(task_id) = task_id {
                    self.ensure_task_project(task_id, project_id)?;
                }
                if let Some(recipient_bot_id) = recipient_bot_id {
                    self.ensure_bot_project(recipient_bot_id, project_id)?;
                }
                let sender_bot_id = actor.bot_id;
                if actor.role == ToolActorRole::Worker && sender_bot_id.is_none() {
                    return Err(ToolError::RoleDenied);
                }
                Ok(ProjectToolResponse::Message {
                    message: self
                        .database
                        .create_message(project_id, task_id, sender_bot_id, recipient_bot_id, body)
                        .map_err(map_storage)?,
                })
            }
            ProjectToolRequest::ArtifactPublish {
                project_id,
                task_id,
                kind,
                path,
                sha256,
                mime_type,
                size_bytes,
            } => {
                if let Some(task_id) = task_id {
                    self.ensure_task_project(task_id, project_id)?;
                }
                if kind.trim().is_empty() || path.trim().is_empty() || size_bytes < 0 {
                    return Err(ToolError::InvalidRequest);
                }
                Ok(ProjectToolResponse::Artifact {
                    artifact: self
                        .database
                        .create_artifact(ArtifactInput {
                            project_id,
                            task_id,
                            kind,
                            path,
                            sha256,
                            mime_type,
                            size_bytes,
                        })
                        .map_err(map_storage)?,
                })
            }
            ProjectToolRequest::RunStatus { project_id, run_id } => {
                let run = self.database.get_run(run_id).map_err(map_storage)?;
                if run.project_id != project_id {
                    return Err(ToolError::ResourceProjectMismatch);
                }
                Ok(ProjectToolResponse::Run { run })
            }
            ProjectToolRequest::TaskMerge {
                project_id,
                task_id,
                expected_version,
            } => {
                let task = self.ensure_task_project(task_id, project_id)?;
                if !matches!(task.status, TaskStatus::Review | TaskStatus::Completed)
                    || task.delivery_status != DeliveryStatus::Proposed
                {
                    return Err(ToolError::InvalidRequest);
                }
                Ok(ProjectToolResponse::Task {
                    task: self
                        .database
                        .transition_delivery(task_id, expected_version, DeliveryStatus::Approved)
                        .map_err(map_storage)?,
                })
            }
            ProjectToolRequest::WorktreeDiff { .. }
            | ProjectToolRequest::RunRequestInput { .. }
            | ProjectToolRequest::HumanAsk { .. }
            | ProjectToolRequest::ProjectPush { .. }
            | ProjectToolRequest::WorktreeCleanup { .. } => Err(ToolError::Unavailable),
        }
    }

    fn authorize(
        &self,
        actor: &ToolActorContext,
        descriptor: &ToolDescriptor,
        project_id: ProjectId,
    ) -> Result<(), ToolError> {
        if actor.project_id != project_id {
            return Err(ToolError::ProjectMismatch);
        }
        // Verify the project before touching any resource. This also prevents a
        // caller from using a random UUID to probe resource ownership.
        self.database.get_project(project_id).map_err(map_storage)?;
        if let Some(bot_id) = actor.bot_id {
            self.ensure_bot_project(bot_id, project_id)?;
        }
        if descriptor.requires_coordinator_or_user && actor.role == ToolActorRole::Worker {
            return Err(ToolError::RoleDenied);
        }
        for scope in &descriptor.required_scopes {
            let granted = if descriptor.name == "task.merge" {
                actor
                    .scopes
                    .iter()
                    .any(|scope| scope == "task:write" || scope == "delivery:approve")
            } else {
                actor.scopes.iter().any(|granted| granted == scope)
            };
            if !granted {
                return Err(ToolError::MissingScope {
                    scope: scope.clone(),
                });
            }
        }
        Ok(())
    }

    fn ensure_task_project(
        &self,
        task_id: TaskId,
        project_id: ProjectId,
    ) -> Result<Task, ToolError> {
        let task = self.database.get_task(task_id).map_err(map_storage)?;
        if task.project_id != project_id {
            return Err(ToolError::ResourceProjectMismatch);
        }
        Ok(task)
    }

    fn ensure_bot_project(&self, bot_id: BotId, project_id: ProjectId) -> Result<Bot, ToolError> {
        let bot = self.database.get_bot(bot_id).map_err(map_storage)?;
        if bot.project_id != project_id {
            return Err(ToolError::ResourceProjectMismatch);
        }
        Ok(bot)
    }

    fn ensure_worker_bot_write(
        &self,
        actor: &ToolActorContext,
        target_bot_id: BotId,
    ) -> Result<(), ToolError> {
        if actor.role == ToolActorRole::Worker && actor.bot_id != Some(target_bot_id) {
            return Err(ToolError::RoleDenied);
        }
        Ok(())
    }
}

impl ProjectToolRequest {
    fn tool_name(&self) -> &'static str {
        match self {
            Self::ProjectRead { .. } => "project.read",
            Self::BotList { .. } => "bot.list",
            Self::BotSoulRead { .. } => "bot.soul.read",
            Self::BotSoulUpdate { .. } => "bot.soul.update",
            Self::BotMemoryRead { .. } => "bot.memory.read",
            Self::BotMemoryAppendFact { .. } => "bot.memory.append_fact",
            Self::BotMemorySearch { .. } => "bot.memory.search",
            Self::BotMemoryNoteList { .. } => "bot.memory.note.list",
            Self::BotMemoryNoteRead { .. } => "bot.memory.note.read",
            Self::BotMemoryNoteWrite { .. } => "bot.memory.note.write",
            Self::TaskList { .. } => "task.list",
            Self::TaskCreate { .. } => "task.create",
            Self::TaskAssign { .. } => "task.assign",
            Self::TaskUpdate { .. } => "task.update",
            Self::TaskAddDependency { .. } => "task.add_dependency",
            Self::ProjectSchedule { .. } => "project.schedule",
            Self::MessageSend { .. } => "message.send",
            Self::ArtifactPublish { .. } => "artifact.publish",
            Self::WorktreeDiff { .. } => "worktree.diff",
            Self::RunStatus { .. } => "run.status",
            Self::RunRequestInput { .. } => "run.request_input",
            Self::HumanAsk { .. } => "human.ask",
            Self::TaskMerge { .. } => "task.merge",
            Self::ProjectPush { .. } => "project.push",
            Self::WorktreeCleanup { .. } => "worktree.cleanup",
        }
    }

    fn project_id(&self) -> ProjectId {
        match self {
            Self::ProjectRead { project_id }
            | Self::BotList { project_id }
            | Self::BotSoulRead { project_id, .. }
            | Self::BotSoulUpdate { project_id, .. }
            | Self::BotMemoryRead { project_id, .. }
            | Self::BotMemoryAppendFact { project_id, .. }
            | Self::BotMemorySearch { project_id, .. }
            | Self::BotMemoryNoteList { project_id, .. }
            | Self::BotMemoryNoteRead { project_id, .. }
            | Self::BotMemoryNoteWrite { project_id, .. }
            | Self::TaskList { project_id }
            | Self::TaskCreate { project_id, .. }
            | Self::TaskAssign { project_id, .. }
            | Self::TaskUpdate { project_id, .. }
            | Self::TaskAddDependency { project_id, .. }
            | Self::ProjectSchedule { project_id, .. }
            | Self::MessageSend { project_id, .. }
            | Self::ArtifactPublish { project_id, .. }
            | Self::WorktreeDiff { project_id, .. }
            | Self::RunStatus { project_id, .. }
            | Self::RunRequestInput { project_id, .. }
            | Self::HumanAsk { project_id, .. }
            | Self::TaskMerge { project_id, .. }
            | Self::ProjectPush { project_id, .. }
            | Self::WorktreeCleanup { project_id, .. } => *project_id,
        }
    }
}

fn map_storage(error: StorageError) -> ToolError {
    if matches!(error, StorageError::VersionConflict { .. }) {
        ToolError::VersionConflict
    } else {
        ToolError::Storage(error)
    }
}
