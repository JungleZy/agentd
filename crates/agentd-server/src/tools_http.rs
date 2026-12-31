use super::*;
use agentd_protocol::{
    EvaluateTaskDeliveryResponseDto, MergeDecisionDto, MergePolicyDto, ProjectToolCallResponseDto,
    ProjectToolDescriptorDto, ProjectToolsResponseDto,
};

pub(crate) async fn evaluate_delivery(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<TaskId>,
    Json(request): Json<EvaluateDeliveryRequest>,
) -> Result<Json<EvaluateTaskDeliveryResponseDto>, ApiError> {
    let client = authenticate(&headers, &state, "task:write")?;
    let task = state.database.get_task(task_id)?;
    let project = state.database.get_project(task.project_id)?;
    if task.version != request.expected_version {
        return Err(ApiError::Storage(StorageError::VersionConflict {
            kind: "task",
            id: task_id.to_string(),
            expected: request.expected_version,
            actual: task.version,
        }));
    }
    let input = MergeEvaluationInput {
        project_policy: request.project_policy.unwrap_or(project.merge_policy),
        task_policy_override: request
            .task_policy_override
            .unwrap_or(task.merge_policy_override),
        task_status: task.status,
        delivery_status: task.delivery_status,
        tests_passed: request.tests_passed,
        review_approved: request.review_approved,
        coordinator_recommends_approval: request.coordinator_recommends_approval,
        actor_role: request.actor_role,
        actor_scopes: client.granted_scopes,
    };
    let effective_policy = effective_merge_policy(input.project_policy, input.task_policy_override);
    let decision = evaluate_merge_policy(&input);
    let mut latest_task = task;
    let mut applied = false;
    if request.apply_if_approved && decision == MergeDecision::Approve {
        latest_task = state.database.transition_delivery(
            task_id,
            request.expected_version,
            DeliveryStatus::Approved,
        )?;
        applied = true;
    }
    Ok(Json(EvaluateTaskDeliveryResponseDto {
        protocol: PROTOCOL_VERSION,
        effective_policy: merge_policy_dto(effective_policy),
        decision: merge_decision_dto(decision),
        applied,
        task: latest_task,
    }))
}

pub(crate) async fn list_project_tools(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Query(query): Query<ProjectToolsQuery>,
) -> Result<Json<ProjectToolsResponseDto>, ApiError> {
    let client = authenticate(&headers, &state, "project:read")?;
    state.database.get_project(project_id)?;
    validate_tool_bot(&state, project_id, query.bot_id)?;
    let actor = ToolActorContext {
        project_id,
        bot_id: query.bot_id,
        role: query.role.unwrap_or(ToolActorRole::AuthorizedUser),
        scopes: client.granted_scopes,
    };
    let tools = ProjectToolExecutor::new(state.database).list_tools(&actor);
    Ok(Json(ProjectToolsResponseDto {
        protocol: PROTOCOL_VERSION,
        project_id,
        actor_role: tool_role_name(actor.role).to_string(),
        bot_id: actor.bot_id,
        tools: tools
            .into_iter()
            .map(|tool| ProjectToolDescriptorDto {
                name: tool.name,
                required_scopes: tool.required_scopes,
                requires_coordinator_or_user: tool.requires_coordinator_or_user,
                high_privilege: tool.high_privilege,
                description: tool.description,
            })
            .collect(),
    }))
}

pub(crate) async fn call_project_tool(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<ProjectToolCallRequest>,
) -> Result<Json<ProjectToolCallResponseDto>, ApiError> {
    match &request.request {
        ProjectToolRequest::WorktreeDiff {
            project_id: request_project_id,
            worktree_id,
        } => {
            if *request_project_id != project_id {
                return Err(ApiError::Forbidden);
            }
            authenticate(&headers, &state, "project:read")?;
            state.database.get_project(project_id)?;
            validate_tool_bot(&state, project_id, request.bot_id)?;
            let worktree = state.database.get_worktree(*worktree_id)?;
            if worktree.project_id != project_id {
                return Err(ApiError::Forbidden);
            }
            if worktree.status == WorktreeStatus::Removed {
                return Err(ApiError::BadRequest(
                    "worktree has been removed".to_string(),
                ));
            }
            let diff =
                build_worktree_diff_response(&state, &worktree, MAX_WORKTREE_DIFF_BYTES).await?;
            return Ok(Json(ProjectToolCallResponseDto {
                protocol: PROTOCOL_VERSION,
                project_id,
                result: serde_json::to_value(diff)
                    .map_err(|_| ApiError::BadRequest("worktree diff response failed".into()))?,
            }));
        }
        ProjectToolRequest::HumanAsk {
            project_id: request_project_id,
            task_id,
            question,
        } => {
            if *request_project_id != project_id {
                return Err(ApiError::Forbidden);
            }
            authenticate(&headers, &state, "task:write")?;
            state.database.get_project(project_id)?;
            validate_tool_bot(&state, project_id, request.bot_id)?;
            if question.trim().is_empty() {
                return Err(ApiError::BadRequest("question is required".to_string()));
            }
            if let Some(task_id) = task_id {
                let task = state.database.get_task(*task_id)?;
                if task.project_id != project_id {
                    return Err(ApiError::Forbidden);
                }
            }
            let message = state.database.create_message(
                project_id,
                *task_id,
                request.bot_id,
                None,
                question.clone(),
            )?;
            let result = serde_json::to_value(agentd_orchestration::ProjectToolResponse::Message {
                message,
            })
            .map_err(|_| ApiError::BadRequest("human ask response failed".into()))?;
            return Ok(Json(ProjectToolCallResponseDto {
                protocol: PROTOCOL_VERSION,
                project_id,
                result,
            }));
        }
        _ => {}
    }
    let client = authenticate_any(
        &headers,
        &state,
        &["project:read", "project:write", "task:write", "run:control"],
    )?;
    validate_tool_bot(&state, project_id, request.bot_id)?;
    let actor = ToolActorContext {
        project_id,
        bot_id: request.bot_id,
        role: request.actor_role,
        scopes: client.granted_scopes,
    };
    let result = ProjectToolExecutor::new(state.database)
        .execute(&actor, request.request)
        .map_err(map_tool_error)?;
    Ok(Json(ProjectToolCallResponseDto {
        protocol: PROTOCOL_VERSION,
        project_id,
        result: serde_json::to_value(result)
            .map_err(|_| ApiError::BadRequest("project tool response failed".into()))?,
    }))
}

fn validate_tool_bot(
    state: &AppState,
    project_id: ProjectId,
    bot_id: Option<Uuid>,
) -> Result<(), ApiError> {
    if let Some(bot_id) = bot_id {
        if state.database.get_bot(bot_id)?.project_id != project_id {
            return Err(ApiError::Forbidden);
        }
    }
    Ok(())
}

fn map_tool_error(error: ToolError) -> ApiError {
    match error {
        ToolError::PermissionDenied
        | ToolError::MissingScope { .. }
        | ToolError::RoleDenied
        | ToolError::ProjectMismatch
        | ToolError::ResourceProjectMismatch => ApiError::Forbidden,
        ToolError::VersionConflict | ToolError::Storage(StorageError::VersionConflict { .. }) => {
            ApiError::Conflict("project tool version conflict".into())
        }
        ToolError::InvalidRequest => ApiError::BadRequest("invalid project tool request".into()),
        ToolError::Unavailable => ApiError::NotImplemented,
        ToolError::Storage(_) => ApiError::BadRequest("project tool operation failed".into()),
    }
}

fn tool_role_name(role: ToolActorRole) -> &'static str {
    match role {
        ToolActorRole::Worker => "worker",
        ToolActorRole::Coordinator => "coordinator",
        ToolActorRole::AuthorizedUser => "authorized_user",
    }
}

fn merge_policy_dto(policy: MergePolicy) -> MergePolicyDto {
    match policy {
        MergePolicy::Manual => MergePolicyDto::Manual,
        MergePolicy::AutoAfterTests => MergePolicyDto::AutoAfterTests,
        MergePolicy::AutoAfterReview => MergePolicyDto::AutoAfterReview,
        MergePolicy::CoordinatorDecides => MergePolicyDto::CoordinatorDecides,
    }
}

fn merge_decision_dto(decision: MergeDecision) -> MergeDecisionDto {
    match decision {
        MergeDecision::Approve => MergeDecisionDto::Approve,
        MergeDecision::WaitForManualApproval => MergeDecisionDto::WaitForManualApproval,
        MergeDecision::WaitForTests => MergeDecisionDto::WaitForTests,
        MergeDecision::WaitForReview => MergeDecisionDto::WaitForReview,
        MergeDecision::WaitForCoordinator => MergeDecisionDto::WaitForCoordinator,
        MergeDecision::Deny { reason } => MergeDecisionDto::Deny { reason },
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct DispatchHttpRequest {
    pub request_id: Uuid,
    pub message_id: Uuid,
    pub mentions: Vec<DispatchHttpMention>,
    #[serde(default)]
    pub task_targets: Vec<Option<Uuid>>,
    #[serde(default)]
    pub policies: Vec<agentd_orchestration::WakePolicy>,
    #[serde(default)]
    pub contexts: Vec<agentd_orchestration::DispatchContext>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum DispatchHttpMention {
    Bot {
        bot_id: Uuid,
        name: Option<String>,
        syntax: Option<String>,
    },
    Unknown {
        syntax: String,
        ordinal: usize,
    },
}

#[derive(Debug, Serialize)]
pub(crate) struct DispatchHttpResponse {
    pub protocol: u32,
    pub receipts: Vec<agentd_orchestration::DispatchExecutionTargetReceipt>,
}

struct HttpDispatchExecutor;
impl agentd_orchestration::DispatchExecutor for HttpDispatchExecutor {
    type Error = ();
    fn execute_dispatch(
        &self,
        input: &agentd_orchestration::DispatchInput,
        _decision: &agentd_orchestration::DispatchDecision,
        delivery: &agentd_orchestration::PersistedDispatchDelivery,
    ) -> Result<agentd_orchestration::DispatchExecutionReceipt, Self::Error> {
        Ok(agentd_orchestration::DispatchExecutionReceipt {
            operation_id: delivery.delivery_id,
            run_id: None,
            task_id: input.task_id,
            reused: delivery.reused,
        })
    }
}

pub(crate) async fn dispatch_message(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<DispatchHttpRequest>,
) -> Result<Json<DispatchHttpResponse>, ApiError> {
    dispatch_message_inner(state, headers, project_id, request, false)
}

pub(crate) async fn retry_dispatch_message(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<DispatchHttpRequest>,
) -> Result<Json<DispatchHttpResponse>, ApiError> {
    dispatch_message_inner(state, headers, project_id, request, true)
}

fn dispatch_message_inner(
    state: AppState,
    headers: HeaderMap,
    project_id: ProjectId,
    request: DispatchHttpRequest,
    retry: bool,
) -> Result<Json<DispatchHttpResponse>, ApiError> {
    authenticate_any(
        &headers,
        &state,
        &["task:write", "delivery:write", "project:write"],
    )?;
    state
        .database
        .get_project(project_id)
        .map_err(|_| ApiError::Forbidden)?;
    let message_exists = state
        .database
        .list_messages(project_id, None)
        .map_err(|_| ApiError::Forbidden)?
        .into_iter()
        .any(|message| message.id == request.message_id);
    if !message_exists {
        return Err(ApiError::Forbidden);
    }
    let mentions = request
        .mentions
        .into_iter()
        .map(|m| -> Result<_, ApiError> {
            Ok(match m {
                DispatchHttpMention::Bot {
                    bot_id,
                    name,
                    syntax,
                } => {
                    if state
                        .database
                        .get_bot(bot_id)
                        .map(|bot| bot.project_id != project_id)
                        .unwrap_or(true)
                    {
                        return Err(ApiError::Forbidden);
                    }
                    agentd_orchestration::MessageMentionTarget::Resolved(
                        agentd_orchestration::BotMention {
                            bot_id,
                            name: name.unwrap_or_default(),
                            syntax: syntax.unwrap_or_default(),
                            ordinal: 0,
                        },
                    )
                }
                DispatchHttpMention::Unknown { syntax, ordinal } => {
                    agentd_orchestration::MessageMentionTarget::Unknown { syntax, ordinal }
                }
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let plan = agentd_orchestration::DispatchPlanRequest::new(
        project_id,
        request.message_id,
        request.request_id,
        mentions,
        request.task_targets,
        request.policies,
        request.contexts,
    );
    let result = if retry {
        agentd_orchestration::retry_dispatch_plan_with_executor(
            &*state.database,
            &HttpDispatchExecutor,
            &plan,
        )
    } else {
        agentd_orchestration::apply_dispatch_plan_with_executor(
            &*state.database,
            &HttpDispatchExecutor,
            &plan,
        )
    };
    let receipts = result.map_err(|_| ApiError::BadRequest("dispatch failed".into()))?;
    Ok(Json(DispatchHttpResponse {
        protocol: PROTOCOL_VERSION,
        receipts,
    }))
}
