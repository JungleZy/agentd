use super::*;
use crate::outbox::{OutboxEffectState, OUTBOX_MAX_ATTEMPTS, OUTBOX_MAX_BACKOFF_SECONDS};

#[test]
fn persists_project_bot_task_and_events() {
    let database = Database::open_in_memory().expect("database opens");
    assert_eq!(
        database.host().expect("host loads").platform,
        std::env::consts::OS
    );
    let project = database
        .create_project("demo".to_string(), "/tmp/demo".to_string())
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            "developer".to_string(),
            "writes code".to_string(),
            AgentKind::Codex,
            "Be careful".to_string(),
        )
        .expect("bot creates");
    let task = database
        .create_task(
            project.id,
            "first task".to_string(),
            "description".to_string(),
            Some(bot.id),
        )
        .expect("task creates");
    let ready = database
        .transition_task(task.id, 1, TaskStatus::Ready)
        .expect("task transitions");
    let run = database
        .create_run(
            project.id,
            task.id,
            bot.id,
            Some("/tmp/demo-worktree".to_string()),
        )
        .expect("run creates");

    assert_eq!(database.list_projects().expect("projects list").len(), 1);
    assert_eq!(database.list_bots(project.id).expect("bots list").len(), 1);
    assert_eq!(
        database.list_tasks(project.id).expect("tasks list")[0],
        ready
    );
    assert_eq!(
        database.list_runs(project.id).expect("runs list"),
        vec![run]
    );
    assert_eq!(database.list_events_after(0).expect("events list").len(), 5);
}

#[test]
fn delivery_and_human_decision_lifecycles_are_idempotent_and_redacted() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project(
            "delivery-lifecycle".to_string(),
            "/tmp/delivery-lifecycle".to_string(),
        )
        .expect("project creates");
    let other_project = database
        .create_project(
            "other-project".to_string(),
            "/tmp/other-project".to_string(),
        )
        .expect("other project creates");
    let bot = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "handles delivery".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("bot creates");
    let task = database
        .create_task(
            project.id,
            "delivery task".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    let message = database
        .create_message(
            project.id,
            Some(task.id),
            None,
            Some(bot.id),
            "hello".to_string(),
        )
        .expect("message creates");
    let request_id = Uuid::new_v4();
    let delivery = database
        .create_message_delivery(
            project.id,
            message.id,
            Some(bot.id),
            Some(task.id),
            request_id,
        )
        .expect("delivery creates");
    let duplicate = database
        .create_message_delivery(
            project.id,
            message.id,
            Some(bot.id),
            Some(task.id),
            request_id,
        )
        .expect("duplicate delivery is idempotent");
    assert_eq!(delivery.id, duplicate.id);
    assert_eq!(delivery.version, 1);
    assert!(matches!(
        database.transition_message_delivery(
            delivery.id,
            MessageDeliveryStatus::Done,
            None,
            delivery.version,
        ),
        Err(StorageError::InvalidOperationIntent)
    ));
    database
        .transition_message_delivery(
            delivery.id,
            MessageDeliveryStatus::Accepted,
            None,
            delivery.version,
        )
        .expect("delivery accepts");
    database
        .increment_delivery_attempt(delivery.id, 2)
        .expect("attempt increments");
    let after_attempt = database
        .get_message_delivery(delivery.id)
        .expect("delivery reloads");
    assert_eq!(after_attempt.attempt, 1);
    assert_eq!(after_attempt.version, 3);
    assert!(matches!(
        database.create_message_delivery(
            other_project.id,
            message.id,
            Some(bot.id),
            Some(task.id),
            Uuid::new_v4(),
        ),
        Err(StorageError::InvalidOperationIntent)
    ));

    let decision_request = Uuid::new_v4();
    let options = vec!["approve".to_string(), "reject".to_string()];
    let decision_id = database
        .create_human_decision_with_request(
            project.id,
            "Choose a safe action",
            &options,
            Some("reject"),
            decision_request,
        )
        .expect("decision creates");
    let event_count_before_duplicate = database.list_events_after(0).expect("events list").len();
    assert_eq!(
        database
            .create_human_decision_with_request(
                project.id,
                "different question must be ignored",
                &options,
                None,
                decision_request,
            )
            .expect("duplicate decision is idempotent"),
        decision_id
    );
    assert_eq!(
        database.list_events_after(0).expect("events list").len(),
        event_count_before_duplicate
    );
    let actor_id = Uuid::new_v4();
    let answer_request = Uuid::new_v4();
    assert!(matches!(
        database.answer_human_decision_with_identity(
            decision_id,
            "unknown",
            1,
            actor_id,
            answer_request,
        ),
        Err(StorageError::InvalidOperationIntent)
    ));
    database
        .answer_human_decision_with_identity(decision_id, "approve", 1, actor_id, answer_request)
        .expect("decision answers");
    let decision = database
        .get_human_decision(decision_id)
        .expect("decision reloads");
    assert_eq!(decision.status, HumanDecisionStatus::Answered);
    assert_eq!(decision.answer.as_deref(), Some("approve"));
    assert!(matches!(
        database.cancel_human_decision_with_identity(
            decision_id,
            decision.version,
            actor_id,
            Uuid::new_v4(),
        ),
        Err(StorageError::VersionConflict { .. })
    ));
    let events = database.list_events_after(0).expect("events list");
    assert!(events
        .iter()
        .any(|event| event.name == "message_delivery.created"));
    assert!(events
        .iter()
        .any(|event| event.name == "human_decision.created"));
    assert!(events
        .iter()
        .any(|event| event.name == "human_decision.answered"));
    let answered_event = events
        .iter()
        .find(|event| event.name == "human_decision.answered")
        .expect("answer event exists");
    assert_eq!(
        answered_event.payload["actor_id"],
        serde_json::json!(actor_id)
    );
    assert_eq!(
        answered_event.payload["request_id"],
        serde_json::json!(answer_request)
    );
    assert!(events
        .iter()
        .filter(|event| {
            event.name.starts_with("message_delivery.") || event.name.starts_with("human_decision.")
        })
        .all(|event| {
            !event.payload.to_string().contains("Choose a safe action")
                && !event.payload.to_string().contains("/tmp/")
        }));
}

#[test]
fn sqlite_busy_timeout_allows_a_second_connection_to_wait_for_a_writer() {
    let path = std::env::temp_dir().join(format!("agentd-busy-{}.sqlite3", Uuid::new_v4()));
    let first = Database::open(&path).expect("first database opens");
    let project = first
        .create_project("busy-timeout".to_string(), "/tmp/busy-timeout".to_string())
        .expect("project creates");
    let second = std::sync::Arc::new(Database::open(&path).expect("second database opens"));

    let mut connection = first.lock();
    let transaction = connection.transaction().expect("transaction opens");
    transaction
        .execute(
            "UPDATE projects SET name = ?1 WHERE id = ?2",
            rusqlite::params!["held by first connection", project.id.to_string()],
        )
        .expect("first connection updates");

    let second_for_thread = std::sync::Arc::clone(&second);
    let update = std::thread::spawn(move || {
        second_for_thread.create_project(
            "second writer".to_string(),
            "/tmp/second-writer".to_string(),
        )
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    transaction.commit().expect("first connection commits");
    drop(connection);

    let updated = update
        .join()
        .expect("second connection thread joins")
        .expect("second connection waits and updates");
    assert_eq!(updated.name, "second writer");

    let busy_timeout: i64 = second
        .lock()
        .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
        .expect("busy timeout reads");
    assert_eq!(busy_timeout, 5_000);
    drop(second);
    drop(first);
    let _ = std::fs::remove_file(path);
}

#[test]
fn records_a_run_journal_entry_once_and_sanitizes_summary() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project("journal".to_string(), "/tmp/journal".to_string())
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("bot creates");
    let task = database
        .create_task(
            project.id,
            "journal task".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    let run = database
        .create_run(
            project.id,
            task.id,
            bot.id,
            Some("/tmp/private-worktree".to_string()),
        )
        .expect("run creates");
    let summary = " shipped\nwith\tcontrol\u{0007} chars ";
    let note = database
        .record_bot_run_journal(run.id, summary)
        .expect("journal records");
    assert!(note.topic.starts_with("journal/"));
    assert!(note.content.contains("[task:journal task]"));
    assert!(note.content.contains("[status:queued]"));
    assert!(note.content.contains("shipped withcontrol chars"));
    assert!(note.content.contains(&format!("[run:{}]", run.id)));
    assert!(!note
        .content
        .lines()
        .any(|line| line.chars().any(char::is_control)));

    let event_count = database.list_events_after(0).expect("events list").len();
    let repeated = database
        .record_bot_run_journal(run.id, "different summary")
        .expect("repeated journal records idempotently");
    assert_eq!(repeated, note);
    assert_eq!(
        database.list_events_after(0).expect("events list").len(),
        event_count
    );
    let event = database
        .list_events_after(0)
        .expect("events list")
        .into_iter()
        .find(|event| event.name == "bot.memory_note_saved")
        .expect("journal event exists");
    assert_eq!(event.payload["run_id"], serde_json::json!(run.id));
    assert!(!event.payload.to_string().contains("shipped"));
    assert!(!event.payload.to_string().contains("private-worktree"));
}

#[test]
fn queries_run_journal_with_filters_limit_and_safe_legacy_failure() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project("p".into(), "/tmp/p".into())
        .expect("project");
    let other = database
        .create_project("other".into(), "/tmp/other".into())
        .expect("other project");
    let bot = database
        .create_bot(
            project.id,
            "b".into(),
            "r".into(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("bot");
    let task = database
        .create_task(project.id, "t".into(), String::new(), Some(bot.id))
        .expect("task");
    let run = database
        .create_run(project.id, task.id, bot.id, None)
        .expect("run");
    database
        .record_bot_run_journal(run.id, "secret /absolute/path\n\u{0007}")
        .expect("journal");
    database
        .upsert_bot_memory_note(
            bot.id,
            "journal/legacy",
            format!("{{broken [run:{}]", run.id),
            None,
        )
        .expect("legacy");
    let host = database.host().expect("host");
    let rows = database
        .query_run_journal(RunJournalQuery {
            project_id: Some(project.id),
            task_id: Some(task.id),
            run_id: Some(run.id),
            bot_id: Some(bot.id),
            host_id: Some(host.id),
            limit: 1,
        })
        .expect("query");
    assert_eq!(rows.len(), 1);
    assert!(!rows[0]
        .result
        .as_deref()
        .unwrap_or("")
        .contains("/absolute/path"));
    assert!(!rows[0]
        .result
        .as_deref()
        .unwrap_or("")
        .chars()
        .any(char::is_control));
    assert!(database
        .query_run_journal(RunJournalQuery {
            project_id: Some(other.id),
            limit: 20,
            ..Default::default()
        })
        .expect("cross project")
        .is_empty());
    assert!(database
        .query_run_journal(RunJournalQuery {
            host_id: Some(Uuid::new_v4()),
            limit: 20,
            ..Default::default()
        })
        .is_err());
}

#[test]
fn journal_query_does_not_trust_cross_bot_run_markers() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project("p".into(), "/tmp/p".into())
        .expect("project");
    let bot = database
        .create_bot(
            project.id,
            "one".into(),
            "r".into(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("bot");
    let other_bot = database
        .create_bot(
            project.id,
            "two".into(),
            "r".into(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("bot");
    let task = database
        .create_task(project.id, "t".into(), String::new(), Some(bot.id))
        .expect("task");
    let run = database
        .create_run(project.id, task.id, bot.id, None)
        .expect("run");
    database
        .upsert_bot_memory_note(
            other_bot.id,
            "journal/leak",
            format!("- [00:00Z] secret [run:{}]", run.id),
            None,
        )
        .expect("crafted note");
    assert!(database
        .query_run_journal(RunJournalQuery {
            run_id: Some(run.id),
            limit: 10,
            ..Default::default()
        })
        .expect("query")
        .is_empty());
}

#[test]
fn project_worktree_root_is_versioned_without_leaking_the_path() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project("worktree-root".to_string(), "/tmp/project".to_string())
        .expect("project creates");
    let configured = "/host/private/worktrees/project".to_string();
    let updated = database
        .update_project_worktree_root(project.id, project.version, Some(configured.clone()))
        .expect("worktree root updates");
    assert_eq!(updated.worktree_root.as_deref(), Some(configured.as_str()));
    assert_eq!(updated.version, project.version + 1);

    let event = database
        .list_events_after(0)
        .expect("events list")
        .into_iter()
        .find(|event| event.name == "project.worktree_root_updated")
        .expect("worktree root event exists");
    assert_eq!(
        event.payload,
        serde_json::json!({
            "project_id": project.id,
            "configured": true,
            "version": updated.version,
        })
    );
    assert!(!event.payload.to_string().contains(&configured));
    assert!(matches!(
        database.update_project_worktree_root(project.id, project.version, None),
        Err(StorageError::VersionConflict { .. })
    ));
}

#[test]
fn outbox_effects_claim_complete_fail_and_recover() {
    let database = Database::open_in_memory().expect("database opens");
    let effect = database
        .enqueue_outbox_effect(
            "audit",
            "task",
            Uuid::new_v4(),
            serde_json::json!({"task_id": Uuid::new_v4()}),
        )
        .expect("effect enqueues");
    assert_eq!(effect.status, OutboxStatus::Pending);
    let claimed = database
        .claim_pending_outbox_effects(10)
        .expect("effects claim");
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].id, effect.id);
    assert_eq!(claimed[0].status, OutboxStatus::Processing);
    assert_eq!(claimed[0].attempts, 1);
    let failed = database
        .fail_outbox_effect(effect.id, "temporary failure")
        .expect("effect fails");
    assert_eq!(failed.status, OutboxStatus::Failed);
    assert_eq!(failed.last_error.as_deref(), Some("temporary_failure"));

    let retry = database
        .enqueue_outbox_effect("audit", "task", Uuid::new_v4(), "{}")
        .expect("retry effect enqueues");
    let retry_claim = database
        .claim_pending_outbox_effects(10)
        .expect("retry effect claims");
    assert_eq!(retry_claim[0].id, retry.id);
    let (_, recovered_effects) = database
        .recover_unsettled_runs_with_effects()
        .expect("outbox effects recover");
    assert_eq!(recovered_effects, 1);
    assert_eq!(
        database
            .list_outbox_effects(Some(OutboxStatus::Pending), 10)
            .expect("pending effects list")
            .iter()
            .filter(|item| item.id == retry.id)
            .count(),
        1
    );
    let completed = database
        .complete_outbox_effect(retry.id)
        .expect("effect completes");
    assert_eq!(completed.status, OutboxStatus::Completed);
}

#[test]
fn outbox_migration_adds_recovery_columns_and_redacts_legacy_errors() {
    let path = std::env::temp_dir().join(format!(
        "agentd-outbox-migration-{}.sqlite3",
        Uuid::new_v4()
    ));
    let effect_id = Uuid::new_v4();
    {
        let connection = rusqlite::Connection::open(&path).expect("legacy database opens");
        connection
            .execute_batch(
                "CREATE TABLE outbox_effects (
                    id TEXT PRIMARY KEY NOT NULL,
                    kind TEXT NOT NULL,
                    entity_kind TEXT NOT NULL,
                    entity_id TEXT NOT NULL,
                    payload_json TEXT NOT NULL,
                    status TEXT NOT NULL,
                    attempts INTEGER NOT NULL DEFAULT 0,
                    last_error TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );",
            )
            .expect("legacy table creates");
        connection
            .execute(
                "INSERT INTO outbox_effects
                 (id, kind, entity_kind, entity_id, payload_json, status, attempts,
                  last_error, created_at, updated_at)
                 VALUES (?1, 'audit', 'task', ?2, '{}', 'failed', 1,
                         '/private/path token=secret', '2026-01-01T00:00:00+00:00',
                         '2026-01-01T00:00:00+00:00')",
                rusqlite::params![effect_id.to_string(), Uuid::new_v4().to_string()],
            )
            .expect("legacy effect inserts");
    }
    let database = Database::open(&path).expect("migrated database opens");
    let effect = database
        .list_outbox_effects(None, 10)
        .expect("migrated effect lists")
        .into_iter()
        .find(|item| item.id == effect_id)
        .expect("migrated effect exists");
    assert_eq!(effect.last_error.as_deref(), Some("effect_failed"));
    let columns: Vec<String> = database
        .lock()
        .prepare("PRAGMA table_info(outbox_effects)")
        .expect("table info prepares")
        .query_map([], |row| row.get(1))
        .expect("table info reads")
        .collect::<Result<Vec<_>, _>>()
        .expect("table info collects");
    for column in [
        "lease_id",
        "lease_owner",
        "lease_expires_at",
        "next_attempt_at",
    ] {
        assert!(
            columns.iter().any(|actual| actual == column),
            "missing {column}"
        );
    }
    drop(database);
    let _ = std::fs::remove_file(path);
}

#[test]
fn outbox_claims_are_bounded_and_single_owner_across_connections() {
    use std::sync::{Arc, Barrier};

    let path = std::env::temp_dir().join(format!("agentd-outbox-{}.sqlite3", Uuid::new_v4()));
    let first = Arc::new(Database::open(&path).expect("first database opens"));
    let second = Arc::new(Database::open(&path).expect("second database opens"));
    let effect = first
        .enqueue_outbox_effect(
            "audit",
            "task",
            Uuid::new_v4(),
            serde_json::json!({"token": "must stay out of events"}),
        )
        .expect("effect enqueues");
    let barrier = Arc::new(Barrier::new(2));
    let first_worker_id = Uuid::new_v4();
    let second_worker_id = Uuid::new_v4();
    let first_worker = Arc::clone(&first);
    let first_barrier = Arc::clone(&barrier);
    let first_thread = std::thread::spawn(move || {
        first_barrier.wait();
        first_worker
            .claim_pending_outbox_effects_with_lease(first_worker_id, 10)
            .expect("first worker claims")
    });
    let second_worker = Arc::clone(&second);
    let second_barrier = Arc::clone(&barrier);
    let second_thread = std::thread::spawn(move || {
        second_barrier.wait();
        second_worker
            .claim_pending_outbox_effects_with_lease(second_worker_id, 10)
            .expect("second worker claims")
    });
    let first_claims = first_thread.join().expect("first worker joins");
    let second_claims = second_thread.join().expect("second worker joins");
    assert_eq!(first_claims.len() + second_claims.len(), 1);
    assert_eq!(
        first.outbox_effect_state(effect.id).expect("state reads"),
        OutboxEffectState::Processing
    );

    let original = if first_claims.is_empty() {
        &second_claims[0]
    } else {
        &first_claims[0]
    };
    let same_worker = if first_claims.is_empty() {
        second
            .claim_pending_outbox_effects_with_lease(second_worker_id, 1)
            .expect("same owner claim")
    } else {
        first
            .claim_pending_outbox_effects_with_lease(first_worker_id, 1)
            .expect("same owner claim")
    };
    assert_eq!(same_worker.len(), 1);
    assert_eq!(same_worker[0].effect.id, original.effect.id);
    assert_eq!(same_worker[0].effect.attempts, 1);
    assert_eq!(same_worker[0].lease_id, original.lease_id);
    let attempts: i64 = first
        .lock()
        .query_row(
            "SELECT attempts FROM outbox_effects WHERE id = ?1",
            [effect.id.to_string()],
            |row| row.get(0),
        )
        .expect("attempts read");
    assert_eq!(attempts, 1);
    drop(first);
    drop(second);
    let _ = std::fs::remove_file(path);
}

#[test]
fn outbox_lease_expiry_reclaims_and_rejects_stale_settlement() {
    let path = std::env::temp_dir().join(format!("agentd-outbox-lease-{}.sqlite3", Uuid::new_v4()));
    let first = Database::open(&path).expect("first database opens");
    let second = Database::open(&path).expect("second database opens");
    let effect = first
        .enqueue_outbox_effect("audit", "task", Uuid::new_v4(), "{}")
        .expect("effect enqueues");
    let old_claim = first
        .claim_pending_outbox_effects_with_lease(Uuid::new_v4(), 1)
        .expect("old worker claims")
        .pop()
        .expect("old claim exists");
    {
        let connection = first.lock();
        connection
            .execute(
                "UPDATE outbox_effects SET lease_expires_at = ?1 WHERE id = ?2",
                rusqlite::params!["2000-01-01T00:00:00+00:00", effect.id.to_string()],
            )
            .expect("lease expires");
    }
    let new_claim = second
        .claim_pending_outbox_effects_with_lease(Uuid::new_v4(), 1)
        .expect("new worker reclaims")
        .pop()
        .expect("new claim exists");
    assert_eq!(new_claim.effect.attempts, 2);
    assert!(matches!(
        first.complete_outbox_effect_with_lease(effect.id, old_claim.lease_id),
        Err(StorageError::InvalidIdentifier(_))
    ));
    let completed = second
        .complete_outbox_effect_with_lease(effect.id, new_claim.lease_id)
        .expect("new owner completes");
    assert_eq!(completed.status, OutboxStatus::Completed);
    assert_eq!(
        second.outbox_effect_state(effect.id).expect("state reads"),
        OutboxEffectState::Completed
    );

    let reconcile = second
        .enqueue_outbox_effect("audit", "task", Uuid::new_v4(), "{}")
        .expect("reconcile effect enqueues");
    second
        .claim_pending_outbox_effects_with_lease(Uuid::new_v4(), 1)
        .expect("reconcile effect claims");
    {
        let connection = second.lock();
        connection
            .execute(
                "UPDATE outbox_effects
                 SET attempts = ?1, lease_expires_at = ?2 WHERE id = ?3",
                rusqlite::params![
                    OUTBOX_MAX_ATTEMPTS,
                    "2000-01-01T00:00:00+00:00",
                    reconcile.id.to_string()
                ],
            )
            .expect("reconcile lease expires");
    }
    assert!(second
        .claim_pending_outbox_effects_with_lease(Uuid::new_v4(), 1)
        .expect("reconcile state settles")
        .is_empty());
    assert_eq!(
        second
            .outbox_effect_state(reconcile.id)
            .expect("reconcile state reads"),
        OutboxEffectState::NeedsReconcile
    );
    drop(first);
    drop(second);
    let _ = std::fs::remove_file(path);
}

#[test]
fn outbox_recovery_preserves_completed_effects_and_invalidates_processing_leases() {
    let database = Database::open_in_memory().expect("database opens");
    let completed = database
        .enqueue_outbox_effect("audit", "task", Uuid::new_v4(), "{}")
        .expect("completed effect enqueues");
    let completed_claim = database
        .claim_pending_outbox_effects_with_lease(Uuid::new_v4(), 1)
        .expect("completed effect claims")
        .pop()
        .expect("completed claim exists");
    database
        .complete_outbox_effect_with_lease(completed.id, completed_claim.lease_id)
        .expect("effect completes");

    let processing = database
        .enqueue_outbox_effect("audit", "task", Uuid::new_v4(), "{}")
        .expect("processing effect enqueues");
    let processing_claim = database
        .claim_pending_outbox_effects_with_lease(Uuid::new_v4(), 1)
        .expect("processing effect claims")
        .pop()
        .expect("processing claim exists");
    let (_, recovered) = database
        .recover_unsettled_runs_with_effects()
        .expect("effects recover");
    assert_eq!(recovered, 1);
    assert_eq!(
        database
            .outbox_effect_state(completed.id)
            .expect("completed state"),
        OutboxEffectState::Completed
    );
    assert_eq!(
        database
            .outbox_effect_state(processing.id)
            .expect("recovered state"),
        OutboxEffectState::Pending
    );
    assert!(matches!(
        database.complete_outbox_effect_with_lease(processing.id, processing_claim.lease_id),
        Err(StorageError::InvalidIdentifier(_))
    ));
    let recovered_claim = database
        .claim_pending_outbox_effects_with_lease(Uuid::new_v4(), 1)
        .expect("recovered effect claims")
        .pop()
        .expect("recovered claim exists");
    assert_eq!(recovered_claim.effect.id, processing.id);
}

#[test]
fn outbox_failures_backoff_to_dead_and_duplicate_settlements_are_idempotent() {
    let database = Database::open_in_memory().expect("database opens");
    let effect = database
        .enqueue_outbox_effect(
            "audit",
            "task",
            Uuid::new_v4(),
            serde_json::json!({"path": "/private/path", "token": "secret-token"}),
        )
        .expect("effect enqueues");

    for attempt in 1..=OUTBOX_MAX_ATTEMPTS {
        let claim = database
            .claim_pending_outbox_effects_with_lease(Uuid::new_v4(), 1)
            .expect("effect claims")
            .pop()
            .expect("claim exists");
        assert_eq!(claim.effect.attempts, attempt);
        let failed = database
            .fail_outbox_effect_with_lease(effect.id, claim.lease_id, "/private/path secret-token")
            .expect("effect fails");
        if attempt < OUTBOX_MAX_ATTEMPTS {
            assert_eq!(failed.status, OutboxStatus::Failed);
            let (next, updated): (String, String) = database
                .lock()
                .query_row(
                    "SELECT next_attempt_at, updated_at FROM outbox_effects WHERE id = ?1",
                    [effect.id.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .expect("retry timestamps read");
            let next = parse_time(next).expect("next timestamp parses");
            let updated = parse_time(updated).expect("updated timestamp parses");
            assert!(next >= updated);
            assert!((next - updated).num_seconds() <= OUTBOX_MAX_BACKOFF_SECONDS);
            database
                .lock()
                .execute(
                    "UPDATE outbox_effects SET next_attempt_at = ?1 WHERE id = ?2",
                    rusqlite::params!["2000-01-01T00:00:00+00:00", effect.id.to_string()],
                )
                .expect("retry becomes due");
        } else {
            assert_eq!(failed.status, OutboxStatus::Failed);
            assert_eq!(
                database.outbox_effect_state(effect.id).expect("dead state"),
                OutboxEffectState::Dead
            );
        }
    }
    let events_before_duplicate = database.list_events_after(0).expect("events list").len();
    let duplicate = database
        .fail_outbox_effect(effect.id, "/private/path secret-token")
        .expect("duplicate fail is idempotent");
    assert_eq!(duplicate.status, OutboxStatus::Failed);
    assert_eq!(
        database.list_events_after(0).expect("events list").len(),
        events_before_duplicate
    );
    let events = database.list_events_after(0).expect("events list");
    let events_json = serde_json::to_string(&events).expect("events serialize");
    assert!(!events_json.contains("/private/path"));
    assert!(!events_json.contains("secret-token"));
    assert!(!events_json.contains("path"));

    let completed = database
        .enqueue_outbox_effect("audit", "task", Uuid::new_v4(), "{}")
        .expect("second effect enqueues");
    let claim = database
        .claim_pending_outbox_effects_with_lease(Uuid::new_v4(), 1)
        .expect("second effect claims")
        .pop()
        .expect("second claim exists");
    database
        .complete_outbox_effect_with_lease(completed.id, claim.lease_id)
        .expect("second effect completes");
    let duplicate_complete = database
        .complete_outbox_effect_with_lease(completed.id, claim.lease_id)
        .expect("duplicate complete is idempotent");
    assert_eq!(duplicate_complete.status, OutboxStatus::Completed);
    let duplicate_fail = database
        .fail_outbox_effect_with_lease(completed.id, claim.lease_id, "secret-token")
        .expect("fail after complete is idempotent");
    assert_eq!(duplicate_fail.status, OutboxStatus::Completed);
}

#[test]
fn dispatch_and_delivery_transactions_enqueue_safe_effects() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project("dispatch-outbox".to_string(), "/tmp/project".to_string())
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "worker".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("bot creates");
    let task = database
        .create_task(
            project.id,
            "dispatch".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    let task = database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task becomes ready");
    let (dispatched, run) = database
        .dispatch_task(
            project.id,
            task.id,
            bot.id,
            Some("/host/private/worktree".to_string()),
        )
        .expect("task dispatches");
    let effects = database
        .list_outbox_effects(Some(OutboxStatus::Pending), 20)
        .expect("effects list");
    let dispatch_effect = effects
        .iter()
        .find(|effect| effect.kind == "task.dispatch")
        .expect("dispatch effect exists");
    assert_eq!(dispatch_effect.entity_id, task.id.to_string());
    assert!(!dispatch_effect
        .payload_json
        .contains("/host/private/worktree"));
    assert!(dispatch_effect.payload_json.contains(&run.id.to_string()));

    let running = database
        .transition_task(dispatched.id, dispatched.version, TaskStatus::Running)
        .expect("task starts running");
    let review = database
        .transition_task(running.id, running.version, TaskStatus::Review)
        .expect("task enters review");
    let proposed = database
        .transition_delivery(review.id, review.version, DeliveryStatus::Proposed)
        .expect("delivery proposed");
    let delivery_effect = database
        .list_outbox_effects(Some(OutboxStatus::Pending), 20)
        .expect("delivery effects list")
        .into_iter()
        .find(|effect| effect.kind == "task.delivery")
        .expect("delivery effect exists");
    assert_eq!(delivery_effect.entity_id, proposed.id.to_string());
    assert!(!delivery_effect.payload_json.contains("/tmp"));
}

#[test]
fn run_messages_are_persistent_and_output_chunks_are_idempotent() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project("chat".to_string(), "/tmp/chat".to_string())
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("bot creates");
    let task = database
        .create_task(
            project.id,
            "chat task".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    let run = database
        .create_run(project.id, task.id, bot.id, None)
        .expect("run creates");

    let user = database
        .create_run_message(
            run.id,
            agentd_domain::MessageRole::User,
            "hello agent".to_string(),
            None,
        )
        .expect("user message creates");
    let agent = database
        .create_run_message(
            run.id,
            agentd_domain::MessageRole::Agent,
            "hello user".to_string(),
            Some(1),
        )
        .expect("agent message creates");
    database
        .create_run_message(
            run.id,
            agentd_domain::MessageRole::Agent,
            "needle output".to_string(),
            Some(2),
        )
        .expect("second agent message creates");
    database
        .create_run_message(
            run.id,
            agentd_domain::MessageRole::Agent,
            "other output".to_string(),
            Some(3),
        )
        .expect("third agent message creates");
    let duplicate = database
        .create_run_message(
            run.id,
            agentd_domain::MessageRole::Agent,
            "duplicate output".to_string(),
            Some(1),
        )
        .expect("duplicate output is idempotent");

    assert_eq!(agent.id, duplicate.id);
    assert_eq!(
        database
            .list_run_messages(run.id)
            .expect("messages list")
            .len(),
        4
    );
    let page = database
        .list_run_messages_page(run.id, None, Some("needle"), 1)
        .expect("message page loads");
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].body, "needle output");
    assert!(page.next_cursor.is_none());
    let first_page = database
        .list_run_messages_page(run.id, None, None, 2)
        .expect("first history page loads");
    let cursor = first_page.next_cursor.expect("history has next cursor");
    let older_page = database
        .list_run_messages_page(run.id, Some(cursor), None, 2)
        .expect("older history page loads");
    assert!(!older_page.messages.is_empty());
    assert!(older_page.messages.iter().all(|message| !first_page
        .messages
        .iter()
        .any(|first| first.id == message.id)));
    let (_, bootstrap_token) = database
        .create_pairing_grant(
            "chat-reader".to_string(),
            &["project:read".to_string()],
            Utc::now() + chrono::Duration::minutes(5),
        )
        .expect("reader grant creates");
    let (client, _) = database
        .exchange_pairing_grant(
            &bootstrap_token,
            "chat-reader",
            &["project:read".to_string()],
        )
        .expect("reader grant exchanges");
    assert_eq!(
        database
            .unread_run_message_count(client.id, run.id)
            .expect("unread count loads"),
        3
    );
    database
        .mark_run_messages_read(client.id, run.id, None)
        .expect("messages mark read");
    assert_eq!(
        database
            .unread_run_message_count(client.id, run.id)
            .expect("unread count reloads"),
        0
    );
    assert_eq!(user.role, agentd_domain::MessageRole::User);
    assert_eq!(agent.role, agentd_domain::MessageRole::Agent);
    assert_eq!(agent.source_sequence, Some(1));
}

#[test]
fn rejects_invalid_task_transition() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project("demo".to_string(), "/tmp/demo".to_string())
        .expect("project creates");
    let task = database
        .create_task(project.id, "first".to_string(), String::new(), None)
        .expect("task creates");

    let error = database
        .transition_task(task.id, 1, TaskStatus::Running)
        .expect_err("transition should fail");
    assert!(matches!(error, StorageError::InvalidTaskTransition { .. }));
}

#[test]
fn dependencies_block_ready_and_dispatch_until_completed() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project(
            "dependency-project".to_string(),
            "/tmp/dependency".to_string(),
        )
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("bot creates");
    let prerequisite = database
        .create_task(
            project.id,
            "prerequisite".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("prerequisite creates");
    let dependent = database
        .create_task(
            project.id,
            "dependent".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("dependent creates");
    database
        .add_task_dependency(dependent.id, prerequisite.id)
        .expect("dependency adds");
    let blocked_ready = database
        .transition_task(dependent.id, dependent.version, TaskStatus::Ready)
        .expect_err("dependent task must remain blocked");
    assert!(matches!(
        blocked_ready,
        StorageError::DependenciesNotComplete
    ));

    let mut prerequisite = database
        .transition_task(prerequisite.id, prerequisite.version, TaskStatus::Ready)
        .expect("prerequisite ready");
    for next in [
        TaskStatus::Dispatching,
        TaskStatus::Running,
        TaskStatus::Review,
        TaskStatus::Completed,
    ] {
        prerequisite = database
            .transition_task(prerequisite.id, prerequisite.version, next)
            .expect("prerequisite advances");
    }
    let dependent = database
        .transition_task(dependent.id, dependent.version, TaskStatus::Ready)
        .expect("dependent becomes ready");
    let (dispatched, run) = database
        .dispatch_task(project.id, dependent.id, bot.id, None)
        .expect("dependent dispatches");
    assert_eq!(dispatched.status, TaskStatus::Dispatching);
    assert_eq!(run.task_id, dependent.id);
    assert!(matches!(
        database.add_task_dependency(prerequisite.id, dependent.id),
        Err(StorageError::DependencyCycle)
    ));
}

#[test]
fn pairing_grants_are_single_use_and_scope_limited() {
    let database = Database::open_in_memory().expect("database opens");
    let requested = vec!["project:read".to_string(), "run:control".to_string()];
    let (_, token) = database
        .create_pairing_grant(
            "client".to_string(),
            &requested,
            Utc::now() + chrono::Duration::minutes(5),
        )
        .expect("grant creates");
    let (client, refresh_token) = database
        .exchange_pairing_grant(
            &token,
            "client",
            &["project:read".to_string(), "host:admin".to_string()],
        )
        .expect("grant exchanges");
    assert_eq!(client.granted_scopes, vec!["project:read"]);
    assert!(database
        .authenticate_refresh_token(&refresh_token)
        .expect("refresh authenticates")
        .is_some());
    database
        .revoke_remote_client(client.id, database.host().expect("host loads").id)
        .expect("client revokes");
    assert!(
        database
            .authenticate_refresh_token(&refresh_token)
            .expect("revoked refresh authenticates")
            .expect("revoked client loads")
            .revoked
    );
    assert!(database
        .exchange_pairing_grant(&token, "client", &requested)
        .is_err());
}

#[test]
fn rejects_invalid_run_transition() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project("run-state".to_string(), "/tmp/run-state".to_string())
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("bot creates");
    let task = database
        .create_task(
            project.id,
            "run task".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task becomes ready");
    let run = database
        .create_run(project.id, task.id, bot.id, None)
        .expect("run creates");

    let error = database
        .update_run(
            run.id,
            run.version,
            agentd_domain::RunStatus::Completed,
            None,
        )
        .expect_err("queued run cannot complete directly");
    assert!(matches!(
        error,
        StorageError::InvalidRunTransition {
            from: agentd_domain::RunStatus::Queued,
            to: agentd_domain::RunStatus::Completed,
        }
    ));
}

#[test]
fn accepts_run_start_and_completion_sequence() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project("run-sequence".to_string(), "/tmp/run-sequence".to_string())
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("bot creates");
    let task = database
        .create_task(
            project.id,
            "run task".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task becomes ready");
    let run = database
        .create_run(project.id, task.id, bot.id, None)
        .expect("run creates");
    let starting = database
        .update_run(
            run.id,
            run.version,
            agentd_domain::RunStatus::Starting,
            None,
        )
        .expect("run starts");
    let running = database
        .update_run(
            run.id,
            starting.version,
            agentd_domain::RunStatus::Running,
            Some(uuid::Uuid::new_v4()),
        )
        .expect("run becomes active");
    let completed = database
        .update_run(
            run.id,
            running.version,
            agentd_domain::RunStatus::Completed,
            running.process_id,
        )
        .expect("run completes");
    assert_eq!(completed.status, agentd_domain::RunStatus::Completed);
}

#[test]
fn delivery_status_follows_review_and_merge_lifecycle() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project("delivery-project".to_string(), "/tmp/delivery".to_string())
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("bot creates");
    let task = database
        .create_task(
            project.id,
            "delivery task".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    assert!(matches!(
        database.transition_delivery(task.id, task.version, DeliveryStatus::Approved),
        Err(StorageError::InvalidDeliveryTransition { .. })
    ));
    let mut task = database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task ready");
    for status in [
        TaskStatus::Dispatching,
        TaskStatus::Running,
        TaskStatus::Review,
    ] {
        task = database
            .transition_task(task.id, task.version, status)
            .expect("task advances");
    }
    task = database
        .transition_delivery(task.id, task.version, DeliveryStatus::Proposed)
        .expect("delivery proposed");
    task = database
        .transition_delivery(task.id, task.version, DeliveryStatus::Approved)
        .expect("delivery approved");
    task = database
        .transition_delivery(task.id, task.version, DeliveryStatus::Merging)
        .expect("delivery starts merging");
    task = database
        .transition_delivery(task.id, task.version, DeliveryStatus::MergeFailed)
        .expect("delivery merge failure recorded");
    task = database
        .transition_delivery(task.id, task.version, DeliveryStatus::Merging)
        .expect("delivery retries merge");
    task = database
        .transition_delivery(task.id, task.version, DeliveryStatus::Merged)
        .expect("delivery merged");
    assert_eq!(task.delivery_status, DeliveryStatus::Merged);
}

#[test]
fn worktree_cleanup_events_are_replayable_without_host_paths() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project(
            "events-project".to_string(),
            "/tmp/events-project".to_string(),
        )
        .expect("project creates");
    let secret_path = "/home/private/agentd/worktrees/opaque-task";
    let worktree = database
        .create_worktree_record(
            project.id,
            None,
            secret_path.to_string(),
            "agentd/events".to_string(),
            agentd_domain::WorktreeStatus::Review,
        )
        .expect("worktree creates");
    let removed = database
        .update_worktree_status(
            worktree.id,
            worktree.version,
            agentd_domain::WorktreeStatus::Removed,
        )
        .expect("worktree removes");
    assert_eq!(removed.status, agentd_domain::WorktreeStatus::Removed);

    let events = database.list_events_after(0).expect("events list reads");
    let worktree_events = events
        .iter()
        .filter(|event| event.entity_id == worktree.id.to_string())
        .collect::<Vec<_>>();
    assert_eq!(worktree_events.len(), 2);
    assert!(worktree_events
        .iter()
        .all(|event| !event.payload.to_string().contains(secret_path)));
    let cleanup_event = worktree_events
        .iter()
        .find(|event| event.name == "worktree.status_changed")
        .expect("cleanup event exists");
    assert_eq!(cleanup_event.payload["status"], "removed");

    let page = database.event_page(0).expect("event page reads");
    assert!(!page.snapshot_required);
    assert!(page
        .events
        .iter()
        .any(|event| event.name == "worktree.status_changed"));
    let after_cleanup = database
        .event_page(cleanup_event.sequence)
        .expect("reconnect page reads");
    assert!(after_cleanup.events.is_empty());
    assert_eq!(after_cleanup.last_event_seq, cleanup_event.sequence);
}

#[test]
fn recovers_unsettled_runs_tasks_and_worktrees_idempotently() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project(
            "recovery-project".to_string(),
            "/tmp/recovery-project".to_string(),
        )
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            "recovery-worker".to_string(),
            "worker".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("bot creates");

    let cases = [
        ("starting", RunStatus::Starting, TaskStatus::Dispatching),
        ("running", RunStatus::Running, TaskStatus::Running),
        ("waiting", RunStatus::WaitingUser, TaskStatus::WaitingUser),
        (
            "cancel-requested",
            RunStatus::CancelRequested,
            TaskStatus::CancelRequested,
        ),
    ];
    let mut expected = Vec::new();
    for (name, target_run_status, target_task_status) in cases {
        let task = database
            .create_task(
                project.id,
                format!("{name} task"),
                String::new(),
                Some(bot.id),
            )
            .expect("task creates");
        let ready = database
            .transition_task(task.id, task.version, TaskStatus::Ready)
            .expect("task becomes ready");
        let path = format!("/tmp/recovery-worktrees/{name}");
        let worktree = database
            .create_worktree_record(
                project.id,
                Some(task.id),
                path.clone(),
                format!("agentd/{name}"),
                agentd_domain::WorktreeStatus::Active,
            )
            .expect("worktree creates");
        let (mut task, mut run) = database
            .dispatch_task(project.id, task.id, bot.id, Some(path.clone()))
            .expect("task dispatches");
        assert_eq!(task.version, ready.version + 1);
        run = database
            .update_run(run.id, run.version, RunStatus::Starting, None)
            .expect("run starts");
        if target_run_status != RunStatus::Starting {
            run = database
                .update_run(
                    run.id,
                    run.version,
                    RunStatus::Running,
                    Some(Uuid::new_v4()),
                )
                .expect("run becomes active");
            task = database
                .transition_task(task.id, task.version, TaskStatus::Running)
                .expect("task becomes active");
            if target_run_status == RunStatus::WaitingUser {
                run = database
                    .update_run(run.id, run.version, RunStatus::WaitingUser, run.process_id)
                    .expect("run waits for user");
                task = database
                    .transition_task(task.id, task.version, TaskStatus::WaitingUser)
                    .expect("task waits for user");
            } else if target_run_status == RunStatus::CancelRequested {
                run = database
                    .update_run(
                        run.id,
                        run.version,
                        RunStatus::CancelRequested,
                        run.process_id,
                    )
                    .expect("run cancellation requests");
                task = database
                    .transition_task(task.id, task.version, TaskStatus::CancelRequested)
                    .expect("task cancellation requests");
            }
        }
        assert_eq!(run.status, target_run_status);
        assert_eq!(task.status, target_task_status);
        assert_eq!(worktree.status, agentd_domain::WorktreeStatus::Active);
        expected.push((run.id, task.id, worktree.id, path, target_run_status));
    }

    let event_count_before = database.list_events_after(0).expect("events list").len();
    assert_eq!(database.recover_unsettled_runs().expect("runs recover"), 4);

    for (run_id, task_id, worktree_id, path, original_run_status) in &expected {
        let run = database.get_run(*run_id).expect("recovered run loads");
        let expected_run_status = if *original_run_status == RunStatus::CancelRequested {
            RunStatus::Cancelled
        } else {
            RunStatus::Failed
        };
        assert_eq!(run.status, expected_run_status);
        assert!(run.process_id.is_none());
        let expected_run_version = match *original_run_status {
            RunStatus::Starting => 3,
            RunStatus::Running => 4,
            RunStatus::WaitingUser | RunStatus::CancelRequested => 5,
            _ => unreachable!("only unsettled statuses are seeded"),
        };
        assert_eq!(run.version, expected_run_version);

        let task = database.get_task(*task_id).expect("recovered task loads");
        let expected_task_status = match *original_run_status {
            RunStatus::WaitingUser | RunStatus::CancelRequested => TaskStatus::Cancelled,
            _ => TaskStatus::Failed,
        };
        assert_eq!(task.status, expected_task_status);
        assert!(task.version >= 4);

        let worktree = database
            .get_worktree(*worktree_id)
            .expect("recovered worktree loads");
        assert_eq!(worktree.status, agentd_domain::WorktreeStatus::Retained);
        assert_eq!(worktree.version, 2);

        let recovery_events = database
            .list_events_after(0)
            .expect("events list")
            .into_iter()
            .filter(|event| {
                event.payload["reason"] == "host_restarted"
                    && (event.entity_id == run_id.to_string()
                        || event.entity_id == task_id.to_string()
                        || event.entity_id == worktree_id.to_string())
            })
            .collect::<Vec<_>>();
        assert_eq!(recovery_events.len(), 3);
        assert!(recovery_events
            .iter()
            .all(|event| !event.payload.to_string().contains(path)));
    }

    let event_count_after = database.list_events_after(0).expect("events list").len();
    assert_eq!(event_count_after, event_count_before + 12);
    assert_eq!(
        database
            .recover_unsettled_runs()
            .expect("recovery is idempotent"),
        0
    );
    assert_eq!(
        database.list_events_after(0).expect("events list").len(),
        event_count_after
    );
}

#[test]
fn bot_soul_and_memory_updates_are_versioned_and_events_are_redacted() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project("memory".to_string(), "/tmp/memory".to_string())
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            "system".to_string(),
        )
        .expect("bot creates");

    let bot = database
        .update_bot_soul(bot.id, bot.version, "secret soul".to_string())
        .expect("soul updates");
    assert_eq!(bot.soul_markdown, "secret soul");
    assert_eq!(bot.version, 2);
    let conflict = database
        .update_bot_memory(bot.id, 1, "stale memory".to_string())
        .expect_err("stale memory update conflicts");
    assert!(matches!(conflict, StorageError::VersionConflict { .. }));

    let bot = database
        .update_bot_memory(bot.id, bot.version, "private memory".to_string())
        .expect("memory updates");
    let bot = database
        .append_bot_memory_fact(bot.id, bot.version, "decided to ship".to_string())
        .expect("fact appends");
    assert!(bot.memory_markdown.contains("decided to ship"));
    let events = database.list_events_after(0).expect("events list");
    let updates = events
        .iter()
        .filter(|event| event.name == "bot.soul_updated" || event.name == "bot.memory_updated")
        .collect::<Vec<_>>();
    assert_eq!(updates.len(), 3);
    assert!(updates
        .iter()
        .all(|event| !event.payload.to_string().contains("private memory")));
    assert!(updates
        .iter()
        .all(|event| !event.payload.to_string().contains("decided to ship")));
}

#[test]
fn bot_memory_notes_are_isolated_versioned_and_searchable() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project("memory".to_string(), "/tmp/memory".to_string())
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("bot creates");
    let other_bot = database
        .create_bot(
            project.id,
            "other".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("other bot creates");

    let note = database
        .upsert_bot_memory_note(
            bot.id,
            "Architecture",
            "Use SQLite for durable state\nThe decision is final".to_string(),
            None,
        )
        .expect("note creates");
    assert_eq!(note.topic, "architecture");
    assert_eq!(note.version, 1);
    let note = database
        .upsert_bot_memory_note(
            bot.id,
            "architecture",
            "Use SQLite for durable state\nThe decision is final".to_string(),
            Some(note.version),
        )
        .expect("note updates");
    assert_eq!(note.version, 2);
    let conflict = database
        .upsert_bot_memory_note(bot.id, "architecture", "stale".to_string(), Some(1))
        .expect_err("stale note update conflicts");
    assert!(matches!(conflict, StorageError::VersionConflict { .. }));

    database
        .update_bot_memory(
            bot.id,
            bot.version,
            "# Memory\n\n- SQLite decision\n- Keep the architecture small".to_string(),
        )
        .expect("main memory updates");
    let hits = database
        .search_bot_memory(bot.id, "sqlite", 50)
        .expect("memory search works");
    assert_eq!(hits.len(), 2);
    assert!(hits.iter().any(|hit| matches!(
        &hit.source,
        agentd_domain::BotMemorySearchSource::MainMemory
    )));
    assert!(hits.iter().any(|hit| matches!(
        &hit.source,
        agentd_domain::BotMemorySearchSource::Note { topic } if topic == "architecture"
    )));
    assert!(hits.iter().all(|hit| hit.snippet.len() <= 256));

    database
        .upsert_bot_memory_note(
            other_bot.id,
            "architecture",
            "sqlite other bot".to_string(),
            None,
        )
        .expect("other note creates");
    assert_eq!(
        database
            .search_bot_memory(bot.id, "other bot", 50)
            .expect("isolated search works")
            .len(),
        0
    );
    database
        .delete_bot_memory_note(bot.id, "architecture", note.version)
        .expect("note deletes");
    assert!(matches!(
        database.get_bot_memory_note(bot.id, "architecture"),
        Err(StorageError::NotFound { .. })
    ));
}

#[test]
fn old_bots_schema_migrates_profile_columns() {
    let path = std::env::temp_dir().join(format!("agentd-old-bots-{}.db", Uuid::new_v4()));
    {
        let connection = Connection::open(&path).expect("old database opens");
        connection
            .execute_batch(
                "CREATE TABLE projects (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, root_path TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1);\
                 CREATE TABLE bots (id TEXT PRIMARY KEY NOT NULL, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE, name TEXT NOT NULL, role TEXT NOT NULL, agent_kind TEXT NOT NULL, system_prompt TEXT NOT NULL DEFAULT '', created_at TEXT NOT NULL, updated_at TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1);",
            )
            .expect("old schema creates");
    }
    let database = Database::open(&path).expect("old schema migrates");
    let connection = database.lock();
    let mut statement = connection
        .prepare("PRAGMA table_info(bots)")
        .expect("table info loads");
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))
        .expect("columns query");
    let columns = columns
        .collect::<Result<Vec<_>, _>>()
        .expect("columns collect");
    drop(statement);
    drop(connection);
    assert!(columns.iter().any(|column| column == "soul_markdown"));
    assert!(columns.iter().any(|column| column == "memory_markdown"));
    assert!(database
        .lock()
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'bot_memory_notes'",
            [],
            |row| row.get::<_, String>(0),
        )
        .is_ok());
    drop(database);
    std::fs::remove_file(path).expect("old database removes");
}

#[test]
fn persists_merge_policies_with_optimistic_versions_and_events() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project("policy".to_string(), "/tmp/policy".to_string())
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "worker".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("bot creates");
    let task = database
        .create_task(project.id, "task".to_string(), String::new(), Some(bot.id))
        .expect("task creates");
    assert_eq!(project.merge_policy, agentd_domain::MergePolicy::Manual);
    assert_eq!(task.merge_policy_override, None);

    let project = database
        .update_project_merge_policy(
            project.id,
            project.version,
            agentd_domain::MergePolicy::AutoAfterTests,
        )
        .expect("project policy updates");
    let task = database
        .update_task_merge_policy(
            task.id,
            task.version,
            Some(agentd_domain::MergePolicy::AutoAfterReview),
        )
        .expect("task policy updates");
    assert_eq!(
        project.merge_policy,
        agentd_domain::MergePolicy::AutoAfterTests
    );
    assert_eq!(
        task.merge_policy_override,
        Some(agentd_domain::MergePolicy::AutoAfterReview)
    );
    assert!(matches!(
        database.update_project_merge_policy(
            project.id,
            project.version - 1,
            agentd_domain::MergePolicy::Manual,
        ),
        Err(StorageError::VersionConflict { .. })
    ));
    let events = database.list_events_after(0).expect("events list");
    assert!(events
        .iter()
        .any(|event| event.name == "project.policy_updated"));
    assert!(events
        .iter()
        .any(|event| event.name == "task.policy_updated"));
}

#[test]
fn old_project_and_task_schema_migrates_policy_columns() {
    let path = std::env::temp_dir().join(format!("agentd-old-policy-{}.db", Uuid::new_v4()));
    {
        let connection = Connection::open(&path).expect("old database opens");
        connection
            .execute_batch(
                "CREATE TABLE projects (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, root_path TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1);\
                 CREATE TABLE tasks (id TEXT PRIMARY KEY NOT NULL, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE, title TEXT NOT NULL, description TEXT NOT NULL DEFAULT '', status TEXT NOT NULL, delivery_status TEXT NOT NULL, assignee_bot_id TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1);",
            )
            .expect("old schema creates");
    }
    let database = Database::open(&path).expect("old schema migrates");
    let connection = database.lock();
    for table in ["projects", "tasks"] {
        let mut statement = connection
            .prepare(&format!("PRAGMA table_info({table})"))
            .expect("table info loads");
        let columns = statement
            .query_map([], |row| row.get::<_, String>(1))
            .expect("columns query")
            .collect::<Result<Vec<_>, _>>()
            .expect("columns collect");
        assert!(columns.iter().any(|column| {
            column
                == if table == "projects" {
                    "merge_policy"
                } else {
                    "merge_policy_override"
                }
        }));
    }
    drop(connection);
    drop(database);
    std::fs::remove_file(path).expect("old database removes");
}

#[test]
fn memory_proposals_schema_is_migrated() {
    let db = Database::open_in_memory().expect("database opens");
    let connection = db.lock();
    let exists: i64 = connection
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='memory_proposals'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(exists, 1);
}

#[test]
fn memory_proposal_duplicate_same_scope_contract() {
    let db = Database::open_in_memory().unwrap();
    let project = db.create_project("p".into(), "/tmp/p".into()).unwrap();
    let bot = db
        .create_bot(
            project.id,
            "b".into(),
            "worker".into(),
            agentd_domain::AgentKind::Codex,
            "".into(),
        )
        .unwrap();
    let input = MemoryProposalInput {
        id: uuid::Uuid::new_v4(),
        host_id: None,
        project_id: project.id,
        task_id: None,
        run_id: None,
        bot_id: bot.id,
        summary: "secret /tmp/private\u{0007}".into(),
        content: "fact secret /tmp/private\u{0007}".into(),
        source_start: None,
        source_end: None,
        source_marker: Some("m".into()),
        request_id: "req".into(),
    };
    let a = db.create_memory_proposal(input.clone()).unwrap();
    let b = db
        .create_memory_proposal(MemoryProposalInput {
            id: uuid::Uuid::new_v4(),
            ..input
        })
        .unwrap();
    assert_eq!(a.id, b.id);
}
#[test]
fn memory_proposal_duplicate_mismatched_scope_contract() {
    let db = Database::open_in_memory().unwrap();
    let p = db.create_project("p".into(), "/tmp/p".into()).unwrap();
    let q = db.create_project("q".into(), "/tmp/q".into()).unwrap();
    let b = db
        .create_bot(
            p.id,
            "b".into(),
            "worker".into(),
            agentd_domain::AgentKind::Codex,
            "".into(),
        )
        .unwrap();
    let x = MemoryProposalInput {
        id: uuid::Uuid::new_v4(),
        host_id: None,
        project_id: p.id,
        task_id: None,
        run_id: None,
        bot_id: b.id,
        summary: "s".into(),
        content: "c".into(),
        source_start: None,
        source_end: None,
        source_marker: None,
        request_id: "r".into(),
    };
    db.create_memory_proposal(x.clone()).unwrap();
    let y = MemoryProposalInput {
        id: uuid::Uuid::new_v4(),
        project_id: q.id,
        ..x
    };
    assert!(matches!(
        db.create_memory_proposal(y),
        Err(StorageError::MemoryProposalRequestConflict { .. })
    ));
}
#[test]
fn memory_proposal_acceptance_provenance_contract() {
    let db = Database::open_in_memory().unwrap();
    let p = db.create_project("p".into(), "/tmp/p".into()).unwrap();
    let b = db
        .create_bot(
            p.id,
            "b".into(),
            "worker".into(),
            agentd_domain::AgentKind::Codex,
            "".into(),
        )
        .unwrap();
    let x = MemoryProposalInput {
        id: uuid::Uuid::new_v4(),
        host_id: None,
        project_id: p.id,
        task_id: None,
        run_id: None,
        bot_id: b.id,
        summary: "s".into(),
        content: "fact".into(),
        source_start: None,
        source_end: None,
        source_marker: None,
        request_id: "r2".into(),
    };
    let a = db.create_memory_proposal(x).unwrap();
    db.transition_memory_proposal_with_request_id(a.id, 1, MemoryProposalState::Accepted, "r2")
        .unwrap();
    let after = db.get_bot(b.id).unwrap();
    let memory = after.memory_markdown.clone();
    let retried = db
        .transition_memory_proposal_with_request_id(a.id, 1, MemoryProposalState::Accepted, "r2")
        .unwrap();
    assert_eq!(retried.version, 2);
    assert_eq!(db.get_bot(b.id).unwrap().memory_markdown, memory);
    assert!(memory.contains("fact"));
    for event in db.list_events_after(0).unwrap() {
        if event.name.starts_with("memory_proposal.") || event.name == "bot.memory_updated" {
            let payload = event.payload.to_string();
            assert!(!payload.contains("secret"));
            assert!(!payload.contains("/tmp/private"));
            assert!(!payload.chars().any(char::is_control));
        }
    }
}
#[test]
fn memory_proposal_expected_version_and_redaction_contract() {
    let db = Database::open_in_memory().unwrap();
    let p = db.create_project("p".into(), "/tmp/p".into()).unwrap();
    let b = db
        .create_bot(
            p.id,
            "b".into(),
            "worker".into(),
            agentd_domain::AgentKind::Codex,
            "".into(),
        )
        .unwrap();
    let x = MemoryProposalInput {
        id: uuid::Uuid::new_v4(),
        host_id: None,
        project_id: p.id,
        task_id: None,
        run_id: None,
        bot_id: b.id,
        summary: "s".into(),
        content: "fact".into(),
        source_start: None,
        source_end: None,
        source_marker: None,
        request_id: "r3".into(),
    };
    let a = db.create_memory_proposal(x).unwrap();
    assert!(matches!(
        db.transition_memory_proposal(a.id, 2, MemoryProposalState::Accepted),
        Err(StorageError::VersionConflict { .. })
    ));
}

fn memory_proposal_test_input(
    project_id: ProjectId,
    bot_id: BotId,
    request_id: &str,
) -> MemoryProposalInput {
    MemoryProposalInput {
        id: Uuid::new_v4(),
        host_id: None,
        project_id,
        task_id: None,
        run_id: None,
        bot_id,
        summary: "summary".into(),
        content: "fact".into(),
        source_start: None,
        source_end: None,
        source_marker: None,
        request_id: request_id.into(),
    }
}

#[test]
fn memory_proposal_assigns_non_empty_local_host_and_requires_host_scope() {
    let db = Database::open_in_memory().unwrap();
    let project = db.create_project("p".into(), "/tmp/p".into()).unwrap();
    let bot = db
        .create_bot(
            project.id,
            "b".into(),
            "worker".into(),
            AgentKind::Codex,
            String::new(),
        )
        .unwrap();
    let local_host = db.host().unwrap().id;
    let proposal = db
        .create_memory_proposal(memory_proposal_test_input(project.id, bot.id, "host-1"))
        .unwrap();
    assert_eq!(proposal.host_id, Some(local_host));

    let other_host = Uuid::new_v4();
    {
        let connection = db.lock();
        connection
            .execute(
                "INSERT INTO host_meta (id,name,platform,hostname,created_at,updated_at,version) VALUES (?1,'other','test','other','2020-01-01T00:00:00Z','2020-01-01T00:00:00Z',1)",
                [other_host.to_string()],
            )
            .unwrap();
    }
    let mut cross_host = memory_proposal_test_input(project.id, bot.id, "host-2");
    cross_host.host_id = Some(other_host);
    let error = db.create_memory_proposal(cross_host).unwrap_err();
    match error {
        StorageError::InvalidIdentifier(message) => {
            assert_eq!(message, "memory proposal host scope mismatch");
            assert!(!message.contains(&other_host.to_string()));
        }
        other => panic!("unexpected error: {other:?}"),
    }
    let missing_host = memory_proposal_test_input(project.id, bot.id, "host-3");
    assert!(matches!(
        db.create_memory_proposal(missing_host),
        Err(StorageError::InvalidIdentifier(message))
            if message == "memory proposal host is unavailable"
    ));

    {
        let connection = db.lock();
        connection
            .execute(
                "UPDATE memory_proposals SET host_id = ?1 WHERE id = ?2",
                params![other_host.to_string(), proposal.id.to_string()],
            )
            .unwrap();
    }
    for result in [
        db.get_memory_proposal(proposal.id).map(|_| ()),
        db.transition_memory_proposal(proposal.id, 1, MemoryProposalState::Rejected)
            .map(|_| ()),
        db.transition_memory_proposal_with_request_id(
            proposal.id,
            1,
            MemoryProposalState::Rejected,
            "host-1",
        )
        .map(|_| ()),
    ] {
        assert!(matches!(
            result,
            Err(StorageError::InvalidIdentifier(message))
                if message == "memory proposal host scope mismatch"
        ));
    }
}

#[test]
fn memory_proposal_rejects_cross_project_task_bot_and_run_scope() {
    let db = Database::open_in_memory().unwrap();
    let project = db.create_project("p".into(), "/tmp/p".into()).unwrap();
    let other_project = db.create_project("q".into(), "/tmp/q".into()).unwrap();
    let bot = db
        .create_bot(
            project.id,
            "b".into(),
            "worker".into(),
            AgentKind::Codex,
            String::new(),
        )
        .unwrap();
    let other_bot = db
        .create_bot(
            other_project.id,
            "q-b".into(),
            "worker".into(),
            AgentKind::Codex,
            String::new(),
        )
        .unwrap();
    let task = db
        .create_task(project.id, "task".into(), String::new(), Some(bot.id))
        .unwrap();
    let other_task = db
        .create_task(
            other_project.id,
            "other task".into(),
            String::new(),
            Some(other_bot.id),
        )
        .unwrap();
    let other_run = db
        .create_run(other_project.id, other_task.id, other_bot.id, None)
        .unwrap();

    let mut wrong_bot = memory_proposal_test_input(project.id, other_bot.id, "scope-bot");
    assert!(matches!(
        db.create_memory_proposal(wrong_bot.clone()),
        Err(StorageError::InvalidIdentifier(message))
            if message == "memory proposal scope mismatch"
    ));
    wrong_bot.bot_id = bot.id;
    wrong_bot.task_id = Some(other_task.id);
    wrong_bot.request_id = "scope-task".into();
    assert!(matches!(
        db.create_memory_proposal(wrong_bot.clone()),
        Err(StorageError::InvalidIdentifier(message))
            if message == "memory proposal scope mismatch"
    ));
    wrong_bot.task_id = Some(task.id);
    wrong_bot.run_id = Some(other_run.id);
    wrong_bot.request_id = "scope-run".into();
    assert!(matches!(
        db.create_memory_proposal(wrong_bot),
        Err(StorageError::InvalidIdentifier(message))
            if message == "memory proposal scope mismatch"
    ));
}

#[test]
fn memory_proposal_acceptance_records_host_and_run_provenance() {
    let db = Database::open_in_memory().unwrap();
    let project = db.create_project("p".into(), "/tmp/p".into()).unwrap();
    let bot = db
        .create_bot(
            project.id,
            "b".into(),
            "worker".into(),
            AgentKind::Codex,
            String::new(),
        )
        .unwrap();
    let task = db
        .create_task(project.id, "task".into(), String::new(), Some(bot.id))
        .unwrap();
    let run = db.create_run(project.id, task.id, bot.id, None).unwrap();
    let mut input = memory_proposal_test_input(project.id, bot.id, "provenance");
    input.task_id = Some(task.id);
    input.run_id = Some(run.id);
    let proposal = db.create_memory_proposal(input).unwrap();
    db.transition_memory_proposal(proposal.id, 1, MemoryProposalState::Accepted)
        .unwrap();
    let host_id = db.host().unwrap().id;
    let events = db.list_events_after(0).unwrap();
    let memory_event = events
        .iter()
        .find(|event| event.name == "bot.memory_updated")
        .unwrap();
    assert_eq!(memory_event.payload["host_id"], serde_json::json!(host_id));
    assert_eq!(
        memory_event.payload["provenance_run_id"],
        serde_json::json!(run.id)
    );
}

#[test]
fn memory_proposal_duplicate_request_id_includes_host_scope() {
    let db = Database::open_in_memory().unwrap();
    let project = db.create_project("p".into(), "/tmp/p".into()).unwrap();
    let other_project = db.create_project("q".into(), "/tmp/q".into()).unwrap();
    let bot = db
        .create_bot(
            project.id,
            "b".into(),
            "worker".into(),
            AgentKind::Codex,
            String::new(),
        )
        .unwrap();
    let other_bot = db
        .create_bot(
            other_project.id,
            "q-b".into(),
            "worker".into(),
            AgentKind::Codex,
            String::new(),
        )
        .unwrap();
    let first = db
        .create_memory_proposal(memory_proposal_test_input(project.id, bot.id, "dup-host"))
        .unwrap();
    let duplicate = db
        .create_memory_proposal(memory_proposal_test_input(project.id, bot.id, "dup-host"))
        .unwrap();
    assert_eq!(first.id, duplicate.id);
    let mismatch = memory_proposal_test_input(other_project.id, other_bot.id, "dup-host");
    assert!(matches!(
        db.create_memory_proposal(mismatch),
        Err(StorageError::MemoryProposalRequestConflict { .. })
    ));
}

#[test]
fn memory_proposal_transition_request_id_preserves_version_conflict() {
    let db = Database::open_in_memory().unwrap();
    let project = db.create_project("p".into(), "/tmp/p".into()).unwrap();
    let bot = db
        .create_bot(
            project.id,
            "b".into(),
            "worker".into(),
            AgentKind::Codex,
            String::new(),
        )
        .unwrap();
    let proposal = db
        .create_memory_proposal(memory_proposal_test_input(
            project.id,
            bot.id,
            "version-request",
        ))
        .unwrap();
    assert!(matches!(
        db.transition_memory_proposal_with_request_id(
            proposal.id,
            2,
            MemoryProposalState::Accepted,
            &Uuid::new_v4().to_string(),
        ),
        Err(StorageError::VersionConflict {
            expected: 2,
            actual: 1,
            ..
        })
    ));
}

#[test]
fn old_memory_proposal_migration_backfills_host_without_losing_data() {
    let path = std::env::temp_dir().join(format!("agentd-old-memory-{}.db", Uuid::new_v4()));
    let host_id = Uuid::new_v4();
    let project_id = Uuid::new_v4();
    let bot_id = Uuid::new_v4();
    let proposal_id = Uuid::new_v4();
    {
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "PRAGMA foreign_keys = ON;
                 CREATE TABLE projects (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, root_path TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1);
                 CREATE TABLE host_meta (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, platform TEXT NOT NULL, hostname TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1);
                 CREATE TABLE bots (id TEXT PRIMARY KEY NOT NULL, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE, name TEXT NOT NULL, role TEXT NOT NULL, agent_kind TEXT NOT NULL, system_prompt TEXT NOT NULL DEFAULT '', created_at TEXT NOT NULL, updated_at TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1);
                 CREATE TABLE tasks (id TEXT PRIMARY KEY NOT NULL, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE, title TEXT NOT NULL, description TEXT NOT NULL DEFAULT '', status TEXT NOT NULL, delivery_status TEXT NOT NULL, assignee_bot_id TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1);
                 CREATE TABLE bot_runs (id TEXT PRIMARY KEY NOT NULL, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE, task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE, bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE RESTRICT, agent_kind TEXT NOT NULL, worktree_path TEXT, process_id TEXT, status TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1);
                 CREATE TABLE memory_proposals (id TEXT PRIMARY KEY NOT NULL, host_id TEXT, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE, task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL, run_id TEXT REFERENCES bot_runs(id) ON DELETE SET NULL, bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE, summary TEXT NOT NULL, content TEXT NOT NULL, source_start INTEGER, source_end INTEGER, source_marker TEXT, content_hash TEXT NOT NULL, state TEXT NOT NULL, request_id TEXT NOT NULL UNIQUE, version INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
                 CREATE TABLE events (sequence INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, name TEXT NOT NULL, entity_kind TEXT NOT NULL, entity_id TEXT NOT NULL, payload TEXT NOT NULL, occurred_at TEXT NOT NULL);",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO host_meta VALUES (?1,'host','linux','host','2020-01-01T00:00:00Z','2020-01-01T00:00:00Z',1)",
                [host_id.to_string()],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO projects VALUES (?1,'project','/tmp/project','2020-01-01T00:00:00Z','2020-01-01T00:00:00Z',1)",
                [project_id.to_string()],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO bots VALUES (?1,?2,'bot','worker','codex','','2020-01-01T00:00:00Z','2020-01-01T00:00:00Z',1)",
                params![bot_id.to_string(), project_id.to_string()],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO memory_proposals VALUES (?1,NULL,?2,NULL,NULL,?3,'summary','legacy fact',NULL,NULL,NULL,'hash','suggested','legacy-request',1,'2020-01-01T00:00:00Z','2020-01-01T00:00:00Z')",
                params![proposal_id.to_string(), project_id.to_string(), bot_id.to_string()],
            )
            .unwrap();
    }
    let db = Database::open(&path).unwrap();
    let proposal = db.get_memory_proposal(proposal_id).unwrap();
    assert_eq!(proposal.host_id, Some(host_id));
    assert_eq!(proposal.content, "legacy fact");
    let connection = db.lock();
    let host_not_null: i64 = connection
        .query_row(
            "SELECT \"notnull\" FROM pragma_table_info('memory_proposals') WHERE name='host_id'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(host_not_null, 1);
    drop(connection);
    drop(db);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn old_empty_memory_proposal_table_without_host_id_migrates_without_fabricating_host() {
    let path = std::env::temp_dir().join(format!("agentd-empty-memory-{}.db", Uuid::new_v4()));
    {
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE projects (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, root_path TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1);
                 CREATE TABLE memory_proposals (id TEXT PRIMARY KEY NOT NULL, project_id TEXT NOT NULL, task_id TEXT, run_id TEXT, bot_id TEXT NOT NULL, summary TEXT NOT NULL, content TEXT NOT NULL, source_start INTEGER, source_end INTEGER, source_marker TEXT, content_hash TEXT NOT NULL, state TEXT NOT NULL, request_id TEXT NOT NULL UNIQUE, version INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
                 CREATE TABLE events (sequence INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, name TEXT NOT NULL, entity_kind TEXT NOT NULL, entity_id TEXT NOT NULL, payload TEXT NOT NULL, occurred_at TEXT NOT NULL);",
            )
            .unwrap();
    }
    let db = Database::open(&path).unwrap();
    let connection = db.lock();
    let proposal_count: i64 = connection
        .query_row("SELECT count(*) FROM memory_proposals", [], |row| {
            row.get(0)
        })
        .unwrap();
    let host_not_null: i64 = connection
        .query_row(
            "SELECT \"notnull\" FROM pragma_table_info('memory_proposals') WHERE name='host_id'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(proposal_count, 0);
    assert_eq!(host_not_null, 1);
    drop(connection);
    drop(db);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn old_memory_proposal_migration_fails_without_unambiguous_host_and_preserves_row() {
    let path = std::env::temp_dir().join(format!("agentd-old-memory-fail-{}.db", Uuid::new_v4()));
    let project_id = Uuid::new_v4();
    let bot_id = Uuid::new_v4();
    let proposal_id = Uuid::new_v4();
    {
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE projects (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, root_path TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1);
                 CREATE TABLE host_meta (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, platform TEXT NOT NULL, hostname TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1);
                 CREATE TABLE bots (id TEXT PRIMARY KEY NOT NULL, project_id TEXT NOT NULL, name TEXT NOT NULL, role TEXT NOT NULL, agent_kind TEXT NOT NULL, system_prompt TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1);
                 CREATE TABLE memory_proposals (id TEXT PRIMARY KEY NOT NULL, host_id TEXT, project_id TEXT NOT NULL, task_id TEXT, run_id TEXT, bot_id TEXT NOT NULL, summary TEXT NOT NULL, content TEXT NOT NULL, source_start INTEGER, source_end INTEGER, source_marker TEXT, content_hash TEXT NOT NULL, state TEXT NOT NULL, request_id TEXT NOT NULL UNIQUE, version INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
                 CREATE TABLE events (sequence INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, name TEXT NOT NULL, entity_kind TEXT NOT NULL, entity_id TEXT NOT NULL, payload TEXT NOT NULL, occurred_at TEXT NOT NULL);",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO host_meta VALUES (?1,'host-a','linux','a','2020-01-01T00:00:00Z','2020-01-01T00:00:00Z',1), (?2,'host-b','linux','b','2020-01-01T00:00:00Z','2020-01-01T00:00:00Z',1)",
                params![Uuid::new_v4().to_string(), Uuid::new_v4().to_string()],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO memory_proposals VALUES (?1,NULL,?2,NULL,NULL,?3,'summary','legacy fact',NULL,NULL,NULL,'hash','suggested','legacy-request',1,'2020-01-01T00:00:00Z','2020-01-01T00:00:00Z')",
                params![proposal_id.to_string(), project_id.to_string(), bot_id.to_string()],
            )
            .unwrap();
    }
    let error = match Database::open(&path) {
        Ok(_) => panic!("migration unexpectedly succeeded"),
        Err(error) => error,
    };
    match error {
        StorageError::InvalidIdentifier(message) => {
            assert_eq!(
                message,
                "memory proposal host migration requires an unambiguous host"
            );
            assert!(!message.contains(&proposal_id.to_string()));
        }
        other => panic!("unexpected error: {other:?}"),
    }
    let connection = Connection::open(&path).unwrap();
    let (host_id, content): (Option<String>, String) = connection
        .query_row(
            "SELECT host_id,content FROM memory_proposals WHERE id=?1",
            [proposal_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert!(host_id.is_none());
    assert_eq!(content, "legacy fact");
    drop(connection);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn old_memory_proposal_migration_rolls_back_copy_failure() {
    let path =
        std::env::temp_dir().join(format!("agentd-old-memory-rollback-{}.db", Uuid::new_v4()));
    let host_id = Uuid::new_v4();
    let proposal_id = Uuid::new_v4();
    let missing_project_id = Uuid::new_v4();
    let missing_bot_id = Uuid::new_v4();
    {
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE projects (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, root_path TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1);
                 CREATE TABLE host_meta (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, platform TEXT NOT NULL, hostname TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1);
                 CREATE TABLE bots (id TEXT PRIMARY KEY NOT NULL, project_id TEXT NOT NULL, name TEXT NOT NULL, role TEXT NOT NULL, agent_kind TEXT NOT NULL, system_prompt TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1);
                 CREATE TABLE memory_proposals (id TEXT PRIMARY KEY NOT NULL, host_id TEXT, project_id TEXT NOT NULL, task_id TEXT, run_id TEXT, bot_id TEXT NOT NULL, summary TEXT NOT NULL, content TEXT NOT NULL, source_start INTEGER, source_end INTEGER, source_marker TEXT, content_hash TEXT NOT NULL, state TEXT NOT NULL, request_id TEXT NOT NULL UNIQUE, version INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
                 CREATE TABLE events (sequence INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, name TEXT NOT NULL, entity_kind TEXT NOT NULL, entity_id TEXT NOT NULL, payload TEXT NOT NULL, occurred_at TEXT NOT NULL);",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO host_meta VALUES (?1,'host','linux','host','2020-01-01T00:00:00Z','2020-01-01T00:00:00Z',1)",
                [host_id.to_string()],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO memory_proposals VALUES (?1,NULL,?2,NULL,NULL,?3,'summary','legacy fact',NULL,NULL,NULL,'hash','suggested','legacy-request',1,'2020-01-01T00:00:00Z','2020-01-01T00:00:00Z')",
                params![proposal_id.to_string(), missing_project_id.to_string(), missing_bot_id.to_string()],
            )
            .unwrap();
    }
    assert!(matches!(
        Database::open(&path),
        Err(StorageError::Database(_))
    ));
    let connection = Connection::open(&path).unwrap();
    let (host_id, content): (Option<String>, String) = connection
        .query_row(
            "SELECT host_id,content FROM memory_proposals WHERE id=?1",
            [proposal_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert!(host_id.is_none());
    assert_eq!(content, "legacy fact");
    drop(connection);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn memory_proposal_acceptance_rolls_back_memory_and_state_on_failure() {
    let db = Database::open_in_memory().unwrap();
    let project = db.create_project("p".into(), "/tmp/p".into()).unwrap();
    let bot = db
        .create_bot(
            project.id,
            "b".into(),
            "worker".into(),
            AgentKind::Codex,
            String::new(),
        )
        .unwrap();
    let mut input = memory_proposal_test_input(project.id, bot.id, "rollback");
    input.content = "x".repeat(256 * 1024);
    let proposal = db.create_memory_proposal(input).unwrap();
    let before = db.get_bot(bot.id).unwrap();
    assert!(matches!(
        db.transition_memory_proposal(proposal.id, 1, MemoryProposalState::Accepted),
        Err(StorageError::BotMemoryTooLarge { .. })
    ));
    let after = db.get_bot(bot.id).unwrap();
    let unchanged = db.get_memory_proposal(proposal.id).unwrap();
    assert_eq!(after.memory_markdown, before.memory_markdown);
    assert_eq!(after.version, before.version);
    assert_eq!(unchanged.state, MemoryProposalState::Suggested);
    assert_eq!(unchanged.version, 1);
}
