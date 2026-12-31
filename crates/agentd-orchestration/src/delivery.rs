use crate::mentions::BotMention;
use agentd_domain::{BotId, BotRun, MessageId, ProjectId, RunStatus, TaskId};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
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
    let mut seen = HashSet::new();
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
        let derived_request =
            derive_dispatch_request_id(request_id, message_id, mention.bot_id, ordinal);
        let policy = policies.get(ordinal).copied().unwrap_or_default();
        let task_id = task_targets.get(ordinal).copied().flatten();
        // Repeated mentions of the same Bot/task/policy are displayable but
        // must not produce a second dispatchable decision.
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
        let key = input.key();
        if !seen.insert(key) {
            continue;
        }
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

fn derive_dispatch_request_id(
    request_id: Uuid,
    message_id: MessageId,
    bot_id: BotId,
    ordinal: usize,
) -> Uuid {
    // FNV-1a is specified over bytes here so the identity is stable across
    // Rust versions and platforms. The field order is part of this contract.
    let mut bytes = Vec::with_capacity(16 * 3 + 8);
    bytes.extend_from_slice(request_id.as_bytes());
    bytes.extend_from_slice(message_id.as_bytes());
    bytes.extend_from_slice(bot_id.as_bytes());
    bytes.extend_from_slice(&(ordinal as u64).to_le_bytes());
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
