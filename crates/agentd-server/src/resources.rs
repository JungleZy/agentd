use super::*;
use agentd_protocol::{
    AnswerHumanDecisionRequestDto, BindMessageDeliveryRunRequestDto, CreateHumanDecisionRequestDto,
    CreateMessageDeliveryRequestDto, HumanDecisionDto, HumanDecisionResponseDto,
    HumanDecisionStatusDto, HumanDecisionsResponseDto, IncrementMessageDeliveryAttemptRequestDto,
    MessageDeliveriesResponseDto, MessageDeliveryDto, MessageDeliveryResponseDto,
    MessageDeliveryStatusDto, TransitionHumanDecisionRequestDto,
    TransitionMessageDeliveryRequestDto,
};
use agentd_storage::{
    HumanDecision, HumanDecisionStatus, MemoryProposal, MemoryProposalInput, MemoryProposalState,
    MessageDelivery, MessageDeliveryStatus, OperationRecord, OperationStatus,
};

const MAX_MEMORY_PROPOSAL_SOURCE_MARKER_BYTES: usize = 256;
const MAX_MEMORY_PROPOSAL_LIST_LIMIT: usize = 100;
const MAX_MEMORY_PROPOSAL_SUMMARY_BYTES: usize = 1024;
const MAX_MEMORY_PROPOSAL_CONTENT_BYTES: usize = 256 * 1024;

#[derive(Debug, Deserialize)]
pub(crate) struct CreateMemoryProposalRequest {
    #[serde(default = "Uuid::new_v4")]
    pub id: Uuid,
    pub request_id: Uuid,
    pub bot_id: Uuid,
    pub task_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub summary: String,
    pub content: String,
    pub source_start: Option<i64>,
    pub source_end: Option<i64>,
    pub source_marker: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct MemoryProposalTransitionRequest {
    pub request_id: Uuid,
    pub expected_version: i64,
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct MemoryProposalListQuery {
    #[serde(alias = "state")]
    pub status: Option<String>,
    pub limit: Option<usize>,
    pub include_content: Option<bool>,
}

#[derive(Debug, Serialize)]
struct MemoryProposalDto {
    id: Uuid,
    project_id: ProjectId,
    task_id: Option<Uuid>,
    run_id: Option<Uuid>,
    bot_id: Uuid,
    summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<String>,
    content_hash: String,
    source_start: Option<i64>,
    source_end: Option<i64>,
    source_marker: Option<String>,
    state: &'static str,
    request_id: String,
    version: i64,
    created_at: chrono::DateTime<chrono::Utc>,
    updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize)]
pub(crate) struct MemoryProposalResponse {
    protocol: u32,
    operation_id: Uuid,
    request_id: Uuid,
    proposal: MemoryProposalDto,
}

#[derive(Debug, Serialize)]
pub(crate) struct MemoryProposalListResponse {
    protocol: u32,
    project_id: ProjectId,
    proposals: Vec<MemoryProposalDto>,
}

fn sanitize_memory_proposal_text(value: &str, max_bytes: usize) -> String {
    let normalized = value
        .chars()
        .filter(|character| !character.is_control())
        .collect::<String>();
    let normalized = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut end = normalized.len().min(max_bytes);
    while end > 0 && !normalized.is_char_boundary(end) {
        end -= 1;
    }
    normalized[..end].to_string()
}

fn memory_proposal_state_name(state: MemoryProposalState) -> &'static str {
    match state {
        MemoryProposalState::Suggested => "suggested",
        MemoryProposalState::Accepted => "accepted",
        MemoryProposalState::Rejected => "rejected",
        MemoryProposalState::Superseded => "superseded",
    }
}

fn memory_proposal_dto(proposal: MemoryProposal, include_content: bool) -> MemoryProposalDto {
    MemoryProposalDto {
        id: proposal.id,
        project_id: proposal.project_id,
        task_id: proposal.task_id,
        run_id: proposal.run_id,
        bot_id: proposal.bot_id,
        summary: sanitize_memory_proposal_text(
            &proposal.summary,
            MAX_MEMORY_PROPOSAL_SUMMARY_BYTES,
        ),
        content: include_content.then(|| {
            sanitize_memory_proposal_text(&proposal.content, MAX_MEMORY_PROPOSAL_CONTENT_BYTES)
        }),
        content_hash: sanitize_memory_proposal_text(&proposal.content_hash, 64),
        source_start: proposal.source_start,
        source_end: proposal.source_end,
        source_marker: proposal.source_marker.map(|marker| {
            sanitize_memory_proposal_text(&marker, MAX_MEMORY_PROPOSAL_SOURCE_MARKER_BYTES)
        }),
        state: memory_proposal_state_name(proposal.state),
        request_id: sanitize_memory_proposal_text(&proposal.request_id, 128),
        version: proposal.version,
        created_at: proposal.created_at,
        updated_at: proposal.updated_at,
    }
}

fn memory_proposal_storage_error(error: StorageError, operation: &'static str) -> ApiError {
    match error {
        StorageError::VersionConflict { expected, actual, .. } => ApiError::Conflict(format!(
            "memory proposal version conflict: expected_version={expected}, current_version={actual}"
        )),
        StorageError::MemoryProposalRequestConflict { .. } => ApiError::Conflict(
            "memory proposal request_id conflict: request ID is already used for another proposal scope"
                .to_string(),
        ),
        StorageError::InvalidIdentifier(reason) if reason == "invalid proposal transition" => {
            ApiError::Conflict("memory proposal transition is not allowed".to_string())
        }
        StorageError::InvalidIdentifier(_)
        | StorageError::InvalidBotMemory { .. }
        | StorageError::BotMemoryTooLarge { .. }
        | StorageError::Database(_) => {
            ApiError::BadRequest(format!("invalid memory proposal {operation} request"))
        }
        other => ApiError::Storage(other),
    }
}

fn ensure_memory_proposal_project(
    proposal: &MemoryProposal,
    project_id: ProjectId,
    client: &AuthClient,
) -> Result<(), ApiError> {
    if proposal.project_id != project_id
        || proposal
            .host_id
            .is_some_and(|host_id| host_id != client.host_id)
    {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

fn validate_memory_proposal_references(
    state: &AppState,
    project_id: ProjectId,
    bot_id: Uuid,
    task_id: Option<Uuid>,
    run_id: Option<Uuid>,
) -> Result<(), ApiError> {
    let bot = state
        .database
        .get_bot(bot_id)
        .map_err(|error| memory_proposal_storage_error(error, "create"))?;
    if bot.project_id != project_id {
        return Err(ApiError::Forbidden);
    }
    if let Some(task_id) = task_id {
        let task = state
            .database
            .get_task(task_id)
            .map_err(|error| memory_proposal_storage_error(error, "create"))?;
        if task.project_id != project_id {
            return Err(ApiError::Forbidden);
        }
    }
    if let Some(run_id) = run_id {
        let run = state
            .database
            .get_run(run_id)
            .map_err(|error| memory_proposal_storage_error(error, "create"))?;
        if run.project_id != project_id || run.bot_id != bot_id {
            return Err(ApiError::Forbidden);
        }
        if task_id.is_some_and(|task_id| run.task_id != task_id) {
            return Err(ApiError::Forbidden);
        }
    }
    Ok(())
}

fn validate_memory_proposal_record(
    state: &AppState,
    proposal: &MemoryProposal,
) -> Result<(), ApiError> {
    validate_memory_proposal_references(
        state,
        proposal.project_id,
        proposal.bot_id,
        proposal.task_id,
        proposal.run_id,
    )
}

fn memory_proposal_status_matches(proposal: &MemoryProposal, status: Option<&str>) -> bool {
    status.is_none_or(|status| status == memory_proposal_state_name(proposal.state))
}

fn memory_proposal_ids(state: &AppState) -> Result<Vec<Uuid>, ApiError> {
    let mut cursor = 0_i64;
    let mut ids = Vec::new();
    loop {
        let page = state
            .database
            .event_page(cursor)
            .map_err(|error| memory_proposal_storage_error(error, "list"))?;
        if page.snapshot_required && page.events.is_empty() {
            let floor = page.event_floor();
            if floor <= cursor {
                break;
            }
            cursor = floor;
            continue;
        }
        for event in &page.events {
            if event.name == "memory_proposal.suggested" && event.entity_kind == "memory_proposal" {
                if let Ok(id) = Uuid::parse_str(&event.entity_id) {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
        }
        if page.events.is_empty() || page.last_event_seq <= cursor {
            break;
        }
        cursor = page
            .events
            .last()
            .map_or(page.last_event_seq, |event| event.sequence);
        if cursor >= page.last_event_seq {
            break;
        }
    }
    Ok(ids)
}

pub(crate) async fn create_memory_proposal(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<CreateMemoryProposalRequest>,
) -> Result<(StatusCode, Json<MemoryProposalResponse>), ApiError> {
    let client = authenticate_any(&headers, &state, &["project:write", "run:control"])?;
    state
        .database
        .get_project(project_id)
        .map_err(|error| memory_proposal_storage_error(error, "create"))?;
    if request.source_start.is_some_and(|value| value < 0)
        || request.source_end.is_some_and(|value| value < 0)
        || matches!((request.source_start, request.source_end), (Some(start), Some(end)) if end < start)
    {
        return Err(ApiError::BadRequest(
            "invalid memory proposal source range".to_string(),
        ));
    }
    let summary =
        sanitize_memory_proposal_text(&request.summary, MAX_MEMORY_PROPOSAL_SUMMARY_BYTES);
    let content =
        sanitize_memory_proposal_text(&request.content, MAX_MEMORY_PROPOSAL_CONTENT_BYTES);
    let source_marker = request.source_marker.as_deref().map(|marker| {
        sanitize_memory_proposal_text(marker, MAX_MEMORY_PROPOSAL_SOURCE_MARKER_BYTES)
    });
    if summary.is_empty() || content.is_empty() {
        return Err(ApiError::BadRequest(
            "memory proposal summary and content are required".to_string(),
        ));
    }
    validate_memory_proposal_references(
        &state,
        project_id,
        request.bot_id,
        request.task_id,
        request.run_id,
    )?;
    let proposal = state
        .database
        .create_memory_proposal(MemoryProposalInput {
            id: request.id,
            host_id: Some(client.host_id),
            project_id,
            task_id: request.task_id,
            run_id: request.run_id,
            bot_id: request.bot_id,
            summary,
            content,
            source_start: request.source_start,
            source_end: request.source_end,
            source_marker,
            request_id: request.request_id.to_string(),
        })
        .map_err(|error| memory_proposal_storage_error(error, "create"))?;
    ensure_memory_proposal_project(&proposal, project_id, &client)?;
    Ok((
        StatusCode::CREATED,
        Json(MemoryProposalResponse {
            protocol: PROTOCOL_VERSION,
            operation_id: proposal.id,
            request_id: request.request_id,
            proposal: memory_proposal_dto(proposal, false),
        }),
    ))
}

pub(crate) async fn list_memory_proposals(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Query(query): Query<MemoryProposalListQuery>,
) -> Result<Json<MemoryProposalListResponse>, ApiError> {
    let client = authenticate(&headers, &state, "project:read")?;
    state
        .database
        .get_project(project_id)
        .map_err(|error| memory_proposal_storage_error(error, "list"))?;
    if query.status.as_deref().is_some_and(|status| {
        !matches!(status, "suggested" | "accepted" | "rejected" | "superseded")
    }) {
        return Err(ApiError::BadRequest(
            "invalid memory proposal status".to_string(),
        ));
    }
    let limit = query
        .limit
        .unwrap_or(MAX_MEMORY_PROPOSAL_LIST_LIMIT)
        .min(MAX_MEMORY_PROPOSAL_LIST_LIMIT);
    let include_content = query.include_content.unwrap_or(false);
    let mut proposals = Vec::new();
    let mut records = Vec::new();
    for id in memory_proposal_ids(&state)? {
        let Ok(proposal) = state.database.get_memory_proposal(id) else {
            continue;
        };
        if proposal.project_id != project_id
            || proposal
                .host_id
                .is_some_and(|host_id| host_id != client.host_id)
            || !memory_proposal_status_matches(&proposal, query.status.as_deref())
        {
            continue;
        }
        validate_memory_proposal_record(&state, &proposal)?;
        records.push(proposal);
    }
    records.sort_by_key(|proposal| proposal.created_at);
    for proposal in records.into_iter().take(limit) {
        proposals.push(memory_proposal_dto(proposal, include_content));
    }
    Ok(Json(MemoryProposalListResponse {
        protocol: PROTOCOL_VERSION,
        project_id,
        proposals,
    }))
}

pub(crate) async fn get_memory_proposal(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(proposal_id): Path<Uuid>,
    Query(query): Query<MemoryProposalListQuery>,
) -> Result<Json<MemoryProposalResponse>, ApiError> {
    let client = authenticate(&headers, &state, "project:read")?;
    let proposal = state
        .database
        .get_memory_proposal(proposal_id)
        .map_err(|error| memory_proposal_storage_error(error, "get"))?;
    ensure_memory_proposal_project(&proposal, proposal.project_id, &client)?;
    validate_memory_proposal_record(&state, &proposal)?;
    Ok(Json(MemoryProposalResponse {
        protocol: PROTOCOL_VERSION,
        operation_id: proposal.id,
        request_id: proposal.request_id.parse::<Uuid>().unwrap_or(proposal.id),
        proposal: memory_proposal_dto(proposal, query.include_content.unwrap_or(true)),
    }))
}

async fn transition_memory_proposal_to(
    state: AppState,
    headers: HeaderMap,
    proposal_id: Uuid,
    request: MemoryProposalTransitionRequest,
    target: MemoryProposalState,
) -> Result<Json<MemoryProposalResponse>, ApiError> {
    let client = authenticate_any(&headers, &state, &["project:write", "run:control"])?;
    if request.expected_version < 1 {
        return Err(ApiError::BadRequest(
            "expected_version must be positive".to_string(),
        ));
    }
    let prior = state
        .database
        .get_memory_proposal(proposal_id)
        .map_err(|error| memory_proposal_storage_error(error, "transition"))?;
    ensure_memory_proposal_project(&prior, prior.project_id, &client)?;
    validate_memory_proposal_record(&state, &prior)?;
    let operation = claim_lifecycle_operation(
        &state,
        request.request_id,
        match target {
            MemoryProposalState::Accepted => "memory_proposal.accept",
            MemoryProposalState::Rejected => "memory_proposal.reject",
            MemoryProposalState::Superseded => "memory_proposal.supersede",
            MemoryProposalState::Suggested => "memory_proposal.transition",
        },
        Some(prior.project_id),
        json!({
            "proposal_id": proposal_id,
            "task_id": prior.task_id,
            "run_id": prior.run_id,
            "bot_id": prior.bot_id,
            "expected_version": request.expected_version,
            "state": memory_proposal_state_name(target),
        }),
    )?;
    let operation_id = state
        .database
        .get_operation_by_request_id(request.request_id)
        .map_err(|error| memory_proposal_storage_error(error, "transition"))?
        .map(|operation| operation.id)
        .unwrap_or(proposal_id);
    if let ClaimedLifecycleOperation::Claimed(operation) = operation {
        let result = state.database.transition_memory_proposal_with_request_id(
            proposal_id,
            request.expected_version,
            target,
            &request.request_id.to_string(),
        );
        if let Err(error) = result {
            fail_lifecycle_operation(&state, &operation);
            return Err(memory_proposal_storage_error(error, "transition"));
        }
        complete_lifecycle_operation(&state, &operation);
    }
    let proposal = state
        .database
        .get_memory_proposal(proposal_id)
        .map_err(|error| memory_proposal_storage_error(error, "transition"))?;
    ensure_memory_proposal_project(&proposal, prior.project_id, &client)?;
    validate_memory_proposal_record(&state, &proposal)?;
    Ok(Json(MemoryProposalResponse {
        protocol: PROTOCOL_VERSION,
        operation_id,
        request_id: request.request_id,
        proposal: memory_proposal_dto(proposal, false),
    }))
}

pub(crate) async fn accept_memory_proposal(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(proposal_id): Path<Uuid>,
    Json(request): Json<MemoryProposalTransitionRequest>,
) -> Result<Json<MemoryProposalResponse>, ApiError> {
    transition_memory_proposal_to(
        state,
        headers,
        proposal_id,
        request,
        MemoryProposalState::Accepted,
    )
    .await
}

pub(crate) async fn reject_memory_proposal(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(proposal_id): Path<Uuid>,
    Json(request): Json<MemoryProposalTransitionRequest>,
) -> Result<Json<MemoryProposalResponse>, ApiError> {
    transition_memory_proposal_to(
        state,
        headers,
        proposal_id,
        request,
        MemoryProposalState::Rejected,
    )
    .await
}

pub(crate) async fn supersede_memory_proposal(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(proposal_id): Path<Uuid>,
    Json(request): Json<MemoryProposalTransitionRequest>,
) -> Result<Json<MemoryProposalResponse>, ApiError> {
    transition_memory_proposal_to(
        state,
        headers,
        proposal_id,
        request,
        MemoryProposalState::Superseded,
    )
    .await
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct DeliveryListQuery {
    pub message_id: Option<Uuid>,
    pub task_id: Option<Uuid>,
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct DecisionListQuery {
    pub task_id: Option<Uuid>,
    pub bot_id: Option<Uuid>,
    pub status: Option<String>,
}

fn delivery_status_from_dto(status: MessageDeliveryStatusDto) -> MessageDeliveryStatus {
    match status {
        MessageDeliveryStatusDto::Pending => MessageDeliveryStatus::Pending,
        MessageDeliveryStatusDto::Accepted => MessageDeliveryStatus::Accepted,
        MessageDeliveryStatusDto::Ignored => MessageDeliveryStatus::Ignored,
        MessageDeliveryStatusDto::Running => MessageDeliveryStatus::Running,
        MessageDeliveryStatusDto::Done => MessageDeliveryStatus::Done,
        MessageDeliveryStatusDto::Failed => MessageDeliveryStatus::Failed,
    }
}

fn delivery_status_to_dto(status: &str) -> Result<MessageDeliveryStatusDto, ApiError> {
    match status {
        "pending" => Ok(MessageDeliveryStatusDto::Pending),
        "accepted" => Ok(MessageDeliveryStatusDto::Accepted),
        "ignored" => Ok(MessageDeliveryStatusDto::Ignored),
        "running" => Ok(MessageDeliveryStatusDto::Running),
        "done" => Ok(MessageDeliveryStatusDto::Done),
        "failed" => Ok(MessageDeliveryStatusDto::Failed),
        _ => Err(ApiError::BadRequest("invalid delivery status".to_string())),
    }
}

fn delivery_status_name(status: MessageDeliveryStatus) -> &'static str {
    match status {
        MessageDeliveryStatus::Pending => "pending",
        MessageDeliveryStatus::Accepted => "accepted",
        MessageDeliveryStatus::Ignored => "ignored",
        MessageDeliveryStatus::Running => "running",
        MessageDeliveryStatus::Done => "done",
        MessageDeliveryStatus::Failed => "failed",
    }
}

fn delivery_dto(delivery: MessageDelivery) -> Result<MessageDeliveryDto, ApiError> {
    Ok(MessageDeliveryDto {
        id: delivery.id,
        project_id: delivery.project_id,
        message_id: delivery.message_id,
        bot_id: delivery.bot_id,
        task_id: delivery.task_id,
        run_id: delivery.run_id,
        status: delivery_status_to_dto(&delivery.status)?,
        attempt: delivery.attempt,
        request_id: delivery.request_id,
        version: delivery.version,
        created_at: delivery.created_at,
        updated_at: delivery.updated_at,
    })
}

fn decision_status_to_dto(status: HumanDecisionStatus) -> HumanDecisionStatusDto {
    match status {
        HumanDecisionStatus::Pending => HumanDecisionStatusDto::Pending,
        HumanDecisionStatus::Answered => HumanDecisionStatusDto::Answered,
        HumanDecisionStatus::Expired => HumanDecisionStatusDto::Expired,
        HumanDecisionStatus::Cancelled => HumanDecisionStatusDto::Cancelled,
    }
}

fn decision_dto(decision: HumanDecision) -> HumanDecisionDto {
    HumanDecisionDto {
        id: decision.id,
        project_id: decision.project_id,
        question: decision.question,
        options: decision.options,
        default_option: decision.default_option,
        status: decision_status_to_dto(decision.status),
        answer: decision.answer,
        request_id: decision.request_id,
        version: decision.version,
        created_at: decision.created_at,
        updated_at: decision.updated_at,
    }
}

fn lifecycle_storage_error(error: StorageError, operation: &'static str) -> ApiError {
    let operation_request_conflict = error
        .to_string()
        .starts_with("operation request ID conflicts with an existing operation");
    if operation_request_conflict {
        return ApiError::Conflict("request ID is already used for another operation scope".into());
    }
    match error {
        // Storage intentionally collapses ownership, transition, and input
        // failures into this value.  Keep the HTTP error equally generic so a
        // caller cannot use it to probe another project's records or learn a
        // question, path, or secret from a rejected request.
        StorageError::InvalidOperationIntent
        | StorageError::InvalidIdentifier(_)
        | StorageError::Database(_) => ApiError::BadRequest(format!("invalid {operation} request")),
        other => ApiError::Storage(other),
    }
}

fn validate_actor_role(role: Option<&str>, operation: &'static str) -> Result<(), ApiError> {
    let Some(role) = role else {
        return Ok(());
    };
    let role = role.trim().to_ascii_lowercase();
    if matches!(role.as_str(), "coordinator" | "authorized_user" | "user")
        || (operation == "delivery" && role == "worker")
    {
        Ok(())
    } else {
        Err(ApiError::Forbidden)
    }
    .map_err(|error| match error {
        ApiError::Forbidden => ApiError::Forbidden,
        _ => ApiError::BadRequest(format!("invalid {operation} actor role")),
    })
}

fn actor_id(requested: Uuid, client: &AuthClient) -> Result<Uuid, ApiError> {
    if requested.is_nil() {
        return Err(ApiError::BadRequest(
            "actor identity is required".to_string(),
        ));
    }
    if requested != client.id {
        return Err(ApiError::Forbidden);
    }
    Ok(requested)
}

fn ensure_delivery_project(
    delivery: &MessageDelivery,
    project_id: ProjectId,
) -> Result<(), ApiError> {
    if delivery.project_id != project_id {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

fn ensure_decision_project(
    decision: &HumanDecision,
    project_id: ProjectId,
) -> Result<(), ApiError> {
    if decision.project_id != project_id {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

enum ClaimedLifecycleOperation {
    Existing,
    Claimed(Box<OperationRecord>),
}

fn claim_lifecycle_operation(
    state: &AppState,
    request_id: Uuid,
    kind: &'static str,
    project_id: Option<ProjectId>,
    intent: serde_json::Value,
) -> Result<ClaimedLifecycleOperation, ApiError> {
    let operation = state
        .database
        .create_or_get_operation_scoped(request_id, kind, intent.clone(), project_id, None, None)
        .map_err(|error| lifecycle_storage_error(error, "lifecycle"))?;
    if let Ok(existing_intent) = serde_json::from_str::<serde_json::Value>(&operation.intent_json) {
        if existing_intent != intent {
            return Err(ApiError::Conflict(
                "request ID is already used for another operation scope".into(),
            ));
        }
    }
    match operation.status {
        OperationStatus::Succeeded => Ok(ClaimedLifecycleOperation::Existing),
        OperationStatus::Running => Err(ApiError::Conflict(
            "lifecycle operation is already in progress".to_string(),
        )),
        OperationStatus::Pending | OperationStatus::Failed | OperationStatus::NeedsReconcile => {
            let claimed = state
                .database
                .claim_operation(operation.id, operation.version)
                .map_err(|error| lifecycle_storage_error(error, "lifecycle"))?;
            Ok(ClaimedLifecycleOperation::Claimed(Box::new(claimed)))
        }
    }
}

fn complete_lifecycle_operation(state: &AppState, operation: &OperationRecord) {
    let _ = state
        .database
        .succeed_operation_without_ref(operation.id, operation.version);
}

fn fail_lifecycle_operation(state: &AppState, operation: &OperationRecord) {
    let _ = state
        .database
        .fail_operation(operation.id, operation.version, "lifecycle_failed");
}

pub(crate) async fn create_message_delivery(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<CreateMessageDeliveryRequestDto>,
) -> Result<(StatusCode, Json<MessageDeliveryResponseDto>), ApiError> {
    authenticate_any(
        &headers,
        &state,
        &["delivery:write", "task:write", "project:write"],
    )?;
    state
        .database
        .get_project(project_id)
        .map_err(|error| lifecycle_storage_error(error, "delivery"))?;
    validate_actor_role(request.actor_role.as_deref(), "delivery")?;
    let delivery = state
        .database
        .create_message_delivery(
            project_id,
            request.message_id,
            request.bot_id,
            request.task_id,
            request.request_id,
        )
        .map_err(|error| lifecycle_storage_error(error, "delivery"))?;
    ensure_delivery_project(&delivery, project_id)?;
    Ok((
        StatusCode::CREATED,
        Json(MessageDeliveryResponseDto {
            protocol: PROTOCOL_VERSION,
            delivery: delivery_dto(delivery)?,
        }),
    ))
}

pub(crate) async fn list_message_deliveries(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Query(query): Query<DeliveryListQuery>,
) -> Result<Json<MessageDeliveriesResponseDto>, ApiError> {
    authenticate_any(&headers, &state, &["delivery:read", "project:read"])?;
    state
        .database
        .get_project(project_id)
        .map_err(|error| lifecycle_storage_error(error, "delivery"))?;
    if let Some(message_id) = query.message_id {
        let message_belongs = state
            .database
            .list_messages(project_id, None)
            .map_err(|error| lifecycle_storage_error(error, "delivery"))?
            .into_iter()
            .any(|message| message.id == message_id);
        if !message_belongs {
            return Err(ApiError::Forbidden);
        }
    }
    if let Some(task_id) = query.task_id {
        let task = state
            .database
            .get_task(task_id)
            .map_err(|error| lifecycle_storage_error(error, "delivery"))?;
        if task.project_id != project_id {
            return Err(ApiError::Forbidden);
        }
    }
    // The storage list helpers intentionally return all IDs from a query, but
    // hold their connection lock while reloading each row.  Rebuild this
    // projection from the redacted creation events instead, then use the
    // single-row getter so the API remains responsive and secret-free.
    let mut cursor = 0_i64;
    let mut delivery_ids = Vec::new();
    loop {
        let page = state
            .database
            .event_page(cursor)
            .map_err(|error| lifecycle_storage_error(error, "delivery"))?;
        if page.snapshot_required && page.events.is_empty() {
            let floor = page.event_floor();
            if floor <= cursor {
                break;
            }
            cursor = floor;
            continue;
        }
        for event in &page.events {
            if event.name == "message_delivery.created" && event.entity_kind == "message_delivery" {
                if let Ok(id) = Uuid::parse_str(&event.entity_id) {
                    delivery_ids.push(id);
                }
            }
        }
        if page.events.is_empty() || page.last_event_seq <= cursor {
            break;
        }
        cursor = page
            .events
            .last()
            .map_or(page.last_event_seq, |event| event.sequence);
        if cursor >= page.last_event_seq {
            break;
        }
    }
    let mut result = Vec::with_capacity(delivery_ids.len());
    for delivery_id in delivery_ids {
        let Ok(delivery) = state.database.get_message_delivery(delivery_id) else {
            continue;
        };
        ensure_delivery_project(&delivery, project_id)?;
        if query
            .message_id
            .is_some_and(|message_id| delivery.message_id != message_id)
            || query
                .task_id
                .is_some_and(|task_id| delivery.task_id != Some(task_id))
        {
            continue;
        }
        result.push(delivery_dto(delivery)?);
    }
    Ok(Json(MessageDeliveriesResponseDto {
        protocol: PROTOCOL_VERSION,
        project_id,
        deliveries: result,
    }))
}

pub(crate) async fn get_message_delivery(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(delivery_id): Path<Uuid>,
) -> Result<Json<MessageDeliveryResponseDto>, ApiError> {
    authenticate_any(&headers, &state, &["delivery:read", "project:read"])?;
    let delivery = state
        .database
        .get_message_delivery(delivery_id)
        .map_err(|error| lifecycle_storage_error(error, "delivery"))?;
    Ok(Json(MessageDeliveryResponseDto {
        protocol: PROTOCOL_VERSION,
        delivery: delivery_dto(delivery)?,
    }))
}

pub(crate) async fn transition_message_delivery(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(delivery_id): Path<Uuid>,
    Json(request): Json<TransitionMessageDeliveryRequestDto>,
) -> Result<Json<MessageDeliveryResponseDto>, ApiError> {
    authenticate_any(
        &headers,
        &state,
        &["delivery:write", "task:write", "project:write"],
    )?;
    validate_actor_role(request.actor_role.as_deref(), "delivery")?;
    let prior = state
        .database
        .get_message_delivery(delivery_id)
        .map_err(|error| lifecycle_storage_error(error, "delivery"))?;
    let next_status = delivery_status_from_dto(request.status);
    let operation = claim_lifecycle_operation(
        &state,
        request.request_id,
        "delivery.transition",
        Some(prior.project_id),
        json!({
            "delivery_id": delivery_id,
            "status": delivery_status_name(next_status),
            "run_id": request.run_id,
            "expected_version": request.expected_version,
        }),
    )?;
    if let ClaimedLifecycleOperation::Claimed(operation) = operation {
        if let Err(error) = state.database.transition_message_delivery(
            delivery_id,
            next_status,
            request.run_id,
            request.expected_version,
        ) {
            fail_lifecycle_operation(&state, &operation);
            return Err(lifecycle_storage_error(error, "delivery"));
        }
        complete_lifecycle_operation(&state, &operation);
    }
    let delivery = state
        .database
        .get_message_delivery(delivery_id)
        .map_err(|error| lifecycle_storage_error(error, "delivery"))?;
    if delivery.project_id != prior.project_id {
        return Err(ApiError::Forbidden);
    }
    Ok(Json(MessageDeliveryResponseDto {
        protocol: PROTOCOL_VERSION,
        delivery: delivery_dto(delivery)?,
    }))
}

pub(crate) async fn bind_message_delivery_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(delivery_id): Path<Uuid>,
    Json(request): Json<BindMessageDeliveryRunRequestDto>,
) -> Result<Json<MessageDeliveryResponseDto>, ApiError> {
    authenticate_any(
        &headers,
        &state,
        &["delivery:write", "task:write", "project:write"],
    )?;
    validate_actor_role(request.actor_role.as_deref(), "delivery")?;
    let prior = state
        .database
        .get_message_delivery(delivery_id)
        .map_err(|error| lifecycle_storage_error(error, "delivery"))?;
    let operation = claim_lifecycle_operation(
        &state,
        request.request_id,
        "delivery.bind_run",
        Some(prior.project_id),
        json!({
            "delivery_id": delivery_id,
            "run_id": request.run_id,
            "expected_version": request.expected_version,
        }),
    )?;
    if let ClaimedLifecycleOperation::Claimed(operation) = operation {
        if let Err(error) =
            state
                .database
                .bind_delivery_run(delivery_id, request.run_id, request.expected_version)
        {
            fail_lifecycle_operation(&state, &operation);
            return Err(lifecycle_storage_error(error, "delivery"));
        }
        complete_lifecycle_operation(&state, &operation);
    }
    let delivery = state
        .database
        .get_message_delivery(delivery_id)
        .map_err(|error| lifecycle_storage_error(error, "delivery"))?;
    Ok(Json(MessageDeliveryResponseDto {
        protocol: PROTOCOL_VERSION,
        delivery: delivery_dto(delivery)?,
    }))
}

pub(crate) async fn increment_message_delivery_attempt(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(delivery_id): Path<Uuid>,
    Json(request): Json<IncrementMessageDeliveryAttemptRequestDto>,
) -> Result<Json<MessageDeliveryResponseDto>, ApiError> {
    authenticate_any(
        &headers,
        &state,
        &["delivery:write", "task:write", "project:write"],
    )?;
    validate_actor_role(request.actor_role.as_deref(), "delivery")?;
    let prior = state
        .database
        .get_message_delivery(delivery_id)
        .map_err(|error| lifecycle_storage_error(error, "delivery"))?;
    let operation = claim_lifecycle_operation(
        &state,
        request.request_id,
        "delivery.attempt",
        Some(prior.project_id),
        json!({
            "delivery_id": delivery_id,
            "expected_version": request.expected_version,
        }),
    )?;
    if let ClaimedLifecycleOperation::Claimed(operation) = operation {
        if let Err(error) = state
            .database
            .increment_delivery_attempt(delivery_id, request.expected_version)
        {
            fail_lifecycle_operation(&state, &operation);
            return Err(lifecycle_storage_error(error, "delivery"));
        }
        complete_lifecycle_operation(&state, &operation);
    }
    let delivery = state
        .database
        .get_message_delivery(delivery_id)
        .map_err(|error| lifecycle_storage_error(error, "delivery"))?;
    Ok(Json(MessageDeliveryResponseDto {
        protocol: PROTOCOL_VERSION,
        delivery: delivery_dto(delivery)?,
    }))
}

pub(crate) async fn create_human_decision(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<CreateHumanDecisionRequestDto>,
) -> Result<(StatusCode, Json<HumanDecisionResponseDto>), ApiError> {
    authenticate_any(
        &headers,
        &state,
        &["decision:write", "task:write", "project:write"],
    )?;
    state
        .database
        .get_project(project_id)
        .map_err(|error| lifecycle_storage_error(error, "decision"))?;
    validate_actor_role(request.actor_role.as_deref(), "decision")?;
    let decision_id = state
        .database
        .create_human_decision_with_request(
            project_id,
            &request.question,
            &request.options,
            request.default_option.as_deref(),
            request.request_id,
        )
        .map_err(|error| lifecycle_storage_error(error, "decision"))?;
    let decision = state
        .database
        .get_human_decision(decision_id)
        .map_err(|error| lifecycle_storage_error(error, "decision"))?;
    ensure_decision_project(&decision, project_id)?;
    Ok((
        StatusCode::CREATED,
        Json(HumanDecisionResponseDto {
            protocol: PROTOCOL_VERSION,
            decision: decision_dto(decision),
        }),
    ))
}

pub(crate) async fn get_human_decision(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(decision_id): Path<Uuid>,
) -> Result<Json<HumanDecisionResponseDto>, ApiError> {
    authenticate_any(&headers, &state, &["decision:read", "project:read"])?;
    let decision = state
        .database
        .get_human_decision(decision_id)
        .map_err(|error| lifecycle_storage_error(error, "decision"))?;
    Ok(Json(HumanDecisionResponseDto {
        protocol: PROTOCOL_VERSION,
        decision: decision_dto(decision),
    }))
}

pub(crate) async fn list_human_decisions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Query(query): Query<DecisionListQuery>,
) -> Result<Json<HumanDecisionsResponseDto>, ApiError> {
    authenticate_any(&headers, &state, &["decision:read", "project:read"])?;
    state
        .database
        .get_project(project_id)
        .map_err(|error| lifecycle_storage_error(error, "decision"))?;
    if query
        .status
        .as_deref()
        .is_some_and(|status| !matches!(status, "pending" | "answered" | "expired" | "cancelled"))
    {
        return Err(ApiError::BadRequest("invalid decision status".to_string()));
    }
    // Human decisions are deliberately absent from the general snapshot.  The
    // lifecycle events expose only IDs and state, so they are a safe index for
    // rebuilding this project-scoped view without opening the SQLite handle.
    let mut cursor = 0_i64;
    let mut ids = Vec::new();
    loop {
        let page = state
            .database
            .event_page(cursor)
            .map_err(|error| lifecycle_storage_error(error, "decision"))?;
        if page.snapshot_required && page.events.is_empty() {
            let floor = page.event_floor();
            if floor <= cursor {
                break;
            }
            cursor = floor;
            continue;
        }
        for event in &page.events {
            if event.name == "human_decision.created" && event.entity_kind == "human_decision" {
                if let Ok(id) = Uuid::parse_str(&event.entity_id) {
                    ids.push(id);
                }
            }
        }
        if page.events.is_empty() || page.last_event_seq <= cursor {
            break;
        }
        cursor = page
            .events
            .last()
            .map_or(page.last_event_seq, |event| event.sequence);
        if cursor >= page.last_event_seq {
            break;
        }
    }
    let mut decisions = Vec::new();
    for id in ids {
        let Ok(decision) = state.database.get_human_decision(id) else {
            continue;
        };
        if decision.project_id != project_id {
            continue;
        }
        if query.status.as_deref().is_some_and(|status| {
            status
                != match decision.status {
                    HumanDecisionStatus::Pending => "pending",
                    HumanDecisionStatus::Answered => "answered",
                    HumanDecisionStatus::Expired => "expired",
                    HumanDecisionStatus::Cancelled => "cancelled",
                }
        }) {
            continue;
        }
        // The current storage API does not expose optional task/bot references
        // on HumanDecision.  Keep these filters fail-closed until those fields
        // are made part of the public storage value.
        if query.task_id.is_some() || query.bot_id.is_some() {
            continue;
        }
        decisions.push(decision_dto(decision));
    }
    decisions.sort_by_key(|decision| decision.created_at);
    Ok(Json(HumanDecisionsResponseDto {
        protocol: PROTOCOL_VERSION,
        project_id,
        decisions,
    }))
}

pub(crate) async fn answer_human_decision(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(decision_id): Path<Uuid>,
    Json(request): Json<AnswerHumanDecisionRequestDto>,
) -> Result<Json<HumanDecisionResponseDto>, ApiError> {
    let client = authenticate_any(
        &headers,
        &state,
        &[
            "decision:answer",
            "decision:write",
            "task:write",
            "project:write",
        ],
    )?;
    validate_actor_role(request.actor_role.as_deref(), "decision")?;
    let actor = actor_id(request.actor_id, &client)?;
    let prior = state
        .database
        .get_human_decision(decision_id)
        .map_err(|error| lifecycle_storage_error(error, "decision"))?;
    let operation = claim_lifecycle_operation(
        &state,
        request.request_id,
        "decision.answer",
        Some(prior.project_id),
        json!({
            "decision_id": decision_id,
            "actor_id": actor,
            "expected_version": request.expected_version,
        }),
    )?;
    if let ClaimedLifecycleOperation::Claimed(operation) = operation {
        if let Err(error) = state.database.answer_human_decision_with_identity(
            decision_id,
            &request.answer,
            request.expected_version,
            actor,
            request.request_id,
        ) {
            fail_lifecycle_operation(&state, &operation);
            return Err(lifecycle_storage_error(error, "decision"));
        }
        complete_lifecycle_operation(&state, &operation);
    }
    let decision = state
        .database
        .get_human_decision(decision_id)
        .map_err(|error| lifecycle_storage_error(error, "decision"))?;
    Ok(Json(HumanDecisionResponseDto {
        protocol: PROTOCOL_VERSION,
        decision: decision_dto(decision),
    }))
}

pub(crate) async fn cancel_human_decision(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(decision_id): Path<Uuid>,
    Json(request): Json<TransitionHumanDecisionRequestDto>,
) -> Result<Json<HumanDecisionResponseDto>, ApiError> {
    let client = authenticate_any(
        &headers,
        &state,
        &[
            "decision:answer",
            "decision:write",
            "task:write",
            "project:write",
        ],
    )?;
    validate_actor_role(request.actor_role.as_deref(), "decision")?;
    let actor = actor_id(request.actor_id, &client)?;
    let prior = state
        .database
        .get_human_decision(decision_id)
        .map_err(|error| lifecycle_storage_error(error, "decision"))?;
    let operation = claim_lifecycle_operation(
        &state,
        request.request_id,
        "decision.cancel",
        Some(prior.project_id),
        json!({
            "decision_id": decision_id,
            "actor_id": actor,
            "expected_version": request.expected_version,
        }),
    )?;
    if let ClaimedLifecycleOperation::Claimed(operation) = operation {
        if let Err(error) = state.database.cancel_human_decision_with_identity(
            decision_id,
            request.expected_version,
            actor,
            request.request_id,
        ) {
            fail_lifecycle_operation(&state, &operation);
            return Err(lifecycle_storage_error(error, "decision"));
        }
        complete_lifecycle_operation(&state, &operation);
    }
    let decision = state
        .database
        .get_human_decision(decision_id)
        .map_err(|error| lifecycle_storage_error(error, "decision"))?;
    Ok(Json(HumanDecisionResponseDto {
        protocol: PROTOCOL_VERSION,
        decision: decision_dto(decision),
    }))
}

pub(crate) async fn expire_human_decision(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(decision_id): Path<Uuid>,
    Json(request): Json<TransitionHumanDecisionRequestDto>,
) -> Result<Json<HumanDecisionResponseDto>, ApiError> {
    let client = authenticate_any(
        &headers,
        &state,
        &[
            "decision:answer",
            "decision:write",
            "task:write",
            "project:write",
        ],
    )?;
    validate_actor_role(request.actor_role.as_deref(), "decision")?;
    let actor = actor_id(request.actor_id, &client)?;
    let prior = state
        .database
        .get_human_decision(decision_id)
        .map_err(|error| lifecycle_storage_error(error, "decision"))?;
    let operation = claim_lifecycle_operation(
        &state,
        request.request_id,
        "decision.expire",
        Some(prior.project_id),
        json!({
            "decision_id": decision_id,
            "actor_id": actor,
            "expected_version": request.expected_version,
        }),
    )?;
    if let ClaimedLifecycleOperation::Claimed(operation) = operation {
        if let Err(error) = state.database.expire_human_decision_with_identity(
            decision_id,
            request.expected_version,
            actor,
            request.request_id,
        ) {
            fail_lifecycle_operation(&state, &operation);
            return Err(lifecycle_storage_error(error, "decision"));
        }
        complete_lifecycle_operation(&state, &operation);
    }
    let decision = state
        .database
        .get_human_decision(decision_id)
        .map_err(|error| lifecycle_storage_error(error, "decision"))?;
    Ok(Json(HumanDecisionResponseDto {
        protocol: PROTOCOL_VERSION,
        decision: decision_dto(decision),
    }))
}

pub(crate) async fn list_projects(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    Ok(Json(json!({ "projects": state.database.list_projects()? })))
}

pub(crate) async fn list_outbox_effects(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<OutboxQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "host:admin")?;
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    Ok(Json(json!({
        "protocol": PROTOCOL_VERSION,
        "effects": state.database.list_outbox_effects(query.status, limit)?
    })))
}

pub(crate) async fn create_project(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CreateProjectRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "project:write")?;
    if request.name.trim().is_empty() || request.root_path.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "project name and root_path are required".to_string(),
        ));
    }
    let project = state
        .database
        .create_project(request.name, request.root_path)?;
    Ok((StatusCode::CREATED, Json(json!({ "project": project }))))
}

pub(crate) async fn list_bots(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    Ok(Json(
        json!({ "bots": state.database.list_bots(project_id)? }),
    ))
}

pub(crate) async fn create_bot(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<CreateBotRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "project:write")?;
    if request.name.trim().is_empty() || request.role.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "bot name and role are required".to_string(),
        ));
    }
    let bot = state.database.create_bot(
        project_id,
        request.name,
        request.role,
        request.agent_kind,
        request.system_prompt,
    )?;
    Ok((StatusCode::CREATED, Json(json!({ "bot": bot }))))
}

pub(crate) async fn list_tasks(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    Ok(Json(
        json!({ "tasks": state.database.list_tasks(project_id)? }),
    ))
}

pub(crate) async fn create_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<CreateTaskRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "task:write")?;
    if request.title.trim().is_empty() {
        return Err(ApiError::BadRequest("task title is required".to_string()));
    }
    let task = state.database.create_task(
        project_id,
        request.title,
        request.description,
        request.assignee_bot_id,
    )?;
    Ok((StatusCode::CREATED, Json(json!({ "task": task }))))
}

pub(crate) async fn list_messages(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Query(query): Query<MessagesQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    state.database.get_project(project_id)?;
    Ok(Json(json!({
        "messages": state.database.list_messages(project_id, query.task_id)?
    })))
}

pub(crate) async fn create_message(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<CreateMessageRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "task:write")?;
    if request.body.trim().is_empty() {
        return Err(ApiError::BadRequest("message body is required".to_string()));
    }
    let message = state.database.create_message(
        project_id,
        request.task_id,
        request.sender_bot_id,
        request.recipient_bot_id,
        request.body,
    )?;
    Ok((StatusCode::CREATED, Json(json!({ "message": message }))))
}

pub(crate) async fn list_run_messages(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
    Query(query): Query<RunMessagesQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let client = authenticate(&headers, &state, "project:read")?;
    let run = state.database.get_run(run_id)?;
    let search = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if search.is_some_and(|value| value.chars().count() > 256) {
        return Err(ApiError::BadRequest(
            "message search is too long".to_string(),
        ));
    }
    let page = state.database.list_run_messages_page(
        run.id,
        query.before,
        search,
        query.limit.unwrap_or(50).min(100),
    )?;
    Ok(Json(json!({
        "protocol": PROTOCOL_VERSION,
        "run_id": run_id,
        "messages": page.messages,
        "next_cursor": page.next_cursor,
        "unread_count": state.database.unread_run_message_count(client.id, run.id)?
    })))
}

pub(crate) async fn create_run_message(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
    Json(request): Json<CreateRunMessageRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "terminal:operate")?;
    if request.protocol != PROTOCOL_VERSION {
        return Err(ApiError::BadRequest(
            "unsupported message protocol".to_string(),
        ));
    }
    if request.body.trim().is_empty() {
        return Err(ApiError::BadRequest("message body is required".to_string()));
    }
    let message = state.database.create_run_message(
        run_id,
        agentd_domain::MessageRole::User,
        request.body,
        None,
    )?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "protocol": PROTOCOL_VERSION, "message": message })),
    ))
}

pub(crate) async fn mark_run_messages_read(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(run_id): Path<RunId>,
    Json(request): Json<MarkRunMessagesReadRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let client = authenticate(&headers, &state, "project:read")?;
    state.database.get_run(run_id)?;
    state
        .database
        .mark_run_messages_read(client.id, run_id, request.message_id)?;
    Ok(Json(json!({
        "protocol": PROTOCOL_VERSION,
        "run_id": run_id,
        "unread_count": state.database.unread_run_message_count(client.id, run_id)?
    })))
}

pub(crate) async fn list_runs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authenticate(&headers, &state, "project:read")?;
    Ok(Json(json!({
        "runs": state.database.list_runs(project_id)?
    })))
}

pub(crate) async fn create_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<ProjectId>,
    Json(request): Json<CreateRunRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    authenticate(&headers, &state, "run:control")?;
    let run = state.database.create_run(
        project_id,
        request.task_id,
        request.bot_id,
        match request.worktree_id {
            Some(worktree_id) => {
                let worktree = state.database.get_worktree(worktree_id)?;
                if worktree.project_id != project_id {
                    return Err(ApiError::BadRequest(
                        "worktree must belong to the project".to_string(),
                    ));
                }
                if matches!(
                    worktree.status,
                    WorktreeStatus::Provisioning
                        | WorktreeStatus::Removing
                        | WorktreeStatus::Removed
                        | WorktreeStatus::RetainedWithError
                ) {
                    return Err(ApiError::BadRequest(
                        "worktree is not available for a run".to_string(),
                    ));
                }
                Some(worktree.path)
            }
            None => request.worktree_path,
        },
    )?;
    Ok((StatusCode::CREATED, Json(json!({ "run": run }))))
}
