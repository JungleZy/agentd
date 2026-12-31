use super::*;

use agentd_domain::{AgentKind, BotId, DeliveryStatus, MessageId, ProjectId, TaskId, TaskStatus};
use agentd_storage::{Database, OperationStatus, StorageError};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Barrier;
use std::sync::Mutex;
use std::thread;
use uuid::Uuid;

type DeliveryTargetKey = (ProjectId, MessageId, BotId, Option<TaskId>);

#[derive(Default)]
struct RecordingDispatchPersistence {
    deliveries: Mutex<HashMap<DeliveryTargetKey, PersistedDispatchDelivery>>,
}

impl DispatchPlanPersistence for RecordingDispatchPersistence {
    type Error = std::convert::Infallible;

    fn create_or_reuse_dispatch_delivery(
        &self,
        project_id: ProjectId,
        message_id: MessageId,
        bot_id: BotId,
        task_id: Option<TaskId>,
        request_id: Uuid,
    ) -> Result<PersistedDispatchDelivery, Self::Error> {
        let mut deliveries = self.deliveries.lock().expect("recording lock");
        let key = (project_id, message_id, bot_id, task_id);
        if let Some(delivery) = deliveries.get(&key) {
            return Ok(PersistedDispatchDelivery {
                reused: true,
                ..*delivery
            });
        }
        let delivery = PersistedDispatchDelivery {
            delivery_id: Uuid::from_u128(900 + deliveries.len() as u128),
            request_id,
            reused: false,
        };
        deliveries.insert(key, delivery);
        Ok(delivery)
    }
}

fn policy_input(
    project_policy: MergePolicy,
    task_policy_override: Option<MergePolicy>,
) -> MergeEvaluationInput {
    MergeEvaluationInput {
        project_policy,
        task_policy_override,
        task_status: TaskStatus::Review,
        delivery_status: DeliveryStatus::Proposed,
        tests_passed: true,
        review_approved: true,
        coordinator_recommends_approval: true,
        actor_role: MergeActorRole::AuthorizedUser,
        actor_scopes: vec!["task:write".to_string()],
    }
}

#[test]
fn merge_policy_manual_requires_authorized_user_scope() {
    let mut input = policy_input(MergePolicy::Manual, None);
    assert_eq!(evaluate_merge_policy(&input), MergeDecision::Approve);

    input.actor_role = MergeActorRole::Coordinator;
    assert_eq!(
        evaluate_merge_policy(&input),
        MergeDecision::WaitForManualApproval
    );
    input.actor_role = MergeActorRole::AuthorizedUser;
    input.actor_scopes.clear();
    assert_eq!(
        evaluate_merge_policy(&input),
        MergeDecision::WaitForManualApproval
    );
}

#[test]
fn merge_policy_auto_after_tests_and_override() {
    let mut input = policy_input(MergePolicy::Manual, Some(MergePolicy::AutoAfterTests));
    input.tests_passed = false;
    assert_eq!(evaluate_merge_policy(&input), MergeDecision::WaitForTests);
    input.tests_passed = true;
    assert_eq!(evaluate_merge_policy(&input), MergeDecision::Approve);
}

#[test]
fn merge_policy_auto_after_review_and_coordinator_decides() {
    let mut input = policy_input(MergePolicy::AutoAfterReview, None);
    input.review_approved = false;
    assert_eq!(evaluate_merge_policy(&input), MergeDecision::WaitForReview);
    input.review_approved = true;
    assert_eq!(evaluate_merge_policy(&input), MergeDecision::Approve);

    input.project_policy = MergePolicy::CoordinatorDecides;
    input.coordinator_recommends_approval = false;
    assert_eq!(
        evaluate_merge_policy(&input),
        MergeDecision::WaitForCoordinator
    );
    input.coordinator_recommends_approval = true;
    input.actor_role = MergeActorRole::Coordinator;
    assert_eq!(evaluate_merge_policy(&input), MergeDecision::Approve);
}

#[test]
fn merge_policy_rejects_worker_and_invalid_states() {
    let mut input = policy_input(MergePolicy::Manual, None);
    input.actor_role = MergeActorRole::Worker;
    assert!(matches!(
        evaluate_merge_policy(&input),
        MergeDecision::Deny { .. }
    ));
    input.actor_role = MergeActorRole::AuthorizedUser;
    input.task_status = TaskStatus::Running;
    assert!(matches!(
        evaluate_merge_policy(&input),
        MergeDecision::Deny { .. }
    ));
    input.task_status = TaskStatus::Review;
    input.delivery_status = DeliveryStatus::None;
    assert!(matches!(
        evaluate_merge_policy(&input),
        MergeDecision::Deny { .. }
    ));
}

#[test]
fn mention_parser_resolves_known_unicode_names_and_ids_only() {
    let builder_id = Uuid::from_u128(1);
    let review_id = Uuid::from_u128(2);
    let bots = vec![
        KnownBot::new(builder_id, "构建者"),
        KnownBot::new(review_id, "Review"),
        KnownBot::new(Uuid::from_u128(3), "Review Bot"),
    ];
    let body = format!(
        "请 @构建者 修复，@Review Bot 看看，@Review，@{}，@未知，foo@Review。",
        builder_id
    );

    let parsed = parse_bot_mentions(&body, &bots);
    assert_eq!(parsed.mentions.len(), 4);
    assert_eq!(parsed.mentions[0].bot_id, builder_id);
    assert_eq!(parsed.mentions[0].syntax, "@构建者");
    assert_eq!(parsed.mentions[1].name, "Review Bot");
    assert_eq!(parsed.mentions[2].name, "Review");
    assert_eq!(parsed.mentions[3].bot_id, builder_id);
    assert!(parsed
        .segments
        .iter()
        .any(|segment| matches!(segment, MentionSegment::Text { text } if text.contains("@未知"))));
    assert!(parsed.segments.iter().any(
        |segment| matches!(segment, MentionSegment::Text { text } if text.contains("foo@Review"))
    ));
}

#[test]
fn mention_parser_enforces_unicode_boundaries_and_keeps_duplicates() {
    let bot_id = Uuid::from_u128(10);
    let bots = vec![KnownBot::new(bot_id, "机器人")];
    let parsed = parse_bot_mentions("@机器人 @机器人！ @机器人2 x@机器人 _@机器人", &bots);
    assert_eq!(parsed.mentions.len(), 2);
    assert_eq!(parsed.mentions[0].ordinal, 0);
    assert_eq!(parsed.mentions[1].ordinal, 1);
    assert_eq!(parsed.mentions[0].syntax, "@机器人");
    assert_eq!(parsed.mentions[1].syntax, "@机器人");
    assert!(parsed.segments.iter().any(
        |segment| matches!(segment, MentionSegment::Text { text } if text.contains("@机器人2"))
    ));
}

fn dispatch_input(policy: WakePolicy, task_id: Option<Uuid>) -> DispatchInput {
    DispatchInput::new(
        Uuid::from_u128(100),
        Uuid::from_u128(101),
        Uuid::from_u128(102),
        task_id,
        Uuid::from_u128(103),
        policy,
    )
}

#[test]
fn dispatch_policy_handles_never_idle_and_create_task() {
    let never = decide_dispatch(&dispatch_input(
        WakePolicy::Never,
        Some(Uuid::from_u128(104)),
    ));
    assert!(matches!(
        never,
        DispatchDecision::Ignored {
            reason: DispatchReason::PolicyNever,
            ..
        }
    ));

    let idle = decide_dispatch(&dispatch_input(
        WakePolicy::WhenIdle,
        Some(Uuid::from_u128(104)),
    ));
    assert!(matches!(idle, DispatchDecision::StartRun { .. }));

    let create = decide_dispatch(&dispatch_input(WakePolicy::CreateTask, None));
    assert!(matches!(create, DispatchDecision::CreateTask { .. }));
}

#[test]
fn dispatch_decision_is_idempotent_and_does_not_start_second_active_run() {
    let input = dispatch_input(WakePolicy::WhenIdle, Some(Uuid::from_u128(104)));
    let duplicate = input.clone();
    assert_eq!(decide_dispatch(&input), decide_dispatch(&duplicate));
    assert_eq!(
        decide_dispatches(&[input.clone(), duplicate]),
        vec![decide_dispatch(&input)]
    );

    let active = input.with_active_run(true);
    assert!(matches!(
        decide_dispatch(&active),
        DispatchDecision::Pending {
            reason: DispatchReason::ActiveRun,
            ..
        }
    ));
}

#[test]
fn dispatch_decision_rejects_missing_permission_and_blocked_dependencies() {
    let denied =
        dispatch_input(WakePolicy::CreateTask, None).with_permission(DispatchPermission::Denied);
    assert!(matches!(
        decide_dispatch(&denied),
        DispatchDecision::Denied {
            reason: DispatchReason::PermissionDenied,
            ..
        }
    ));

    let blocked = dispatch_input(WakePolicy::WhenIdle, Some(Uuid::from_u128(104)))
        .with_dependencies_satisfied(false);
    assert!(matches!(
        decide_dispatch(&blocked),
        DispatchDecision::Pending {
            reason: DispatchReason::DependenciesBlocked,
            ..
        }
    ));
}

#[test]
fn message_delivery_plan_is_deterministic_and_explicit() {
    let project = Uuid::from_u128(200);
    let message = Uuid::from_u128(201);
    let request = Uuid::from_u128(202);
    let bot = Uuid::from_u128(203);
    let mentions = vec![
        MessageMentionTarget::Resolved(BotMention {
            bot_id: bot,
            name: "构建者".into(),
            syntax: "@构建者".into(),
            ordinal: 0,
        }),
        MessageMentionTarget::Unknown {
            syntax: "@未知".into(),
            ordinal: 1,
        },
        MessageMentionTarget::Resolved(BotMention {
            bot_id: bot,
            name: "构建者".into(),
            syntax: "@构建者".into(),
            ordinal: 2,
        }),
    ];
    let policies = vec![
        WakePolicy::WhenIdle,
        WakePolicy::Never,
        WakePolicy::CreateTask,
    ];
    let contexts = vec![
        DispatchContext {
            has_active_run: true,
            ..DispatchContext::default()
        },
        DispatchContext::default(),
        DispatchContext {
            dependencies_satisfied: false,
            ..DispatchContext::default()
        },
    ];
    let a = plan_message_deliveries(
        project,
        message,
        request,
        &mentions,
        &[],
        &policies,
        &contexts,
    );
    let b = plan_message_deliveries(
        project,
        message,
        request,
        &mentions,
        &[],
        &policies,
        &contexts,
    );
    assert_eq!(a, b);
    assert_eq!(a.len(), 3);
    assert!(matches!(a[1].target, MessageMentionTarget::Unknown { .. }));
    assert!(matches!(
        a[0].decision,
        Some(DispatchDecision::Pending {
            reason: DispatchReason::ActiveRun,
            ..
        })
    ));
    assert!(matches!(
        a[2].decision,
        Some(DispatchDecision::Pending {
            reason: DispatchReason::DependenciesBlocked,
            ..
        })
    ));
    let debug = format!("{:?}", a);
    assert!(debug.contains("构建者"));
    assert!(!debug.contains("secret"));
    assert!(!debug.contains("/home/") && !debug.contains("secret"));
}

#[test]
fn duplicate_same_target_has_only_one_dispatch_decision() {
    let bot = Uuid::from_u128(303);
    let mention = |ordinal| {
        MessageMentionTarget::Resolved(BotMention {
            bot_id: bot,
            name: "worker".into(),
            syntax: "@worker".into(),
            ordinal,
        })
    };
    let plan = plan_message_deliveries(
        Uuid::from_u128(300),
        Uuid::from_u128(301),
        Uuid::from_u128(302),
        &[mention(0), mention(1)],
        &[Some(Uuid::from_u128(304)), Some(Uuid::from_u128(304))],
        &[WakePolicy::WhenIdle, WakePolicy::WhenIdle],
        &[],
    );
    assert_eq!(plan.len(), 2);
    assert!(plan[0].decision.as_ref().unwrap().is_dispatchable());
    assert!(plan[1].decision.is_none());
    assert_eq!(plan[1].ordinal, 1);
}

#[test]
fn dispatch_plan_application_uses_trait_boundary_and_retries_safely() {
    let persistence = RecordingDispatchPersistence::default();
    let bot_id = Uuid::from_u128(700);
    let task_id = Uuid::from_u128(701);
    let mention = |ordinal| {
        MessageMentionTarget::Resolved(BotMention {
            bot_id,
            name: "构建者".to_string(),
            syntax: "@构建者".to_string(),
            ordinal,
        })
    };
    let request = DispatchPlanRequest::new(
        Uuid::from_u128(702),
        Uuid::from_u128(703),
        Uuid::from_u128(704),
        vec![
            mention(0),
            mention(1),
            MessageMentionTarget::Unknown {
                syntax: "@未知 secret".to_string(),
                ordinal: 2,
            },
        ],
        vec![Some(task_id), Some(task_id), None],
        vec![
            WakePolicy::WhenIdle,
            WakePolicy::CreateTask,
            WakePolicy::WhenIdle,
        ],
        vec![DispatchContext::default(); 3],
    );

    let first = apply_dispatch_plan(&persistence, &request).expect("trait plan applies");
    assert_eq!(first.len(), 3);
    assert_eq!(first[0].code, DispatchReceiptCode::Accepted);
    assert_eq!(first[1].code, DispatchReceiptCode::DuplicateTarget);
    assert_eq!(first[0].delivery_id, first[1].delivery_id);
    assert_eq!(first[2].code, DispatchReceiptCode::UnknownMention);
    assert!(first[2].delivery_id.is_none());
    assert_eq!(
        persistence.deliveries.lock().expect("recording lock").len(),
        1
    );

    let retry = apply_dispatch_plan(&persistence, &request).expect("trait plan retries");
    assert_eq!(retry[0].delivery_id, first[0].delivery_id);
    assert!(retry[0].reused);
    assert_eq!(
        persistence.deliveries.lock().expect("recording lock").len(),
        1
    );
}

#[test]
fn dispatch_plan_application_persists_redacted_idempotent_receipts() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project(
            "mention-delivery".to_string(),
            "/tmp/mention-delivery".to_string(),
        )
        .expect("project creates");
    let make_bot = |name: &str| {
        database
            .create_bot(
                project.id,
                name.to_string(),
                "worker".to_string(),
                AgentKind::Custom,
                String::new(),
            )
            .expect("bot creates")
    };
    let never_bot = make_bot("never");
    let active_bot = make_bot("active");
    let blocked_bot = make_bot("blocked");
    let denied_bot = make_bot("denied");
    let accepted_bot = make_bot("accepted");
    let task_for = |bot_id| {
        database
            .create_task(
                project.id,
                format!("task-{bot_id}"),
                String::new(),
                Some(bot_id),
            )
            .expect("task creates")
    };
    let never_task = task_for(never_bot.id);
    let active_task = task_for(active_bot.id);
    let blocked_task = task_for(blocked_bot.id);
    let denied_task = task_for(denied_bot.id);
    let accepted_task = task_for(accepted_bot.id);
    let message = database
        .create_message(
            project.id,
            None,
            None,
            None,
            "secret /home/private @never @active @blocked @denied @accepted @accepted @未知".into(),
        )
        .expect("message creates");
    let mention = |bot_id: agentd_domain::BotId, name: &str, ordinal: usize| {
        MessageMentionTarget::Resolved(BotMention {
            bot_id,
            name: name.to_string(),
            syntax: format!("@{name}"),
            ordinal,
        })
    };
    let request = DispatchPlanRequest::new(
        project.id,
        message.id,
        Uuid::from_u128(500),
        vec![
            mention(never_bot.id, "never", 0),
            mention(active_bot.id, "active", 1),
            mention(blocked_bot.id, "blocked", 2),
            mention(denied_bot.id, "denied", 3),
            mention(accepted_bot.id, "accepted", 4),
            mention(accepted_bot.id, "accepted", 5),
            MessageMentionTarget::Unknown {
                syntax: "@未知 secret /home/private".into(),
                ordinal: 6,
            },
        ],
        vec![
            Some(never_task.id),
            Some(active_task.id),
            Some(blocked_task.id),
            Some(denied_task.id),
            Some(accepted_task.id),
            Some(accepted_task.id),
            None,
        ],
        vec![
            WakePolicy::Never,
            WakePolicy::WhenIdle,
            WakePolicy::WhenIdle,
            WakePolicy::WhenIdle,
            WakePolicy::WhenIdle,
            WakePolicy::CreateTask,
            WakePolicy::WhenIdle,
        ],
        vec![
            DispatchContext::default(),
            DispatchContext {
                has_active_run: true,
                ..DispatchContext::default()
            },
            DispatchContext {
                dependencies_satisfied: false,
                ..DispatchContext::default()
            },
            DispatchContext {
                permission: DispatchPermission::Denied,
                ..DispatchContext::default()
            },
            DispatchContext::default(),
            DispatchContext::default(),
            DispatchContext::default(),
        ],
    );

    let first = apply_dispatch_plan_to_storage(&database, &request).expect("plan applies");
    assert_eq!(first.len(), 7);
    assert_eq!(first[0].code_str(), "policy_never");
    assert_eq!(first[0].action, DispatchAction::Ignored);
    assert_eq!(first[1].code_str(), "active_run");
    assert_eq!(first[1].action, DispatchAction::Pending);
    assert_eq!(first[2].code_str(), "dependencies_blocked");
    assert_eq!(first[3].code_str(), "permission_denied");
    assert_eq!(first[4].code_str(), "accepted");
    assert_eq!(first[5].code_str(), "duplicate_target");
    assert_eq!(first[5].delivery_id, first[4].delivery_id);
    assert_eq!(first[6].code_str(), "unknown_mention");
    assert!(!first[6].persisted);
    assert!(first[6].delivery_id.is_none());

    let delivery_event_count = database
        .list_events_after(0)
        .expect("delivery events list")
        .iter()
        .filter(|event| event.name == "message_delivery.created")
        .count();
    assert_eq!(delivery_event_count, 5);

    let retry = apply_dispatch_plan_to_storage(&database, &request).expect("plan retries");
    assert_eq!(
        first
            .iter()
            .map(|receipt| receipt.delivery_id)
            .collect::<Vec<_>>(),
        retry
            .iter()
            .map(|receipt| receipt.delivery_id)
            .collect::<Vec<_>>()
    );
    assert!(retry[4].reused);
    assert_eq!(
        database
            .list_events_after(0)
            .expect("delivery events after retry")
            .iter()
            .filter(|event| event.name == "message_delivery.created")
            .count(),
        5
    );

    let different_request = DispatchPlanRequest {
        request_id: Uuid::from_u128(501),
        ..request.clone()
    };
    let duplicate_message = apply_dispatch_plan_to_storage(&database, &different_request)
        .expect("message deduplicates");
    assert_eq!(duplicate_message[4].delivery_id, first[4].delivery_id);
    assert!(duplicate_message[4].reused);
    assert_eq!(
        database
            .list_events_after(0)
            .expect("delivery events after duplicate message")
            .iter()
            .filter(|event| event.name == "message_delivery.created")
            .count(),
        5
    );

    let encoded = format!("{first:?}");
    assert!(!encoded.contains("secret"));
    assert!(!encoded.contains("/home/private"));
    assert!(!encoded.contains("@未知"));
}

#[test]
fn project_tool_catalog_marks_high_privilege_tools() {
    let descriptors = project_tool_descriptors();
    for name in ["task.merge", "project.push", "worktree.cleanup"] {
        let descriptor = descriptors
            .iter()
            .find(|descriptor| descriptor.name == name)
            .expect("high privilege descriptor exists");
        assert!(descriptor.high_privilege);
        assert!(descriptor.requires_coordinator_or_user);
    }
    assert!(descriptors
        .iter()
        .any(|descriptor| descriptor.name == "project.read"));
    assert!(descriptors
        .iter()
        .any(|descriptor| descriptor.name == "message.send"));
    for (name, scope, coordinator_only) in [
        ("bot.soul.read", "project:read", false),
        ("bot.soul.update", "project:write", true),
        ("bot.memory.read", "project:read", false),
        ("bot.memory.append_fact", "task:write", false),
        ("bot.memory.search", "project:read", false),
        ("bot.memory.note.list", "project:read", false),
        ("bot.memory.note.read", "project:read", false),
        ("bot.memory.note.write", "task:write", false),
    ] {
        let descriptor = descriptors
            .iter()
            .find(|descriptor| descriptor.name == name)
            .expect("memory descriptor exists");
        assert_eq!(descriptor.required_scopes, vec![scope.to_string()]);
        assert_eq!(
            descriptor.requires_coordinator_or_user, coordinator_only,
            "unexpected role restriction for {name}"
        );
    }
}

fn project_fixture() -> (
    Arc<Database>,
    agentd_domain::Project,
    agentd_domain::Bot,
    agentd_domain::Bot,
) {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("tools".to_string(), "relative-root".to_string())
        .expect("project creates");
    let coordinator = database
        .create_bot(
            project.id,
            "coord".to_string(),
            "coordinator".to_string(),
            AgentKind::Codex,
            String::new(),
        )
        .expect("coordinator creates");
    let worker = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("worker creates");
    (database, project, coordinator, worker)
}

fn coordinator_actor(
    project_id: agentd_domain::ProjectId,
    bot_id: agentd_domain::BotId,
) -> ToolActorContext {
    ToolActorContext {
        project_id,
        bot_id: Some(bot_id),
        role: ToolActorRole::Coordinator,
        scopes: vec![
            "project:read".to_string(),
            "project:write".to_string(),
            "task:write".to_string(),
        ],
    }
}

fn worker_actor(
    project_id: agentd_domain::ProjectId,
    bot_id: agentd_domain::BotId,
) -> ToolActorContext {
    ToolActorContext {
        project_id,
        bot_id: Some(bot_id),
        role: ToolActorRole::Worker,
        scopes: vec!["project:read".to_string(), "task:write".to_string()],
    }
}

#[test]
fn project_tools_execute_database_backed_reads_and_writes() {
    let (database, project, coordinator, worker) = project_fixture();
    let executor = ProjectToolExecutor::new(database.clone());
    let actor = coordinator_actor(project.id, coordinator.id);

    assert!(matches!(
        executor
            .execute(
                &actor,
                ProjectToolRequest::ProjectRead {
                    project_id: project.id
                }
            )
            .expect("project reads"),
        ProjectToolResponse::Project { .. }
    ));
    assert!(matches!(
        executor
            .execute(&actor, ProjectToolRequest::BotList { project_id: project.id })
            .expect("bot list reads"),
        ProjectToolResponse::Bots { bots } if bots.len() == 2
    ));
    let created = executor
        .execute(
            &actor,
            ProjectToolRequest::TaskCreate {
                project_id: project.id,
                title: "first".to_string(),
                description: "description".to_string(),
                assignee_bot_id: None,
            },
        )
        .expect("task creates");
    let task = match created {
        ProjectToolResponse::Task { task } => task,
        _ => panic!("task response expected"),
    };
    let assigned = executor
        .execute(
            &actor,
            ProjectToolRequest::TaskAssign {
                project_id: project.id,
                task_id: task.id,
                expected_version: task.version,
                assignee_bot_id: Some(worker.id),
            },
        )
        .expect("task assigns");
    let task = match assigned {
        ProjectToolResponse::Task { task } => task,
        _ => panic!("task response expected"),
    };
    let message = executor
        .execute(
            &actor,
            ProjectToolRequest::MessageSend {
                project_id: project.id,
                task_id: Some(task.id),
                recipient_bot_id: Some(worker.id),
                body: "hello".to_string(),
            },
        )
        .expect("message sends");
    assert!(matches!(message, ProjectToolResponse::Message { .. }));
}

#[test]
fn project_tools_enforce_project_scope_and_worker_restrictions() {
    let (database, project, coordinator, worker) = project_fixture();
    let other_project = database
        .create_project("other".to_string(), "other-root".to_string())
        .expect("other project creates");
    let executor = ProjectToolExecutor::new(database.clone());
    let mut worker = worker_actor(project.id, worker.id);
    assert!(matches!(
        executor.execute(
            &worker,
            ProjectToolRequest::TaskCreate {
                project_id: project.id,
                title: "forbidden".to_string(),
                description: String::new(),
                assignee_bot_id: None,
            }
        ),
        Err(ToolError::RoleDenied)
    ));
    worker.project_id = other_project.id;
    assert!(matches!(
        executor.execute(
            &worker,
            ProjectToolRequest::TaskList {
                project_id: project.id,
            }
        ),
        Err(ToolError::ProjectMismatch)
    ));

    let coordinator = coordinator_actor(project.id, coordinator.id);
    let task = database
        .create_task(
            project.id,
            "owned".to_string(),
            String::new(),
            Some(worker.bot_id.unwrap()),
        )
        .expect("task creates");
    let completed = database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task ready");
    assert!(matches!(
        executor.execute(
            &coordinator,
            ProjectToolRequest::TaskUpdate {
                project_id: project.id,
                task_id: completed.id,
                expected_version: completed.version,
                status: Some(TaskStatus::Completed),
                delivery_status: None,
            }
        ),
        Err(ToolError::Storage(_))
            | Err(ToolError::VersionConflict)
            | Err(ToolError::InvalidRequest)
    ));
}

#[test]
fn project_tools_check_scopes_and_versions() {
    let (database, project, coordinator, _worker) = project_fixture();
    let executor = ProjectToolExecutor::new(database.clone());
    let no_scope = ToolActorContext {
        project_id: project.id,
        bot_id: Some(coordinator.id),
        role: ToolActorRole::Coordinator,
        scopes: vec![],
    };
    assert!(matches!(
        executor.execute(
            &no_scope,
            ProjectToolRequest::TaskList {
                project_id: project.id,
            }
        ),
        Err(ToolError::MissingScope { .. })
    ));

    let actor = coordinator_actor(project.id, coordinator.id);
    let task = database
        .create_task(project.id, "versioned".to_string(), String::new(), None)
        .expect("task creates");
    assert!(matches!(
        executor.execute(
            &actor,
            ProjectToolRequest::TaskUpdate {
                project_id: project.id,
                task_id: task.id,
                expected_version: task.version + 1,
                status: Some(TaskStatus::Ready),
                delivery_status: None,
            }
        ),
        Err(ToolError::VersionConflict)
    ));
}

#[test]
fn project_tools_manage_bot_soul_memory_and_notes() {
    let (database, project, coordinator, worker) = project_fixture();
    let executor = ProjectToolExecutor::new(database.clone());
    let coordinator_actor = coordinator_actor(project.id, coordinator.id);

    let read = executor
        .execute(
            &coordinator_actor,
            ProjectToolRequest::BotSoulRead {
                project_id: project.id,
                bot_id: worker.id,
            },
        )
        .expect("soul reads");
    let worker_bot = match read {
        ProjectToolResponse::Bot { bot } => bot,
        _ => panic!("bot response expected"),
    };
    assert!(worker_bot.soul_markdown.is_empty());
    assert_eq!(worker_bot.version, 1);

    let updated = executor
        .execute(
            &coordinator_actor,
            ProjectToolRequest::BotSoulUpdate {
                project_id: project.id,
                bot_id: worker.id,
                expected_version: worker_bot.version,
                soul_markdown: "# Soul\nBe concise".to_string(),
            },
        )
        .expect("soul updates");
    let worker_bot = match updated {
        ProjectToolResponse::Bot { bot } => bot,
        _ => panic!("bot response expected"),
    };
    assert_eq!(worker_bot.soul_markdown, "# Soul\nBe concise");
    assert_eq!(worker_bot.version, 2);
    assert!(matches!(
        executor.execute(
            &coordinator_actor,
            ProjectToolRequest::BotSoulUpdate {
                project_id: project.id,
                bot_id: worker.id,
                expected_version: 1,
                soul_markdown: "stale".to_string(),
            }
        ),
        Err(ToolError::VersionConflict)
    ));

    let appended = executor
        .execute(
            &coordinator_actor,
            ProjectToolRequest::BotMemoryAppendFact {
                project_id: project.id,
                bot_id: worker.id,
                expected_version: worker_bot.version,
                fact: "SQLite is the source of truth".to_string(),
            },
        )
        .expect("memory fact appends");
    let worker_bot = match appended {
        ProjectToolResponse::Bot { bot } => bot,
        _ => panic!("bot response expected"),
    };
    assert!(worker_bot
        .memory_markdown
        .contains("SQLite is the source of truth"));
    assert_eq!(worker_bot.version, 3);

    let note = executor
        .execute(
            &coordinator_actor,
            ProjectToolRequest::BotMemoryNoteWrite {
                project_id: project.id,
                bot_id: worker.id,
                topic: "Architecture".to_string(),
                content: "Use SQLite for durable state".to_string(),
                expected_version: None,
            },
        )
        .expect("memory note creates");
    let note = match note {
        ProjectToolResponse::BotMemoryNote { note } => note,
        _ => panic!("memory note response expected"),
    };
    assert_eq!(note.topic, "architecture");
    assert_eq!(note.version, 1);

    let note = executor
        .execute(
            &coordinator_actor,
            ProjectToolRequest::BotMemoryNoteWrite {
                project_id: project.id,
                bot_id: worker.id,
                topic: "architecture".to_string(),
                content: "SQLite remains the durable source of truth".to_string(),
                expected_version: Some(note.version),
            },
        )
        .expect("memory note updates");
    let note = match note {
        ProjectToolResponse::BotMemoryNote { note } => note,
        _ => panic!("memory note response expected"),
    };
    assert_eq!(note.version, 2);

    let read = executor
        .execute(
            &coordinator_actor,
            ProjectToolRequest::BotMemoryNoteRead {
                project_id: project.id,
                bot_id: worker.id,
                topic: "ARCHITECTURE".to_string(),
            },
        )
        .expect("memory note reads");
    assert!(matches!(
        read,
        ProjectToolResponse::BotMemoryNote { note } if note.version == 2
    ));
    let listed = executor
        .execute(
            &coordinator_actor,
            ProjectToolRequest::BotMemoryNoteList {
                project_id: project.id,
                bot_id: worker.id,
            },
        )
        .expect("memory notes list");
    assert!(matches!(
        listed,
        ProjectToolResponse::BotMemoryNotes { notes } if notes.len() == 1
    ));
    let searched = executor
        .execute(
            &coordinator_actor,
            ProjectToolRequest::BotMemorySearch {
                project_id: project.id,
                bot_id: worker.id,
                query: "sqlite".to_string(),
                limit: 50,
            },
        )
        .expect("memory searches");
    assert!(matches!(
        searched,
        ProjectToolResponse::BotMemorySearch { hits } if hits.len() == 2
    ));

    let worker_actor = worker_actor(project.id, worker.id);
    let worker_bot = database.get_bot(worker.id).expect("worker reads");
    assert!(matches!(
        executor.execute(
            &worker_actor,
            ProjectToolRequest::BotMemoryAppendFact {
                project_id: project.id,
                bot_id: worker.id,
                expected_version: worker_bot.version,
                fact: "Worker-owned fact".to_string(),
            }
        ),
        Ok(ProjectToolResponse::Bot { .. })
    ));
    assert!(matches!(
        executor.execute(
            &worker_actor,
            ProjectToolRequest::BotMemoryNoteWrite {
                project_id: project.id,
                bot_id: worker.id,
                topic: "worker-log".to_string(),
                content: "worker note".to_string(),
                expected_version: None,
            }
        ),
        Ok(ProjectToolResponse::BotMemoryNote { .. })
    ));
    assert!(matches!(
        executor.execute(
            &worker_actor,
            ProjectToolRequest::BotMemoryAppendFact {
                project_id: project.id,
                bot_id: coordinator.id,
                expected_version: 1,
                fact: "forbidden".to_string(),
            }
        ),
        Err(ToolError::RoleDenied)
    ));
    assert!(matches!(
        executor.execute(
            &worker_actor,
            ProjectToolRequest::BotSoulUpdate {
                project_id: project.id,
                bot_id: worker.id,
                expected_version: database.get_bot(worker.id).expect("worker reads").version,
                soul_markdown: "forbidden".to_string(),
            }
        ),
        Err(ToolError::RoleDenied)
    ));

    let other_project = database
        .create_project("other".to_string(), "other-root".to_string())
        .expect("other project creates");
    let other_bot = database
        .create_bot(
            other_project.id,
            "other-worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("other bot creates");
    assert!(matches!(
        executor.execute(
            &coordinator_actor,
            ProjectToolRequest::BotMemoryRead {
                project_id: project.id,
                bot_id: other_bot.id,
            }
        ),
        Err(ToolError::ResourceProjectMismatch)
    ));

    let no_scope = ToolActorContext {
        project_id: project.id,
        bot_id: Some(coordinator.id),
        role: ToolActorRole::Coordinator,
        scopes: Vec::new(),
    };
    assert!(matches!(
        executor.execute(
            &no_scope,
            ProjectToolRequest::BotMemoryRead {
                project_id: project.id,
                bot_id: worker.id,
            }
        ),
        Err(ToolError::MissingScope { .. })
    ));
}

#[test]
fn worker_can_report_review_but_cannot_complete_assign_or_schedule() {
    let (database, project, coordinator, worker) = project_fixture();
    let executor = ProjectToolExecutor::new(database.clone());
    let worker_actor = worker_actor(project.id, worker.id);
    let task = database
        .create_task(
            project.id,
            "worker task".to_string(),
            String::new(),
            Some(worker.id),
        )
        .expect("task creates");
    let ready = database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task ready");
    let (dispatching, run) = database
        .dispatch_task(project.id, ready.id, worker.id, None)
        .expect("task dispatches");
    let running = database
        .transition_task(dispatching.id, dispatching.version, TaskStatus::Running)
        .expect("task runs");
    let review = executor
        .execute(
            &worker_actor,
            ProjectToolRequest::TaskUpdate {
                project_id: project.id,
                task_id: running.id,
                expected_version: running.version,
                status: Some(TaskStatus::Review),
                delivery_status: None,
            },
        )
        .expect("worker reports review");
    let review = match review {
        ProjectToolResponse::Task { task } => task,
        _ => panic!("task response expected"),
    };
    assert!(matches!(
        executor.execute(
            &worker_actor,
            ProjectToolRequest::TaskUpdate {
                project_id: project.id,
                task_id: review.id,
                expected_version: review.version,
                status: Some(TaskStatus::Completed),
                delivery_status: None,
            }
        ),
        Err(ToolError::RoleDenied)
    ));
    assert!(matches!(
        executor.execute(
            &worker_actor,
            ProjectToolRequest::TaskAssign {
                project_id: project.id,
                task_id: review.id,
                expected_version: review.version,
                assignee_bot_id: None,
            }
        ),
        Err(ToolError::RoleDenied)
    ));
    assert!(matches!(
        executor.execute(
            &worker_actor,
            ProjectToolRequest::ProjectSchedule {
                project_id: project.id,
                coordinator_bot_id: coordinator.id,
            }
        ),
        Err(ToolError::RoleDenied)
    ));
    assert_eq!(run.task_id, review.id);
}

#[test]
fn coordinator_dispatches_assigned_ready_tasks_and_reports_blocked_tasks() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("demo".to_string(), "/tmp/demo".to_string())
        .expect("project creates");
    let coordinator = database
        .create_bot(
            project.id,
            "coord".to_string(),
            "coordinator".to_string(),
            AgentKind::Codex,
            String::new(),
        )
        .expect("coordinator creates");
    let worker = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("worker creates");
    let ready = database
        .create_task(
            project.id,
            "ready".to_string(),
            String::new(),
            Some(worker.id),
        )
        .expect("ready task creates");
    database
        .transition_task(ready.id, ready.version, TaskStatus::Ready)
        .expect("ready task transitions");
    let unassigned = database
        .create_task(project.id, "unassigned".to_string(), String::new(), None)
        .expect("unassigned task creates");
    database
        .transition_task(unassigned.id, unassigned.version, TaskStatus::Ready)
        .expect("unassigned task transitions");

    let result = CoordinatorScheduler::new(database.clone())
        .schedule_project(project.id, coordinator.id)
        .expect("project schedules");
    assert_eq!(result.dispatched.len(), 1);
    assert_eq!(result.dispatched[0].run.bot_id, worker.id);
    assert_eq!(result.dispatched[0].task.status, TaskStatus::Dispatching);
    assert_eq!(result.blocked.len(), 1);
    assert_eq!(result.blocked[0].task_id, unassigned.id);
}

#[test]
fn coordinator_schedule_operation_is_idempotent_and_redacted() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("demo".to_string(), "/secret/project/root".to_string())
        .expect("project creates");
    let coordinator = database
        .create_bot(
            project.id,
            "coord".to_string(),
            "coordinator".to_string(),
            AgentKind::Codex,
            "token-like prompt".to_string(),
        )
        .expect("coordinator creates");
    let worker = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("worker creates");
    let task = database
        .create_task(
            project.id,
            "/secret/task title".to_string(),
            "secret task description".to_string(),
            Some(worker.id),
        )
        .expect("task creates");
    database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task transitions");

    let request_id = Uuid::new_v4();
    let scheduler = CoordinatorScheduler::new(database.clone());
    let first = scheduler
        .schedule_project_with_operation(project.id, coordinator.id, request_id)
        .expect("schedule operation succeeds");
    let second = scheduler
        .schedule_project_with_operation(project.id, coordinator.id, request_id)
        .expect("duplicate schedule operation succeeds");

    assert_eq!(first.operation.id, second.operation.id);
    assert_eq!(first.operation.request_id, request_id);
    assert_eq!(first.operation.status, OperationStatus::Succeeded);
    assert_eq!(first.summary, second.summary);
    assert_eq!(first.summary.dispatched.len(), 1);
    assert!(first
        .operation
        .intent_json
        .contains(&project.id.to_string()));
    assert!(!first.operation.intent_json.contains("secret"));
    let external_ref = first.operation.external_ref.as_deref().unwrap_or_default();
    assert!(external_ref.len() <= 8 * 1024);
    assert!(!external_ref.contains("secret"));
    assert!(!external_ref.contains("/"));
    assert_eq!(database.list_runs(project.id).expect("runs list").len(), 1);
}

#[test]
fn coordinator_schedule_operation_rejects_request_scope_mismatch() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("one".to_string(), "/tmp/one".to_string())
        .expect("project creates");
    let other_project = database
        .create_project("two".to_string(), "/tmp/two".to_string())
        .expect("other project creates");
    let coordinator = database
        .create_bot(
            project.id,
            "coord".to_string(),
            "coordinator".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("coordinator creates");
    let other_coordinator = database
        .create_bot(
            other_project.id,
            "coord".to_string(),
            "coordinator".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("other coordinator creates");
    let request_id = Uuid::new_v4();
    let scheduler = CoordinatorScheduler::new(database);
    scheduler
        .schedule_project_with_request_id(project.id, coordinator.id, request_id)
        .expect("first schedule operation succeeds");
    let mismatch = scheduler
        .schedule_project_with_request_id(other_project.id, other_coordinator.id, request_id)
        .expect_err("request scope mismatch is rejected");
    assert!(matches!(
        mismatch,
        OrchestrationError::Storage(StorageError::OperationRequestConflict { request_id: id })
            if id == request_id
    ));
}

#[test]
fn coordinator_schedule_operation_concurrency_dispatches_once() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("demo".to_string(), "/tmp/demo".to_string())
        .expect("project creates");
    let coordinator = database
        .create_bot(
            project.id,
            "coord".to_string(),
            "coordinator".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("coordinator creates");
    let worker = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("worker creates");
    let task = database
        .create_task(
            project.id,
            "ready".to_string(),
            String::new(),
            Some(worker.id),
        )
        .expect("task creates");
    database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task transitions");

    let scheduler = Arc::new(CoordinatorScheduler::new(database.clone()));
    let request_id = Uuid::new_v4();
    let barrier = Arc::new(Barrier::new(2));
    let first_scheduler = scheduler.clone();
    let first_barrier = barrier.clone();
    let first = thread::spawn(move || {
        first_barrier.wait();
        first_scheduler.schedule_project_with_operation(project.id, coordinator.id, request_id)
    });
    let second_scheduler = scheduler;
    let second_barrier = barrier;
    let second = thread::spawn(move || {
        second_barrier.wait();
        second_scheduler.schedule_project_with_operation(project.id, coordinator.id, request_id)
    });
    let first = first
        .join()
        .expect("first scheduler joins")
        .expect("first schedules");
    let second = second
        .join()
        .expect("second scheduler joins")
        .expect("second schedules");
    assert_eq!(first.operation.id, second.operation.id);
    assert_eq!(database.list_runs(project.id).expect("runs list").len(), 1);
    assert_eq!(
        database.list_tasks(project.id).expect("tasks list")[0].status,
        TaskStatus::Dispatching
    );
}

#[test]
fn coordinator_schedule_operation_redacts_blocked_task_reasons() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("demo".to_string(), "/secret/project".to_string())
        .expect("project creates");
    let coordinator = database
        .create_bot(
            project.id,
            "coord".to_string(),
            "coordinator".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("coordinator creates");
    let blocked = database
        .create_task(
            project.id,
            "blocked".to_string(),
            "/secret/description".to_string(),
            None,
        )
        .expect("blocked task creates");
    database
        .transition_task(blocked.id, blocked.version, TaskStatus::Ready)
        .expect("blocked task transitions");

    let result = CoordinatorScheduler::new(database)
        .schedule_project_with_operation(project.id, coordinator.id, Uuid::new_v4())
        .expect("schedule operation succeeds");
    assert_eq!(result.summary.blocked.len(), 1);
    assert_eq!(result.summary.blocked[0].task_id, blocked.id);
    assert_eq!(result.summary.blocked[0].reason, "task_unassigned");
    assert!(!result.summary.blocked[0].reason.contains("/"));
    assert!(result
        .operation
        .external_ref
        .as_deref()
        .unwrap_or_default()
        .contains("task_unassigned"));
    assert!(!result
        .operation
        .external_ref
        .as_deref()
        .unwrap_or_default()
        .contains("/secret"));
}

#[derive(Default)]
struct RecordingExecutor {
    calls: std::sync::atomic::AtomicUsize,
    receipts: Mutex<HashMap<Uuid, DispatchExecutionReceipt>>,
}

impl DispatchExecutor for RecordingExecutor {
    type Error = std::convert::Infallible;

    fn execute_dispatch(
        &self,
        input: &DispatchInput,
        _decision: &DispatchDecision,
        _delivery: &PersistedDispatchDelivery,
    ) -> Result<DispatchExecutionReceipt, Self::Error> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut receipts = self.receipts.lock().expect("executor lock");
        Ok(*receipts
            .entry(input.request_id)
            .or_insert_with(|| DispatchExecutionReceipt {
                operation_id: Uuid::new_v4(),
                run_id: input.task_id.map(|_| Uuid::new_v4()),
                task_id: input.task_id,
                reused: false,
            }))
    }
}

#[test]
fn dispatch_executor_only_runs_accepted_targets_and_retries_explicitly() {
    let persistence = RecordingDispatchPersistence::default();
    let executor = RecordingExecutor::default();
    let project_id = Uuid::from_u128(501);
    let message_id = Uuid::from_u128(502);
    let bot_id = Uuid::from_u128(503);
    let request = DispatchPlanRequest::new(
        project_id,
        message_id,
        Uuid::from_u128(504),
        vec![MessageMentionTarget::Resolved(BotMention {
            bot_id,
            name: "worker".into(),
            syntax: "@worker".into(),
            ordinal: 0,
        })],
        vec![Some(Uuid::from_u128(505))],
        vec![WakePolicy::WhenIdle],
        vec![DispatchContext::default()],
    );
    let first = apply_dispatch_plan_with_executor(&persistence, &executor, &request).unwrap();
    let second = apply_dispatch_plan_with_executor(&persistence, &executor, &request).unwrap();
    assert!(second[0].execution.is_none());
    let retried = retry_dispatch_plan_with_executor(&persistence, &executor, &request).unwrap();
    assert_eq!(first.len(), 1);
    assert!(first[0].execution.is_some());
    assert!(second[0].delivery.reused);
    assert_eq!(executor.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(
        first[0].execution.unwrap().operation_id,
        retried[0].execution.unwrap().operation_id
    );
}

#[test]
fn dispatch_executor_does_not_execute_pending_active_run() {
    let persistence = RecordingDispatchPersistence::default();
    let executor = RecordingExecutor::default();
    let request = DispatchPlanRequest::new(
        Uuid::from_u128(601),
        Uuid::from_u128(602),
        Uuid::from_u128(603),
        vec![MessageMentionTarget::Resolved(BotMention {
            bot_id: Uuid::from_u128(604),
            name: "worker".into(),
            syntax: "@worker".into(),
            ordinal: 0,
        })],
        vec![Some(Uuid::from_u128(605))],
        vec![WakePolicy::WhenIdle],
        vec![DispatchContext {
            has_active_run: true,
            ..DispatchContext::default()
        }],
    );
    let result = apply_dispatch_plan_with_executor(&persistence, &executor, &request).unwrap();
    assert_eq!(result[0].delivery.code, DispatchReceiptCode::ActiveRun);
    assert!(result[0].execution.is_none());
    assert_eq!(executor.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}
