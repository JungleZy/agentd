use crate::mentions::BotMention;
use agentd_domain::{BotId, BotRun, MessageId, ProjectId, RunStatus, TaskId};
use agentd_storage::{Database, MessageDelivery, StorageError};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Mutex, OnceLock};
use uuid::Uuid;

/// How a resolved mention may wake a Bot.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum WakePolicy {
    /// Record the delivery, but never wake or create work for it.
    Never,
    /// Dispatch an existing Task only when the target has no active Run.
    #[default]
    WhenIdle,
    /// Create a Task when the delivery has no Task target, then let the normal
    /// scheduler dispatch it.
    CreateTask,
}

/// Descriptive aliases retained for callers that name the policy after the
/// message delivery rather than the wake operation.
pub type MentionWakePolicy = WakePolicy;
pub type MentionDeliveryPolicy = WakePolicy;
pub type DeliveryPolicy = WakePolicy;
pub type DeliveryWakePolicy = WakePolicy;
pub type DispatchWakePolicy = WakePolicy;

/// A mention target supplied to the pure delivery planner. Unknown mentions
/// are retained explicitly so callers can explain why no dispatch occurred.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum MessageMentionTarget {
    Resolved(BotMention),
    Unknown { syntax: String, ordinal: usize },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlannedDelivery {
    pub ordinal: usize,
    pub target: MessageMentionTarget,
    pub input: Option<DispatchInput>,
    pub decision: Option<DispatchDecision>,
}

/// The complete input to [`apply_dispatch_plan`].  The mention list and the
/// parallel arrays are caller-owned values.  They are evaluated in memory and
/// only the resulting IDs and the request identity are sent to persistence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchPlanRequest {
    pub project_id: ProjectId,
    pub message_id: MessageId,
    pub request_id: Uuid,
    pub mentions: Vec<MessageMentionTarget>,
    pub task_targets: Vec<Option<TaskId>>,
    pub policies: Vec<WakePolicy>,
    pub contexts: Vec<DispatchContext>,
}

impl DispatchPlanRequest {
    pub fn new(
        project_id: ProjectId,
        message_id: MessageId,
        request_id: Uuid,
        mentions: Vec<MessageMentionTarget>,
        task_targets: Vec<Option<TaskId>>,
        policies: Vec<WakePolicy>,
        contexts: Vec<DispatchContext>,
    ) -> Self {
        Self {
            project_id,
            message_id,
            request_id,
            mentions,
            task_targets,
            policies,
            contexts,
        }
    }
}

/// A storage adapter for the delivery-planner application boundary.
///
/// Implementations must make the create-or-reuse operation idempotent for the
/// `(project_id, message_id, bot_id, task_id)` target as well as for
/// `request_id`.  The orchestration layer never starts a process or selects a
/// provider through this trait.
pub trait DispatchPlanPersistence {
    type Error;

    fn create_or_reuse_dispatch_delivery(
        &self,
        project_id: ProjectId,
        message_id: MessageId,
        bot_id: BotId,
        task_id: Option<TaskId>,
        request_id: Uuid,
    ) -> Result<PersistedDispatchDelivery, Self::Error>;
}

/// Alias for callers that describe this boundary as delivery persistence.
pub use DispatchPlanPersistence as DeliveryPersistence;

/// The safe identity returned after a delivery intent has been persisted.
/// This value intentionally contains no message text, prompt, path,
/// credential, provider, or operating-system detail.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersistedDispatchDelivery {
    pub delivery_id: Uuid,
    pub request_id: Uuid,
    pub reused: bool,
}

/// Stable machine-readable outcomes for one per-target dispatch receipt.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DispatchReceiptCode {
    Accepted,
    UnknownMention,
    DuplicateTarget,
    PolicyNever,
    ActiveRun,
    DependenciesBlocked,
    PermissionDenied,
    MissingTask,
    TaskCreationDenied,
}

impl DispatchReceiptCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::UnknownMention => "unknown_mention",
            Self::DuplicateTarget => "duplicate_target",
            Self::PolicyNever => "policy_never",
            Self::ActiveRun => "active_run",
            Self::DependenciesBlocked => "dependencies_blocked",
            Self::PermissionDenied => "permission_denied",
            Self::MissingTask => "missing_task",
            Self::TaskCreationDenied => "task_creation_denied",
        }
    }
}

impl fmt::Display for DispatchReceiptCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A bounded, redacted receipt for one mention target.  A receipt acknowledges
/// only that a delivery intent was persisted or reused.  It never claims that
/// a Task, Run, process, or provider operation has started.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DispatchTargetReceipt {
    pub ordinal: usize,
    pub project_id: ProjectId,
    pub message_id: MessageId,
    pub bot_id: Option<BotId>,
    pub task_id: Option<TaskId>,
    pub delivery_id: Option<Uuid>,
    pub request_id: Option<Uuid>,
    pub action: DispatchAction,
    pub code: DispatchReceiptCode,
    pub persisted: bool,
    pub reused: bool,
}

/// Compatibility aliases for the public application vocabulary.
pub type DispatchPlanApplicationRequest = DispatchPlanRequest;
pub type DispatchPlanReceipt = DispatchTargetReceipt;
pub type DeliveryReceipt = DispatchTargetReceipt;

impl DispatchTargetReceipt {
    pub fn code_str(&self) -> &'static str {
        self.code.as_str()
    }
}

/// Errors at the persistence boundary.  The display text is deliberately
/// generic so an underlying storage diagnostic cannot leak into a protocol
/// receipt or task message.
pub enum DispatchPlanApplyError<E> {
    Persistence(E),
}

impl<E> fmt::Debug for DispatchPlanApplyError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Persistence(_) => formatter
                .debug_struct("DispatchPlanApplyError")
                .field("kind", &"persistence")
                .finish(),
        }
    }
}

impl<E> fmt::Display for DispatchPlanApplyError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Persistence(_) => formatter.write_str("delivery persistence failed"),
        }
    }
}

impl<E> std::error::Error for DispatchPlanApplyError<E> {}

/// Compatibility alias for callers that use the longer operation name.
pub type DispatchPlanApplicationError<E> = DispatchPlanApplyError<E>;

/// Plan all deliveries for one message. This function only constructs values
/// and evaluates decisions. It never creates tasks, starts processes, or reads
/// storage. Missing parallel arrays use their documented defaults.
pub fn plan_message_deliveries(
    project_id: ProjectId,
    message_id: MessageId,
    request_id: Uuid,
    mentions: &[MessageMentionTarget],
    task_targets: &[Option<TaskId>],
    policies: &[WakePolicy],
    contexts: &[DispatchContext],
) -> Vec<PlannedDelivery> {
    let mut planned = Vec::with_capacity(mentions.len());
    let mut target_seen = HashSet::new();
    for (ordinal, target) in mentions.iter().cloned().enumerate() {
        let MessageMentionTarget::Resolved(mention) = target.clone() else {
            planned.push(PlannedDelivery {
                ordinal,
                target,
                input: None,
                decision: None,
            });
            continue;
        };
        let derived_request = derive_dispatch_request_id(
            request_id,
            message_id,
            mention.bot_id,
            task_targets.get(ordinal).copied().flatten(),
        );
        let policy = policies.get(ordinal).copied().unwrap_or_default();
        let task_id = task_targets.get(ordinal).copied().flatten();
        // Repeated mentions of the same Bot/task/policy are displayable but
        // must not produce a second dispatchable decision.  Persistence also
        // deduplicates a target when callers supply different policy values.
        if !target_seen.insert((mention.bot_id, task_id, policy)) {
            planned.push(PlannedDelivery {
                ordinal,
                target,
                input: None,
                decision: None,
            });
            continue;
        }
        let context = contexts.get(ordinal).copied().unwrap_or_default();
        let input = DispatchInput::new(
            project_id,
            message_id,
            mention.bot_id,
            task_id,
            derived_request,
            policy,
        )
        .with_context(context);
        let decision = decide_dispatch(&input);
        planned.push(PlannedDelivery {
            ordinal,
            target,
            input: Some(input),
            decision: Some(decision),
        });
    }
    planned
}

/// The durable intent returned by a dispatch executor. It contains only opaque
/// identifiers and can therefore be safely used as an operation receipt.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct DispatchExecutionReceipt {
    pub operation_id: Uuid,
    pub run_id: Option<Uuid>,
    pub task_id: Option<TaskId>,
    pub reused: bool,
}

/// Boundary for applying an accepted delivery decision. Implementations must
/// persist an operation before creating a task or run, enforce ownership,
/// dependencies, permissions, and active-run uniqueness atomically, and treat
/// retries with the same request identity as the same receipt.
pub trait DispatchExecutor {
    type Error;

    fn execute_dispatch(
        &self,
        input: &DispatchInput,
        decision: &DispatchDecision,
        delivery: &PersistedDispatchDelivery,
    ) -> Result<DispatchExecutionReceipt, Self::Error>;
}

/// A receipt that includes the operation/run intent when execution was needed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DispatchExecutionTargetReceipt {
    pub delivery: DispatchTargetReceipt,
    pub execution: Option<DispatchExecutionReceipt>,
}

#[derive(Debug)]
pub enum DispatchPlanExecutionError<P, X> {
    Persistence(P),
    Executor(X),
}

/// Apply and execute a plan through explicit persistence and executor
/// boundaries. No process/provider call is made by this function. Pending and
/// denied decisions remain pending receipts until an explicit retry invokes it.
pub fn apply_dispatch_plan_with_executor<P, E>(
    persistence: &P,
    executor: &E,
    request: &DispatchPlanRequest,
) -> Result<Vec<DispatchExecutionTargetReceipt>, DispatchPlanExecutionError<P::Error, E::Error>>
where
    P: DispatchPlanPersistence,
    E: DispatchExecutor,
{
    apply_dispatch_plan_with_executor_mode(persistence, executor, request, false)
}

/// Explicitly retry a persisted delivery. This is the only API that may
/// execute a reused receipt.
pub fn retry_dispatch_plan_with_executor<P, E>(
    persistence: &P,
    executor: &E,
    request: &DispatchPlanRequest,
) -> Result<Vec<DispatchExecutionTargetReceipt>, DispatchPlanExecutionError<P::Error, E::Error>>
where
    P: DispatchPlanPersistence,
    E: DispatchExecutor,
{
    apply_dispatch_plan_with_executor_mode(persistence, executor, request, true)
}

fn apply_dispatch_plan_with_executor_mode<P, E>(
    persistence: &P,
    executor: &E,
    request: &DispatchPlanRequest,
    explicit_retry: bool,
) -> Result<Vec<DispatchExecutionTargetReceipt>, DispatchPlanExecutionError<P::Error, E::Error>>
where
    P: DispatchPlanPersistence,
    E: DispatchExecutor,
{
    let receipts = apply_dispatch_plan(persistence, request).map_err(|error| match error {
        DispatchPlanApplyError::Persistence(error) => {
            DispatchPlanExecutionError::Persistence(error)
        }
    })?;
    let planned = plan_message_deliveries(
        request.project_id,
        request.message_id,
        request.request_id,
        &request.mentions,
        &request.task_targets,
        &request.policies,
        &request.contexts,
    );
    let mut out = Vec::with_capacity(receipts.len());
    for receipt in receipts {
        let execution = if receipt.code == DispatchReceiptCode::Accepted
            && (!receipt.reused || explicit_retry)
        {
            let item = planned.iter().find(|item| item.ordinal == receipt.ordinal);
            if let Some(PlannedDelivery {
                input: Some(input),
                decision: Some(decision),
                ..
            }) = item
            {
                Some(
                    executor
                        .execute_dispatch(
                            input,
                            decision,
                            &PersistedDispatchDelivery {
                                delivery_id: receipt
                                    .delivery_id
                                    .expect("accepted delivery is persisted"),
                                request_id: receipt
                                    .request_id
                                    .expect("accepted request is persisted"),
                                reused: receipt.reused,
                            },
                        )
                        .map_err(DispatchPlanExecutionError::Executor)?,
                )
            } else {
                None
            }
        } else {
            None
        };
        out.push(DispatchExecutionTargetReceipt {
            delivery: receipt,
            execution,
        });
    }
    Ok(out)
}

/// Apply a pure mention plan to a delivery persistence boundary.
///
/// Every resolved target is passed through `create_or_reuse_dispatch_delivery`
/// after its pure decision is evaluated.  Unknown mentions never reach the
/// boundary.  Duplicate targets receive a second safe receipt that points to
/// the first target's delivery identity.  This helper records intent only. It
/// does not create a Task, start a Run, invoke an adapter, or launch a process.
pub fn apply_dispatch_plan<P>(
    persistence: &P,
    request: &DispatchPlanRequest,
) -> Result<Vec<DispatchTargetReceipt>, DispatchPlanApplyError<P::Error>>
where
    P: DispatchPlanPersistence,
{
    let planned = plan_message_deliveries(
        request.project_id,
        request.message_id,
        request.request_id,
        &request.mentions,
        &request.task_targets,
        &request.policies,
        &request.contexts,
    );
    let mut receipts: Vec<DispatchTargetReceipt> = Vec::with_capacity(planned.len());
    let mut first_by_target: HashMap<(BotId, Option<TaskId>), usize> = HashMap::new();

    for item in planned {
        let MessageMentionTarget::Resolved(mention) = &item.target else {
            receipts.push(DispatchTargetReceipt {
                ordinal: item.ordinal,
                project_id: request.project_id,
                message_id: request.message_id,
                bot_id: None,
                task_id: None,
                delivery_id: None,
                request_id: None,
                action: DispatchAction::Ignored,
                code: DispatchReceiptCode::UnknownMention,
                persisted: false,
                reused: false,
            });
            continue;
        };

        let task_id = request.task_targets.get(item.ordinal).copied().flatten();
        let target_key = (mention.bot_id, task_id);
        if let Some(first_index) = first_by_target.get(&target_key).copied() {
            let mut duplicate = receipts[first_index].clone();
            duplicate.ordinal = item.ordinal;
            duplicate.code = DispatchReceiptCode::DuplicateTarget;
            duplicate.reused = true;
            receipts.push(duplicate);
            continue;
        }

        let input = item.input.unwrap_or_else(|| {
            let policy = request
                .policies
                .get(item.ordinal)
                .copied()
                .unwrap_or_default();
            let derived_request = derive_dispatch_request_id(
                request.request_id,
                request.message_id,
                mention.bot_id,
                task_id,
            );
            DispatchInput::new(
                request.project_id,
                request.message_id,
                mention.bot_id,
                task_id,
                derived_request,
                policy,
            )
            .with_context(
                request
                    .contexts
                    .get(item.ordinal)
                    .copied()
                    .unwrap_or_default(),
            )
        });
        let decision = item
            .decision
            .expect("first resolved mention plans always contain a decision");
        let persisted = persistence
            .create_or_reuse_dispatch_delivery(
                input.project_id,
                input.message_id,
                input.bot_id,
                input.task_id,
                input.request_id,
            )
            .map_err(DispatchPlanApplyError::Persistence)?;
        let receipt = DispatchTargetReceipt {
            ordinal: item.ordinal,
            project_id: input.project_id,
            message_id: input.message_id,
            bot_id: Some(input.bot_id),
            task_id: input.task_id,
            delivery_id: Some(persisted.delivery_id),
            request_id: Some(persisted.request_id),
            action: decision.action(),
            code: dispatch_receipt_code(&decision),
            persisted: true,
            reused: persisted.reused,
        };
        first_by_target.insert(target_key, receipts.len());
        receipts.push(receipt);
    }

    Ok(receipts)
}

/// Apply a dispatch plan against the built-in SQLite delivery API.
pub fn apply_dispatch_plan_to_storage(
    database: &Database,
    request: &DispatchPlanRequest,
) -> Result<Vec<DispatchTargetReceipt>, DispatchPlanApplyError<StorageError>> {
    apply_dispatch_plan(database, request)
}

fn dispatch_receipt_code(decision: &DispatchDecision) -> DispatchReceiptCode {
    let reason = match decision {
        DispatchDecision::Ignored { reason, .. }
        | DispatchDecision::Pending { reason, .. }
        | DispatchDecision::Denied { reason, .. } => Some(*reason),
        DispatchDecision::StartRun { .. } | DispatchDecision::CreateTask { .. } => None,
    };
    match reason {
        Some(DispatchReason::PolicyNever) => DispatchReceiptCode::PolicyNever,
        Some(DispatchReason::PermissionDenied) => DispatchReceiptCode::PermissionDenied,
        Some(DispatchReason::ActiveRun) => DispatchReceiptCode::ActiveRun,
        Some(DispatchReason::DependenciesBlocked) => DispatchReceiptCode::DependenciesBlocked,
        Some(DispatchReason::MissingTask) => DispatchReceiptCode::MissingTask,
        Some(DispatchReason::TaskCreationDenied) => DispatchReceiptCode::TaskCreationDenied,
        None => DispatchReceiptCode::Accepted,
    }
}

impl DispatchPlanPersistence for Database {
    type Error = StorageError;

    fn create_or_reuse_dispatch_delivery(
        &self,
        project_id: ProjectId,
        message_id: MessageId,
        bot_id: BotId,
        task_id: Option<TaskId>,
        request_id: Uuid,
    ) -> Result<PersistedDispatchDelivery, Self::Error> {
        // The storage API is idempotent by request ID.  Serializing the small
        // lookup/create window also prevents two in-process retries with
        // different request IDs from creating duplicate target rows.
        static DELIVERY_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        let lock = DELIVERY_LOCK.get_or_init(|| Mutex::new(()));
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        if let Some(existing) =
            find_existing_dispatch_delivery(self, project_id, message_id, bot_id, task_id)?
        {
            return Ok(PersistedDispatchDelivery {
                delivery_id: existing.id,
                request_id: existing.request_id,
                reused: true,
            });
        }

        let delivery = self.create_message_delivery(
            project_id,
            message_id,
            Some(bot_id),
            task_id,
            request_id,
        )?;
        if delivery.project_id != project_id
            || delivery.message_id != message_id
            || delivery.bot_id != Some(bot_id)
            || delivery.task_id != task_id
        {
            return Err(StorageError::OperationRequestConflict { request_id });
        }
        Ok(PersistedDispatchDelivery {
            delivery_id: delivery.id,
            request_id: delivery.request_id,
            reused: false,
        })
    }
}

/// Use the redacted event index to discover an existing identity without
/// nesting a second storage read inside the connection guard.  The storage
/// request-ID uniqueness check remains the durable fallback for retried calls.
fn find_existing_dispatch_delivery(
    database: &Database,
    project_id: ProjectId,
    message_id: MessageId,
    bot_id: BotId,
    task_id: Option<TaskId>,
) -> Result<Option<MessageDelivery>, StorageError> {
    let mut cursor = 0_i64;
    loop {
        let page = database.event_page(cursor)?;
        if page.snapshot_required {
            let floor = page.event_floor();
            if floor <= cursor {
                break;
            }
            cursor = floor;
            continue;
        }
        for event in &page.events {
            cursor = event.sequence;
            if event.name != "message_delivery.created" || event.entity_kind != "message_delivery" {
                continue;
            }
            let Ok(delivery_id) = Uuid::parse_str(&event.entity_id) else {
                continue;
            };
            let delivery = database.get_message_delivery(delivery_id)?;
            if delivery.project_id == project_id
                && delivery.message_id == message_id
                && delivery.bot_id == Some(bot_id)
                && delivery.task_id == task_id
            {
                return Ok(Some(delivery));
            }
        }
        if page.events.is_empty() || cursor >= page.last_event_seq {
            break;
        }
    }
    Ok(None)
}

fn derive_dispatch_request_id(
    request_id: Uuid,
    message_id: MessageId,
    bot_id: BotId,
    task_id: Option<TaskId>,
) -> Uuid {
    // FNV-1a is specified over bytes here so the identity is stable across
    // Rust versions and platforms. The field order is part of this contract.
    // Ordinal is intentionally excluded so a retried message or a duplicate
    // mention resolves to the same delivery identity.
    let mut bytes = Vec::with_capacity(16 * 4 + 1);
    bytes.extend_from_slice(request_id.as_bytes());
    bytes.extend_from_slice(message_id.as_bytes());
    bytes.extend_from_slice(bot_id.as_bytes());
    match task_id {
        Some(task_id) => {
            bytes.push(1);
            bytes.extend_from_slice(task_id.as_bytes());
        }
        None => bytes.push(0),
    }
    let mut a = 0xcbf29ce484222325u64;
    let mut b = 0x84222325cbf29ce4u64;
    for byte in bytes {
        a = (a ^ u64::from(byte)).wrapping_mul(0x100000001b3);
        b = (b ^ u64::from(byte)).wrapping_mul(0x100000001b3);
        b = b.rotate_left(7);
    }
    Uuid::from_u128(((a as u128) << 64) | b as u128)
}

/// Permission supplied by the transport or coordinator before dispatch.
///
/// Permission is explicit in the pure input.  A missing value during serde
/// deserialization fails closed through the `Default` implementation.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DispatchPermission {
    Allowed,
    #[default]
    Denied,
}

/// Stable idempotency key for one message/Bot/Task/request combination.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct DispatchKey {
    pub project_id: ProjectId,
    pub message_id: MessageId,
    pub bot_id: BotId,
    pub task_id: Option<TaskId>,
    pub request_id: Uuid,
}

/// Pure inputs to [`decide_dispatch`].  It intentionally contains only IDs,
/// policy, permission, and small state flags.  Prompts, paths, credentials,
/// and message bodies never enter a dispatch decision.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DispatchInput {
    pub project_id: ProjectId,
    pub message_id: MessageId,
    pub bot_id: BotId,
    pub task_id: Option<TaskId>,
    pub request_id: Uuid,
    #[serde(default)]
    pub policy: WakePolicy,
    #[serde(default)]
    pub permission: DispatchPermission,
    #[serde(default)]
    pub has_active_run: bool,
    #[serde(default = "default_true")]
    pub dependencies_satisfied: bool,
    #[serde(default = "default_true")]
    pub can_create_task: bool,
}

/// A request is the same serializable shape as a dispatch input.  The alias
/// keeps the API convenient for transports that call this a request.
pub type DispatchRequest = DispatchInput;

/// State that can be supplied separately from the stable request identity.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct DispatchContext {
    #[serde(default)]
    pub permission: DispatchPermission,
    #[serde(default)]
    pub has_active_run: bool,
    #[serde(default = "default_true")]
    pub dependencies_satisfied: bool,
    #[serde(default = "default_true")]
    pub can_create_task: bool,
}

impl Default for DispatchContext {
    fn default() -> Self {
        Self {
            permission: DispatchPermission::Allowed,
            has_active_run: false,
            dependencies_satisfied: true,
            can_create_task: true,
        }
    }
}

impl DispatchInput {
    pub fn new(
        project_id: ProjectId,
        message_id: MessageId,
        bot_id: BotId,
        task_id: Option<TaskId>,
        request_id: Uuid,
        policy: WakePolicy,
    ) -> Self {
        Self {
            project_id,
            message_id,
            bot_id,
            task_id,
            request_id,
            policy,
            permission: DispatchPermission::Allowed,
            has_active_run: false,
            dependencies_satisfied: true,
            can_create_task: true,
        }
    }

    pub fn key(&self) -> DispatchKey {
        DispatchKey {
            project_id: self.project_id,
            message_id: self.message_id,
            bot_id: self.bot_id,
            task_id: self.task_id,
            request_id: self.request_id,
        }
    }

    pub fn with_context(mut self, context: DispatchContext) -> Self {
        self.permission = context.permission;
        self.has_active_run = context.has_active_run;
        self.dependencies_satisfied = context.dependencies_satisfied;
        self.can_create_task = context.can_create_task;
        self
    }

    pub fn with_permission(mut self, permission: DispatchPermission) -> Self {
        self.permission = permission;
        self
    }

    pub fn with_active_run(mut self, has_active_run: bool) -> Self {
        self.has_active_run = has_active_run;
        self
    }

    pub fn with_dependencies_satisfied(mut self, dependencies_satisfied: bool) -> Self {
        self.dependencies_satisfied = dependencies_satisfied;
        self
    }

    pub fn with_can_create_task(mut self, can_create_task: bool) -> Self {
        self.can_create_task = can_create_task;
        self
    }
}

/// A stable reason for a decision that does not disclose provider or host
/// details.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DispatchReason {
    PolicyNever,
    PermissionDenied,
    ActiveRun,
    DependenciesBlocked,
    MissingTask,
    TaskCreationDenied,
}

/// The pure result of applying one wake policy to one delivery.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum DispatchDecision {
    Ignored {
        key: DispatchKey,
        policy: WakePolicy,
        reason: DispatchReason,
    },
    Pending {
        key: DispatchKey,
        policy: WakePolicy,
        reason: DispatchReason,
    },
    StartRun {
        key: DispatchKey,
        policy: WakePolicy,
    },
    CreateTask {
        key: DispatchKey,
        policy: WakePolicy,
    },
    Denied {
        key: DispatchKey,
        policy: WakePolicy,
        reason: DispatchReason,
    },
}

/// The coarse action represented by a [`DispatchDecision`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DispatchAction {
    Ignored,
    Pending,
    StartRun,
    CreateTask,
    Denied,
}

impl DispatchDecision {
    pub fn action(&self) -> DispatchAction {
        match self {
            Self::Ignored { .. } => DispatchAction::Ignored,
            Self::Pending { .. } => DispatchAction::Pending,
            Self::StartRun { .. } => DispatchAction::StartRun,
            Self::CreateTask { .. } => DispatchAction::CreateTask,
            Self::Denied { .. } => DispatchAction::Denied,
        }
    }

    pub fn key(&self) -> &DispatchKey {
        match self {
            Self::Ignored { key, .. }
            | Self::Pending { key, .. }
            | Self::StartRun { key, .. }
            | Self::CreateTask { key, .. }
            | Self::Denied { key, .. } => key,
        }
    }

    pub fn is_dispatchable(&self) -> bool {
        matches!(self, Self::StartRun { .. } | Self::CreateTask { .. })
    }

    pub fn is_pending(&self) -> bool {
        matches!(self, Self::Pending { .. })
    }
}

/// Evaluate one mention delivery without touching storage or starting a Run.
pub fn decide_dispatch(input: &DispatchInput) -> DispatchDecision {
    let key = input.key();
    let policy = input.policy;

    if policy == WakePolicy::Never {
        return DispatchDecision::Ignored {
            key,
            policy,
            reason: DispatchReason::PolicyNever,
        };
    }
    if input.permission != DispatchPermission::Allowed {
        return DispatchDecision::Denied {
            key,
            policy,
            reason: DispatchReason::PermissionDenied,
        };
    }
    if input.has_active_run {
        // A delivery is retained for a later retry.  In particular, this
        // branch never returns StartRun and therefore cannot create a second
        // ordinary Run for the same target while one is active.
        return DispatchDecision::Pending {
            key,
            policy,
            reason: DispatchReason::ActiveRun,
        };
    }
    if !input.dependencies_satisfied {
        return DispatchDecision::Pending {
            key,
            policy,
            reason: DispatchReason::DependenciesBlocked,
        };
    }

    match (policy, input.task_id, input.can_create_task) {
        (WakePolicy::Never, _, _) => unreachable!("never policy was handled above"),
        (WakePolicy::WhenIdle, None, _) => DispatchDecision::Pending {
            key,
            policy,
            reason: DispatchReason::MissingTask,
        },
        (WakePolicy::CreateTask, None, true) => DispatchDecision::CreateTask { key, policy },
        (WakePolicy::CreateTask, None, false) => DispatchDecision::Denied {
            key,
            policy,
            reason: DispatchReason::TaskCreationDenied,
        },
        (_, Some(_), _) => DispatchDecision::StartRun { key, policy },
    }
}

/// Evaluate a request with separate state, keeping the request's identity and
/// policy unchanged.
pub fn decide_dispatch_with_context(
    request: &DispatchRequest,
    context: DispatchContext,
) -> DispatchDecision {
    decide_dispatch(&request.clone().with_context(context))
}

/// Evaluate a batch while retaining only the first decision for each stable
/// idempotency key.  The order of the first occurrence is preserved.
pub fn decide_dispatches(inputs: &[DispatchInput]) -> Vec<DispatchDecision> {
    let mut seen = HashSet::new();
    inputs
        .iter()
        .filter(|input| seen.insert(input.key()))
        .map(decide_dispatch)
        .collect()
}

/// Alias for callers that refer to this operation as delivery evaluation.
pub fn evaluate_dispatch(input: &DispatchInput) -> DispatchDecision {
    decide_dispatch(input)
}

/// Return whether a Run status still occupies an active worker slot.
pub fn is_active_run_status(status: RunStatus) -> bool {
    matches!(
        status,
        RunStatus::Queued
            | RunStatus::Starting
            | RunStatus::Running
            | RunStatus::WaitingUser
            | RunStatus::CancelRequested
    )
}

/// Check active Runs for a target Bot without exposing any Run process details.
pub fn bot_has_active_run(runs: &[BotRun], bot_id: BotId) -> bool {
    runs.iter()
        .any(|run| run.bot_id == bot_id && is_active_run_status(run.status))
}

/// Check active Runs for a target Task without exposing any Run process details.
pub fn task_has_active_run(runs: &[BotRun], task_id: TaskId) -> bool {
    runs.iter()
        .any(|run| run.task_id == task_id && is_active_run_status(run.status))
}

fn default_true() -> bool {
    true
}
