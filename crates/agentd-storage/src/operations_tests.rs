use super::*;
use std::sync::Arc;
use std::thread;
use uuid::Uuid;

#[test]
fn duplicate_request_id_same_scope_returns_original_and_writes_one_event() {
    let database = Database::open_in_memory().expect("database opens");
    let request_id = Uuid::new_v4();
    let first = database
        .create_or_get_operation(
            request_id,
            "run.start",
            serde_json::json!({"run_id": Uuid::new_v4()}),
        )
        .expect("operation creates");
    let event_count = database.list_events_after(0).expect("events list").len();

    let repeated = database
        .create_or_get_operation(
            request_id,
            "run.start",
            serde_json::json!({"different": true}),
        )
        .expect("duplicate operation returns original");

    assert_eq!(repeated, first);
    // Idempotency keys identify the original operation. A changed intent is
    // accepted when kind and scope still match, and the persisted intent stays
    // that of the first request.
    assert_ne!(
        repeated.intent_json,
        serde_json::json!({"different": true}).to_string()
    );
    assert_eq!(
        database.list_events_after(0).expect("events list").len(),
        event_count
    );
    assert_eq!(
        database
            .get_operation_by_request_id(request_id)
            .expect("operation lookup")
            .expect("operation exists"),
        first
    );
}

#[test]
fn duplicate_request_id_rejects_kind_project_and_run_scope_mismatches() {
    let database = Database::open_in_memory().expect("database opens");
    let request_id = Uuid::new_v4();
    database
        .create_or_get_operation_scoped(
            request_id,
            "run.start",
            serde_json::json!({}),
            None,
            None,
            None,
        )
        .expect("operation creates");

    for (kind, project_id, run_id) in [
        ("run.stop", None, None),
        ("run.start", Some(agentd_domain::ProjectId::new_v4()), None),
        ("run.start", None, Some(agentd_domain::RunId::new_v4())),
    ] {
        let error = database
            .create_or_get_operation_scoped(
                request_id,
                kind,
                serde_json::json!({"ignored": true}),
                project_id,
                None,
                run_id,
            )
            .expect_err("scope mismatch is rejected");
        assert!(matches!(
            error,
            StorageError::OperationRequestConflict { .. }
        ));
    }
}

#[test]
fn concurrent_duplicate_creates_are_idempotent() {
    let path = std::env::temp_dir().join(format!("agentd-operations-{}.sqlite3", Uuid::new_v4()));
    let databases = (0..4)
        .map(|_| Arc::new(Database::open(&path).expect("database opens")))
        .collect::<Vec<_>>();
    let request_id = Uuid::new_v4();
    let workers = databases
        .into_iter()
        .map(|database| {
            thread::spawn(move || {
                database
                    .create_or_get_operation(
                        request_id,
                        "worktree.provision",
                        serde_json::json!({"project_id": Uuid::new_v4()}),
                    )
                    .expect("concurrent create succeeds")
            })
        })
        .collect::<Vec<_>>();
    let records = workers
        .into_iter()
        .map(|worker| worker.join().expect("worker joins"))
        .collect::<Vec<_>>();
    assert!(records.windows(2).all(|pair| pair[0] == pair[1]));

    let database = Database::open(&path).expect("database reopens");
    assert_eq!(database.list_events_after(0).expect("events list").len(), 1);
    let _ = std::fs::remove_file(path);
}

#[test]
fn operation_updates_require_the_expected_version() {
    let database = Database::open_in_memory().expect("database opens");
    let operation = database
        .create_or_get_operation(Uuid::new_v4(), "run.start", serde_json::json!({"run": 1}))
        .expect("operation creates");
    let claimed = database
        .claim_operation(operation.id, operation.version)
        .expect("operation claims");
    assert_eq!(claimed.status, OperationStatus::Running);
    assert_eq!(claimed.version, operation.version + 1);

    let stale = database
        .succeed_operation(claimed.id, operation.version, None::<String>)
        .expect_err("stale completion conflicts");
    assert!(matches!(stale, StorageError::VersionConflict { .. }));
    let completed = database
        .succeed_operation(claimed.id, claimed.version, Some("provider-run-1"))
        .expect("operation succeeds");
    assert_eq!(completed.status, OperationStatus::Succeeded);
    assert_eq!(completed.version, claimed.version + 1);
}

#[test]
fn failed_operation_can_be_retried_and_needs_reconcile_is_retryable() {
    let database = Database::open_in_memory().expect("database opens");
    let operation = database
        .create_or_get_operation(Uuid::new_v4(), "git.merge", serde_json::json!({"task": 1}))
        .expect("operation creates");
    let claimed = database
        .claim_operation(operation.id, operation.version)
        .expect("operation claims");
    let failed = database
        .fail_operation(claimed.id, claimed.version, "temporary_io")
        .expect("operation fails");
    assert_eq!(failed.status, OperationStatus::Failed);
    assert_eq!(failed.attempt, 1);

    let retry = database
        .claim_operation(failed.id, failed.version)
        .expect("failed operation retries");
    assert_eq!(retry.status, OperationStatus::Running);
    assert_eq!(retry.attempt, 2);
    let reconcile = database
        .needs_reconcile_operation(retry.id, retry.version, Some("provider_unknown"))
        .expect("operation needs reconciliation");
    assert_eq!(reconcile.status, OperationStatus::NeedsReconcile);
    let retry_again = database
        .claim_operation(reconcile.id, reconcile.version)
        .expect("reconciliation retries");
    assert_eq!(retry_again.attempt, 3);
}

#[test]
fn sensitive_intents_are_rejected_and_diagnostics_stay_out_of_events() {
    let database = Database::open_in_memory().expect("database opens");
    let request_id = Uuid::new_v4();
    let token = "super-secret-token";
    let error = database
        .create_or_get_operation(
            request_id,
            "run.start",
            serde_json::json!({"authorization": token}),
        )
        .expect_err("secret-like field is rejected");
    assert!(!error.to_string().contains(token));
    assert!(database
        .get_operation_by_request_id(request_id)
        .expect("operation lookup")
        .is_none());

    let path = "/private/worktrees/agentd";
    let control = database
        .create_or_get_operation(
            Uuid::new_v4(),
            "run.start",
            serde_json::json!({"path": format!("{path}\n")}),
        )
        .expect_err("control character is rejected");
    assert!(!control.to_string().contains(path));

    let huge = database
        .create_or_get_operation(
            Uuid::new_v4(),
            "run.start",
            serde_json::json!({"body": "x".repeat(MAX_OPERATION_INTENT_BYTES)}),
        )
        .expect_err("oversized intent is rejected");
    assert!(!huge.to_string().contains(&"x".repeat(32)));

    let operation = database
        .create_or_get_operation(Uuid::new_v4(), "run.start", serde_json::json!({"ok": true}))
        .expect("safe operation creates");
    let claimed = database
        .claim_operation(operation.id, operation.version)
        .expect("safe operation claims");
    let completed = database
        .succeed_operation(
            claimed.id,
            claimed.version,
            Some(format!("{path}/external?token={token}")),
        )
        .expect("safe operation succeeds");
    assert_eq!(completed.status, OperationStatus::Succeeded);
    let events = database.list_events_after(0).expect("events list");
    let event_text = events
        .iter()
        .map(|event| event.payload.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(!event_text.contains(path));
    assert!(!event_text.contains(token));
}
