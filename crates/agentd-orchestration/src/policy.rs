use agentd_domain::{DeliveryStatus, TaskStatus};
use serde::{Deserialize, Serialize};

/// The policy used when deciding whether a proposed delivery may be approved.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MergePolicy {
    /// A human with the delivery approval scope must approve the delivery.
    #[default]
    Manual,
    /// Approval can happen after the required tests have passed.
    AutoAfterTests,
    /// Approval can happen after review has been approved.
    AutoAfterReview,
    /// The coordinator must explicitly recommend approval.
    CoordinatorDecides,
}

/// The role of the actor attempting to approve a delivery.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MergeActorRole {
    Worker,
    Coordinator,
    AuthorizedUser,
}

/// All inputs used by [`evaluate_merge_policy`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MergeEvaluationInput {
    pub project_policy: MergePolicy,
    pub task_policy_override: Option<MergePolicy>,
    pub task_status: TaskStatus,
    pub delivery_status: DeliveryStatus,
    pub tests_passed: bool,
    pub review_approved: bool,
    pub coordinator_recommends_approval: bool,
    pub actor_role: MergeActorRole,
    pub actor_scopes: Vec<String>,
}

/// The result of evaluating a delivery approval request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MergeDecision {
    Approve,
    WaitForManualApproval,
    WaitForTests,
    WaitForReview,
    WaitForCoordinator,
    Deny { reason: String },
}

/// Resolve a task policy override against a project's default policy.
pub fn effective_merge_policy(
    project_policy: MergePolicy,
    task_override: Option<MergePolicy>,
) -> MergePolicy {
    task_override.unwrap_or(project_policy)
}

/// Evaluate whether a proposed delivery is ready to be approved.
///
/// The state and role checks are deliberately performed before policy-specific
/// checks. This keeps an invalid state or a worker approval attempt from being
/// interpreted as a temporary wait condition.
pub fn evaluate_merge_policy(input: &MergeEvaluationInput) -> MergeDecision {
    if !matches!(
        input.task_status,
        TaskStatus::Review | TaskStatus::Completed
    ) {
        return MergeDecision::Deny {
            reason: "task must be in review or completed state".to_string(),
        };
    }
    if input.delivery_status != DeliveryStatus::Proposed {
        return MergeDecision::Deny {
            reason: "delivery must be proposed".to_string(),
        };
    }
    if input.actor_role == MergeActorRole::Worker {
        return MergeDecision::Deny {
            reason: "workers cannot approve deliveries".to_string(),
        };
    }

    let policy = effective_merge_policy(input.project_policy, input.task_policy_override);
    match policy {
        MergePolicy::Manual => {
            if input.actor_role == MergeActorRole::AuthorizedUser
                && has_approval_scope(&input.actor_scopes)
            {
                MergeDecision::Approve
            } else {
                MergeDecision::WaitForManualApproval
            }
        }
        MergePolicy::AutoAfterTests => {
            if !input.tests_passed {
                MergeDecision::WaitForTests
            } else if can_approve(input) {
                MergeDecision::Approve
            } else {
                MergeDecision::WaitForManualApproval
            }
        }
        MergePolicy::AutoAfterReview => {
            if !input.review_approved {
                MergeDecision::WaitForReview
            } else if can_approve(input) {
                MergeDecision::Approve
            } else {
                MergeDecision::WaitForManualApproval
            }
        }
        MergePolicy::CoordinatorDecides => {
            if !input.coordinator_recommends_approval {
                MergeDecision::WaitForCoordinator
            } else if can_approve(input) {
                MergeDecision::Approve
            } else {
                MergeDecision::WaitForManualApproval
            }
        }
    }
}

fn can_approve(input: &MergeEvaluationInput) -> bool {
    matches!(
        input.actor_role,
        MergeActorRole::Coordinator | MergeActorRole::AuthorizedUser
    ) && has_approval_scope(&input.actor_scopes)
}

fn has_approval_scope(scopes: &[String]) -> bool {
    scopes
        .iter()
        .any(|scope| matches!(scope.as_str(), "task:write" | "delivery:approve"))
}
