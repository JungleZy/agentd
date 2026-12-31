use super::*;
use agentd_domain::{BotId, Task};
use agentd_execution::OutputStream;
use agentd_storage::{Database, EVENT_REPLAY_WINDOW};
use axum::body::Body;
use axum::http::{Request, StatusCode};
#[cfg(unix)]
use futures_util::SinkExt;
use futures_util::StreamExt;
use tokio::net::TcpListener;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};
use tower::ServiceExt;

fn issue_test_client(database: &Database) -> (Uuid, String) {
    let scopes = [
        "host:read",
        "project:read",
        "project:write",
        "task:write",
        "run:control",
        "terminal:operate",
        "file:read",
        "file:write",
        "host:admin",
    ]
    .into_iter()
    .map(str::to_string)
    .collect::<Vec<_>>();
    let (_, bootstrap_token) = database
        .create_pairing_grant(
            "test-client".to_string(),
            &scopes,
            Utc::now() + ChronoDuration::minutes(5),
        )
        .expect("pairing grant creates");
    let (client, refresh_token) = database
        .exchange_pairing_grant(&bootstrap_token, "test-client", &scopes)
        .expect("pairing exchanges");
    (client.id, refresh_token)
}

fn issue_scoped_test_client(database: &Database, requested_scopes: &[&str]) -> String {
    let scopes = requested_scopes
        .iter()
        .map(|scope| (*scope).to_string())
        .collect::<Vec<_>>();
    let (_, bootstrap_token) = database
        .create_pairing_grant(
            "scoped-test-client".to_string(),
            &scopes,
            Utc::now() + ChronoDuration::minutes(5),
        )
        .expect("scoped pairing grant creates");
    let (_, refresh_token) = database
        .exchange_pairing_grant(&bootstrap_token, "scoped-test-client", &scopes)
        .expect("scoped pairing grant exchanges");
    refresh_token
}

#[test]
fn start_agent_envelope_uses_the_body_request_id_without_duplicate_fields() {
    let request_id = Uuid::new_v4();
    let envelope: StartAgentRunEnvelope = serde_json::from_value(serde_json::json!({
        "request_id": request_id,
        "command_override": "agent",
        "args": ["run"],
    }))
    .expect("start-agent envelope deserializes");
    assert_eq!(envelope.request.request_id, Some(request_id));
    let serialized = serde_json::to_value(&envelope.request).expect("request serializes");
    assert_eq!(serialized["request_id"], request_id.to_string());
}

#[tokio::test]
async fn delivery_and_decision_api_round_trip_with_redaction_and_guards() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("delivery-api".to_string(), "/tmp/delivery-api".to_string())
        .expect("project creates");
    let other_project = database
        .create_project("other-api".to_string(), "/tmp/other-api".to_string())
        .expect("other project creates");
    let message = database
        .create_message(project.id, None, None, None, "delivery body".to_string())
        .expect("message creates");
    let (client_id, token) = issue_test_client(&database);
    let read_only = issue_scoped_test_client(&database, &["project:read"]);
    let app = router(database.clone());
    let request_id = Uuid::new_v4();
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/deliveries", project.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "request_id": request_id,
                        "message_id": message.id,
                    })
                    .to_string(),
                ))
                .expect("delivery request builds"),
        )
        .await
        .expect("delivery response arrives");
    assert_eq!(response.status(), StatusCode::CREATED);
    let delivery_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("delivery body reads"),
    )
    .expect("delivery body parses");
    let delivery_id = delivery_body["delivery"]["id"]
        .as_str()
        .and_then(|value| Uuid::parse_str(value).ok())
        .expect("delivery id returned");
    let second_message = database
        .create_message(
            project.id,
            None,
            None,
            None,
            "second delivery body".to_string(),
        )
        .expect("second message creates");
    let second_delivery = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/deliveries", project.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "request_id": Uuid::new_v4(),
                        "message_id": second_message.id,
                    })
                    .to_string(),
                ))
                .expect("second delivery request builds"),
        )
        .await
        .expect("second delivery response arrives");
    let second_delivery_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(second_delivery.into_body(), usize::MAX)
            .await
            .expect("second delivery body reads"),
    )
    .expect("second delivery body parses");
    let second_delivery_id = second_delivery_body["delivery"]["id"]
        .as_str()
        .and_then(|value| Uuid::parse_str(value).ok())
        .expect("second delivery id returned");
    let transition_request_id = Uuid::new_v4();
    let duplicate = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/deliveries", project.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "request_id": request_id,
                        "message_id": message.id,
                    })
                    .to_string(),
                ))
                .expect("duplicate request builds"),
        )
        .await
        .expect("duplicate response arrives");
    assert_eq!(duplicate.status(), StatusCode::CREATED);
    let transition = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/deliveries/{delivery_id}/transition"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "request_id": transition_request_id,
                        "expected_version": 1,
                        "status": "accepted",
                    })
                    .to_string(),
                ))
                .expect("transition request builds"),
        )
        .await
        .expect("transition response arrives");
    assert_eq!(transition.status(), StatusCode::OK);
    let cross_kind = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/deliveries/{second_delivery_id}/transition"
                ))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "request_id": transition_request_id,
                        "expected_version": 1,
                        "status": "accepted",
                    })
                    .to_string(),
                ))
                .expect("cross-kind request builds"),
        )
        .await
        .expect("cross-kind response arrives");
    assert_eq!(cross_kind.status(), StatusCode::CONFLICT);
    let conflict = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/deliveries/{delivery_id}/transition"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "request_id": Uuid::new_v4(),
                        "expected_version": 1,
                        "status": "running",
                    })
                    .to_string(),
                ))
                .expect("conflict request builds"),
        )
        .await
        .expect("conflict response arrives");
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let cross_project = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/deliveries", other_project.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "request_id": Uuid::new_v4(),
                        "message_id": message.id,
                    })
                    .to_string(),
                ))
                .expect("cross-project request builds"),
        )
        .await
        .expect("cross-project response arrives");
    assert_eq!(cross_project.status(), StatusCode::BAD_REQUEST);
    let denied = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/deliveries", project.id))
                .header("authorization", format!("Bearer {read_only}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "request_id": Uuid::new_v4(),
                        "message_id": message.id,
                    })
                    .to_string(),
                ))
                .expect("scope request builds"),
        )
        .await
        .expect("scope response arrives");
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    let question = "choose safely /tmp/private token=secret";
    let decision_request = Uuid::new_v4();
    let decision = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/decisions", project.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "request_id": decision_request,
                        "question": question,
                        "options": ["approve", "deny"],
                    })
                    .to_string(),
                ))
                .expect("decision request builds"),
        )
        .await
        .expect("decision response arrives");
    assert_eq!(decision.status(), StatusCode::CREATED);
    let decision_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(decision.into_body(), usize::MAX)
            .await
            .expect("decision body reads"),
    )
    .expect("decision body parses");
    let decision_id = decision_body["decision"]["id"]
        .as_str()
        .and_then(|value| Uuid::parse_str(value).ok())
        .expect("decision id returned");
    let forged_actor = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/decisions/{decision_id}/answer"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "request_id": Uuid::new_v4(),
                        "expected_version": 1,
                        "answer": "approve",
                        "actor_id": Uuid::new_v4(),
                    })
                    .to_string(),
                ))
                .expect("forged actor request builds"),
        )
        .await
        .expect("forged actor response arrives");
    assert_eq!(forged_actor.status(), StatusCode::FORBIDDEN);
    let worker = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/decisions/{decision_id}/answer"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "request_id": Uuid::new_v4(),
                        "expected_version": 1,
                        "answer": "approve",
                        "actor_id": client_id,
                        "actor_role": "worker",
                    })
                    .to_string(),
                ))
                .expect("worker answer builds"),
        )
        .await
        .expect("worker answer response arrives");
    assert_eq!(worker.status(), StatusCode::FORBIDDEN);
    let answer_request = Uuid::new_v4();
    let answer = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/decisions/{decision_id}/answer"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "request_id": answer_request,
                        "expected_version": 1,
                        "answer": "approve",
                        "actor_id": client_id,
                    })
                    .to_string(),
                ))
                .expect("answer builds"),
        )
        .await
        .expect("answer response arrives");
    assert_eq!(answer.status(), StatusCode::OK);
    let duplicate_answer = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/decisions/{decision_id}/answer"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "request_id": answer_request,
                        "expected_version": 1,
                        "answer": "approve",
                        "actor_id": client_id,
                    })
                    .to_string(),
                ))
                .expect("duplicate answer builds"),
        )
        .await
        .expect("duplicate answer response arrives");
    assert_eq!(duplicate_answer.status(), StatusCode::OK);
    let events = database.event_page(0).expect("events read");
    for event in events.events {
        if event.name.starts_with("human_decision.") {
            assert!(!event.payload.to_string().contains("private"));
            assert!(!event.payload.to_string().contains("secret"));
            assert!(!event.payload.to_string().contains(question));
        }
    }
}

#[tokio::test]
async fn health_endpoint_is_available() {
    let app = router(Arc::new(
        Database::open_in_memory().expect("database opens"),
    ));
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/health")
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("request succeeds");
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn worktree_root_and_outbox_endpoints_enforce_validation_and_scopes() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("configured-root".to_string(), "/tmp/project".to_string())
        .expect("project creates");
    let (_, admin_token) = issue_test_client(&database);
    let read_only_token = issue_scoped_test_client(&database, &["project:read"]);
    let app = router(database.clone());

    let relative = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/projects/{}/worktree-root", project.id))
                .header("authorization", format!("Bearer {admin_token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocol": 1,
                        "expected_version": project.version,
                        "worktree_root": "relative/worktrees",
                    })
                    .to_string(),
                ))
                .expect("relative request builds"),
        )
        .await
        .expect("relative response arrives");
    assert_eq!(relative.status(), StatusCode::BAD_REQUEST);

    let root = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/projects/{}/worktree-root", project.id))
                .header("authorization", format!("Bearer {admin_token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocol": 1,
                        "expected_version": project.version,
                        "worktree_root": std::path::MAIN_SEPARATOR.to_string(),
                    })
                    .to_string(),
                ))
                .expect("root request builds"),
        )
        .await
        .expect("root response arrives");
    assert_eq!(root.status(), StatusCode::BAD_REQUEST);

    let configured = std::env::temp_dir().join(format!("agentd-worktrees-{}", Uuid::new_v4()));
    let updated = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/projects/{}/worktree-root", project.id))
                .header("authorization", format!("Bearer {admin_token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocol": 1,
                        "expected_version": project.version,
                        "worktree_root": configured,
                    })
                    .to_string(),
                ))
                .expect("configured request builds"),
        )
        .await
        .expect("configured response arrives");
    assert_eq!(updated.status(), StatusCode::OK);
    let updated_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(updated.into_body(), usize::MAX)
            .await
            .expect("updated body reads"),
    )
    .expect("updated body parses");
    assert!(updated_body["project"]["worktree_root"].is_string());
    assert_eq!(updated_body["project"]["version"], project.version + 1);

    let effect = database
        .enqueue_outbox_effect(
            "diagnostic",
            "project",
            project.id,
            serde_json::json!({"project_id": project.id}),
        )
        .expect("effect enqueues");
    let outbox = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/outbox?status=pending&limit=50")
                .header("authorization", format!("Bearer {admin_token}"))
                .body(Body::empty())
                .expect("outbox request builds"),
        )
        .await
        .expect("outbox response arrives");
    assert_eq!(outbox.status(), StatusCode::OK);
    let outbox_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(outbox.into_body(), usize::MAX)
            .await
            .expect("outbox body reads"),
    )
    .expect("outbox body parses");
    assert!(outbox_body["effects"]
        .as_array()
        .expect("effects array")
        .iter()
        .any(|item| item["id"] == effect.id.to_string()));

    let forbidden = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/outbox")
                .header("authorization", format!("Bearer {read_only_token}"))
                .body(Body::empty())
                .expect("forbidden request builds"),
        )
        .await
        .expect("forbidden response arrives");
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn bot_soul_memory_api_enforces_scopes_versions_and_search_limits() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("bot-memory".to_string(), "/tmp".to_string())
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            "Be careful".to_string(),
        )
        .expect("bot creates");
    let (_, token) = issue_test_client(&database);
    let read_only_token = issue_scoped_test_client(&database, &["project:read"]);
    let app = router(database.clone());

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/bots/{}/soul", bot.id))
                .body(Body::empty())
                .expect("unauthenticated request builds"),
        )
        .await
        .expect("unauthenticated response arrives");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/bots/{}/soul", bot.id))
                .header("authorization", format!("Bearer {read_only_token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocol": 1,
                        "expected_version": 1,
                        "soul_markdown": "# Soul"
                    })
                    .to_string(),
                ))
                .expect("read-only request builds"),
        )
        .await
        .expect("read-only response arrives");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/bots/{}/soul", bot.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocol": 1,
                        "expected_version": 1,
                        "soul_markdown": "# Soul\nCareful"
                    })
                    .to_string(),
                ))
                .expect("soul update builds"),
        )
        .await
        .expect("soul update arrives");
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("soul body reads"),
    )
    .expect("soul body parses");
    assert_eq!(body["soul_markdown"], "# Soul\nCareful");
    assert_eq!(body["version"], 2);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/bots/{}/soul", bot.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocol": 1,
                        "expected_version": 1,
                        "soul_markdown": "stale"
                    })
                    .to_string(),
                ))
                .expect("stale soul update builds"),
        )
        .await
        .expect("stale soul update arrives");
    assert_eq!(response.status(), StatusCode::CONFLICT);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/bots/{}/memory", bot.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocol": 1,
                        "expected_version": 2,
                        "memory_markdown": "# Memory\n\n- needle"
                    })
                    .to_string(),
                ))
                .expect("memory update builds"),
        )
        .await
        .expect("memory update arrives");
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/bots/{}/memory/facts", bot.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocol": 1,
                        "expected_version": 3,
                        "fact": "remember needle"
                    })
                    .to_string(),
                ))
                .expect("fact request builds"),
        )
        .await
        .expect("fact response arrives");
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!(
                    "/api/v1/bots/{}/memory/notes/Journal/Today",
                    bot.id
                ))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocol": 1,
                        "content": "needle in a note"
                    })
                    .to_string(),
                ))
                .expect("note upsert builds"),
        )
        .await
        .expect("note upsert arrives");
    assert_eq!(response.status(), StatusCode::OK);
    let note_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("note body reads"),
    )
    .expect("note body parses");
    assert_eq!(note_body["note"]["topic"], "journal/today");
    assert_eq!(note_body["note"]["version"], 1);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/bots/{}/memory/notes", bot.id))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("notes list builds"),
        )
        .await
        .expect("notes list arrives");
    let notes_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("notes list body reads"),
    )
    .expect("notes list body parses");
    assert_eq!(notes_body["notes"].as_array().map(Vec::len), Some(1));

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/bots/{}/memory/notes?q=needle&limit=1",
                    bot.id
                ))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("notes search builds"),
        )
        .await
        .expect("notes search arrives");
    let search_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("search body reads"),
    )
    .expect("search body parses");
    assert_eq!(search_body["hits"].as_array().map(Vec::len), Some(1));
    assert_eq!(search_body["limit"], 1);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!(
                    "/api/v1/bots/{}/memory/notes/journal/today",
                    bot.id
                ))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocol": 1,
                        "expected_version": 1,
                        "content": "updated needle"
                    })
                    .to_string(),
                ))
                .expect("note update builds"),
        )
        .await
        .expect("note update arrives");
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!(
                    "/api/v1/bots/{}/memory/notes/journal/today?expected_version=2",
                    bot.id
                ))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("note delete builds"),
        )
        .await
        .expect("note delete arrives");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn web_console_serves_embedded_ui_assets() {
    let app = router(Arc::new(
        Database::open_in_memory().expect("database opens"),
    ));
    let index = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/")
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("index responds");
    assert_eq!(index.status(), StatusCode::OK);
    assert_eq!(
        index
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("text/html; charset=utf-8")
    );
    let cross_origin = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/health")
                .header("origin", "https://untrusted.example")
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("cross-origin response arrives");
    assert!(cross_origin
        .headers()
        .get("access-control-allow-origin")
        .is_none());
    let index_body = axum::body::to_bytes(index.into_body(), usize::MAX)
        .await
        .expect("index body reads");
    let index_text = String::from_utf8(index_body.to_vec()).expect("index is utf8");
    assert!(index_text.contains("agentd 控制台"));
    assert!(index_text.contains("host-select"));
    assert!(index_text.contains("files-list"));

    let script = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/assets/app.js")
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("script responds");
    assert_eq!(script.status(), StatusCode::OK);
    assert_eq!(
        script
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("text/javascript; charset=utf-8")
    );
    let script_body = axum::body::to_bytes(script.into_body(), usize::MAX)
        .await
        .expect("script body reads");
    assert!(String::from_utf8(script_body.to_vec())
        .expect("script is utf8")
        .contains("/snapshot"));
    let script_text = String::from_utf8(script_body.to_vec()).expect("script is utf8");
    assert!(script_text.contains("loadProjectFiles"));

    let chat_state = app
        .oneshot(
            Request::builder()
                .uri("/assets/chat-state.js")
                .body(Body::empty())
                .expect("chat state request builds"),
        )
        .await
        .expect("chat state responds");
    assert_eq!(chat_state.status(), StatusCode::OK);
    let chat_state_body = axum::body::to_bytes(chat_state.into_body(), usize::MAX)
        .await
        .expect("chat state body reads");
    assert!(String::from_utf8(chat_state_body.to_vec())
        .expect("chat state is utf8")
        .contains("buildMessageQuery"));
}

#[tokio::test]
async fn websocket_ticket_is_scoped_and_single_use() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let app = router(database.clone());
    let (_, refresh_token) = issue_test_client(&database);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/ws-tickets")
                .header("authorization", format!("Bearer {refresh_token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"kind": "events", "run_id": null}).to_string(),
                ))
                .expect("ticket request builds"),
        )
        .await
        .expect("ticket response arrives");
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("ticket body reads"),
    )
    .expect("ticket body parses");
    let ticket = body["ticket"].as_str().expect("ticket is a string");
    assert!(!ticket.is_empty());

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener binds");
    let address = listener.local_addr().expect("address reads");
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("server runs");
    });
    let url = format!("ws://{address}/api/v1/events/ws?after=0&ticket={ticket}");
    let (mut websocket, _) = connect_async(&url)
        .await
        .expect("ticket websocket connects");
    let ready = websocket
        .next()
        .await
        .expect("ready arrives")
        .expect("ready reads");
    assert!(matches!(ready, Message::Text(_)));
    websocket.close(None).await.expect("websocket closes");
    assert!(connect_async(&url).await.is_err());
    server.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn start_agent_accepts_relative_command_from_project_root() {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("agentd-relative-{}", Uuid::new_v4()));
    tokio::fs::create_dir_all(&root)
        .await
        .expect("root creates");
    let script = root.join("agent.sh");
    tokio::fs::write(&script, "#!/bin/sh\nprintf relative-preflight\n")
        .await
        .expect("script writes");
    let mut permissions = tokio::fs::metadata(&script)
        .await
        .expect("metadata reads")
        .permissions();
    permissions.set_mode(0o755);
    tokio::fs::set_permissions(&script, permissions)
        .await
        .expect("permissions set");
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("relative".to_string(), root.to_string_lossy().to_string())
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
            "relative task".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    let task = database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task ready");
    let (_, run) = database
        .dispatch_task(project.id, task.id, bot.id, None)
        .expect("run dispatches");
    let (_, token) = issue_test_client(&database);
    let response = router(database.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/runs/{}/start-agent", run.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"command_override": "./agent.sh"}).to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("response arrives");
    assert_eq!(response.status(), StatusCode::CREATED);
    let _ = tokio::fs::remove_dir_all(root).await;
}

#[cfg(unix)]
#[tokio::test]
async fn start_agent_injects_bot_soul_and_memory_context() {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("agentd-memory-context-{}", Uuid::new_v4()));
    tokio::fs::create_dir_all(&root)
        .await
        .expect("root creates");
    let script = root.join("agent.sh");
    tokio::fs::write(
        &script,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then printf probe; exit 0; fi\nwhile IFS= read -r line; do printf '%s\\n' \"$line\"; case \"$line\" in Task:*) exit 0;; esac; done\n",
    )
    .await
    .expect("script writes");
    let mut permissions = tokio::fs::metadata(&script)
        .await
        .expect("metadata reads")
        .permissions();
    permissions.set_mode(0o755);
    tokio::fs::set_permissions(&script, permissions)
        .await
        .expect("permissions set");

    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project(
            "memory-context".to_string(),
            root.to_string_lossy().to_string(),
        )
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            "follow system".to_string(),
        )
        .expect("bot creates");
    let bot = database
        .update_bot_soul(bot.id, bot.version, "# Soul\nbe calm".to_string())
        .expect("soul updates");
    let bot = database
        .update_bot_memory(bot.id, bot.version, "# Memory\n\nremember this".to_string())
        .expect("memory updates");
    let task = database
        .create_task(
            project.id,
            "context task".to_string(),
            "run context".to_string(),
            Some(bot.id),
        )
        .expect("task creates");
    let task = database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task ready");
    let (_, run) = database
        .dispatch_task(project.id, task.id, bot.id, None)
        .expect("run dispatches");
    let (_, token) = issue_test_client(&database);
    let response = router(database.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/runs/{}/start-agent", run.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"command_override": "./agent.sh"}).to_string(),
                ))
                .expect("start request builds"),
        )
        .await
        .expect("start response arrives");
    assert_eq!(response.status(), StatusCode::CREATED);

    for _ in 0..20 {
        if database
            .list_run_messages(run.id)
            .expect("messages list")
            .iter()
            .any(|message| message.body.contains("## SOUL.md"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let messages = database.list_run_messages(run.id).expect("messages list");
    let output = messages
        .iter()
        .map(|message| message.body.as_str())
        .collect::<String>();
    assert!(output.contains("## SOUL.md"), "output was {output:?}");
    assert!(output.contains("be calm"), "output was {output:?}");
    assert!(output.contains("## MEMORY.md"), "output was {output:?}");
    assert!(output.contains("remember this"), "output was {output:?}");
    let _ = tokio::fs::remove_dir_all(root).await;
}

#[cfg(unix)]
#[tokio::test]
async fn start_agent_attaches_project_mcp_and_model_only_with_granted_scope() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("agentd-launch-options-{}", Uuid::new_v4()));
    tokio::fs::create_dir_all(root.join(".agentd"))
        .await
        .expect("project root creates");
    let script = root.join("agent.sh");
    tokio::fs::write(
        &script,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then exit 0; fi\nprintf '%s|%s' \"$AGENTD_MODEL\" \"$AGENTD_MCP_SERVERS_JSON\" > observed-launch-options.txt\n",
    )
    .await
    .expect("script writes");
    let mut permissions = tokio::fs::metadata(&script)
        .await
        .expect("script metadata reads")
        .permissions();
    permissions.set_mode(0o755);
    tokio::fs::set_permissions(&script, permissions)
        .await
        .expect("script permissions set");
    tokio::fs::write(
        root.join(".agentd/project.toml"),
        r#"name = "launch-options"
auto_attach_mcp = true

[mcp_servers.repo]
command = "repo-mcp"
args = ["--root", "project"]
scopes = ["project:read"]
"#,
    )
    .await
    .expect("project config writes");

    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project(
            "launch-options".to_string(),
            root.to_string_lossy().to_string(),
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
    let task = database
        .create_task(
            project.id,
            "launch options".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    let task = database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task ready");
    let (_, run) = database
        .dispatch_task(project.id, task.id, bot.id, None)
        .expect("run dispatches");
    let (_, full_scope_token) = issue_test_client(&database);
    let processes = ProcessManager::default();
    let app = router_with_state(AppState {
        database: database.clone(),
        processes: processes.clone(),
        worktrees: GitWorktreeManager,
        artifact_root: root.join("artifacts"),
        artifact_upload_lock: Arc::new(tokio::sync::Mutex::new(())),
    });
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/runs/{}/start-agent", run.id))
                .header("authorization", format!("Bearer {full_scope_token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "command_override": "./agent.sh",
                        "model": "custom-model",
                        "auto_attach_mcp": true
                    })
                    .to_string(),
                ))
                .expect("launch request builds"),
        )
        .await
        .expect("launch response arrives");
    assert_eq!(response.status(), StatusCode::CREATED);
    let response_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("launch response body reads"),
    )
    .expect("launch response parses");
    let process_id = response_body["process_id"]
        .as_str()
        .expect("process id is returned")
        .parse::<ProcessId>()
        .expect("process id parses");
    processes
        .wait(process_id)
        .await
        .expect("launch process exits");
    let observed = tokio::fs::read_to_string(root.join("observed-launch-options.txt"))
        .await
        .expect("launch observations read");
    let (model, mcp_json) = observed
        .split_once('|')
        .expect("launch observations contain separator");
    assert_eq!(model, "custom-model");
    let mcp: serde_json::Value = serde_json::from_str(mcp_json).expect("MCP JSON parses");
    assert_eq!(mcp["mcpServers"]["repo"]["command"], "repo-mcp");
    assert_eq!(mcp["mcpServers"]["repo"]["args"][0], "--root");

    let limited_token = issue_scoped_test_client(&database, &["run:control"]);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/runs/{}/restart", run.id))
                .header("authorization", format!("Bearer {limited_token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "command_override": "./agent.sh",
                        "model": "custom-model",
                        "auto_attach_mcp": true
                    })
                    .to_string(),
                ))
                .expect("restart request builds"),
        )
        .await
        .expect("restart response arrives");
    assert_eq!(response.status(), StatusCode::CREATED);
    let response_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("restart response body reads"),
    )
    .expect("restart response parses");
    let process_id = response_body["process_id"]
        .as_str()
        .expect("restart process id is returned")
        .parse::<ProcessId>()
        .expect("restart process id parses");
    processes
        .wait(process_id)
        .await
        .expect("restart process exits");
    let observed = tokio::fs::read_to_string(root.join("observed-launch-options.txt"))
        .await
        .expect("limited launch observations read");
    let (model, mcp_json) = observed
        .split_once('|')
        .expect("limited observations contain separator");
    assert_eq!(model, "custom-model");
    assert!(
        mcp_json.is_empty(),
        "ungranted MCP scope was injected: {mcp_json}"
    );

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/runs/{}/restart", run.id))
                .header("authorization", format!("Bearer {full_scope_token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "command_override": "./agent.sh",
                        "model": "custom-model",
                        "auto_attach_mcp": false
                    })
                    .to_string(),
                ))
                .expect("disabled MCP restart request builds"),
        )
        .await
        .expect("disabled MCP restart response arrives");
    assert_eq!(response.status(), StatusCode::CREATED);
    let response_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("disabled MCP response body reads"),
    )
    .expect("disabled MCP response parses");
    let process_id = response_body["process_id"]
        .as_str()
        .expect("disabled MCP process id is returned")
        .parse::<ProcessId>()
        .expect("disabled MCP process id parses");
    processes
        .wait(process_id)
        .await
        .expect("disabled MCP process exits");
    let observed = tokio::fs::read_to_string(root.join("observed-launch-options.txt"))
        .await
        .expect("disabled MCP observations read");
    let (model, mcp_json) = observed
        .split_once('|')
        .expect("disabled observations contain separator");
    assert_eq!(model, "custom-model");
    assert!(
        mcp_json.is_empty(),
        "MCP was attached without explicit opt-in: {mcp_json}"
    );
    let _ = tokio::fs::remove_dir_all(root).await;
}

#[cfg(unix)]
#[tokio::test]
async fn start_agent_injects_host_secret_without_exposing_plaintext() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("agentd-secret-env-{}", Uuid::new_v4()));
    let state_root = std::env::temp_dir().join(format!("agentd-secret-state-{}", Uuid::new_v4()));
    let secrets_root = state_root.join("secrets");
    let artifact_root = state_root.join("artifacts");
    tokio::fs::create_dir_all(&root)
        .await
        .expect("project root creates");
    tokio::fs::create_dir_all(&secrets_root)
        .await
        .expect("secret root creates");
    tokio::fs::create_dir_all(&artifact_root)
        .await
        .expect("artifact root creates");
    let script = root.join("agent.sh");
    tokio::fs::write(
        &script,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then exit 0; fi\nprintf '%s|%s' \"$AGENTD_SECRET\" \"$TERM\" > observed-secret.txt\nprintf secret-observed\n",
    )
    .await
    .expect("script writes");
    let mut script_permissions = tokio::fs::metadata(&script)
        .await
        .expect("script metadata reads")
        .permissions();
    script_permissions.set_mode(0o755);
    tokio::fs::set_permissions(&script, script_permissions)
        .await
        .expect("script permissions set");
    let secret_value = "host-secret-value";
    let secret_path = secrets_root.join("agentd.test-key");
    tokio::fs::write(&secret_path, secret_value)
        .await
        .expect("secret writes");
    let mut secret_permissions = tokio::fs::metadata(&secret_path)
        .await
        .expect("secret metadata reads")
        .permissions();
    secret_permissions.set_mode(0o600);
    tokio::fs::set_permissions(&secret_path, secret_permissions)
        .await
        .expect("secret permissions set");
    let mut secrets_permissions = tokio::fs::metadata(&secrets_root)
        .await
        .expect("secret root metadata reads")
        .permissions();
    secrets_permissions.set_mode(0o700);
    tokio::fs::set_permissions(&secrets_root, secrets_permissions)
        .await
        .expect("secret root permissions set");

    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("secret-env".to_string(), root.to_string_lossy().to_string())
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
            "secret task".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    let task = database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task ready");
    let (_, run) = database
        .dispatch_task(project.id, task.id, bot.id, None)
        .expect("run dispatches");
    let (_, token) = issue_test_client(&database);
    let auth_value = format!("Bearer {token}");
    let processes = ProcessManager::default();
    let app = router_with_state(AppState {
        database: database.clone(),
        processes: processes.clone(),
        worktrees: GitWorktreeManager,
        artifact_root,
        artifact_upload_lock: Arc::new(tokio::sync::Mutex::new(())),
    });

    let invalid_name = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/runs/{}/start-agent", run.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "command_override": "./agent.sh",
                        "env_secret_refs": [{"env_key": "AGENTD_SECRET", "secret_name": "../agentd.test-key"}]
                    })
                    .to_string(),
                ))
                .expect("invalid secret request builds"),
        )
        .await
        .expect("invalid secret response arrives");
    assert_eq!(invalid_name.status(), StatusCode::BAD_REQUEST);
    let invalid_name_body = axum::body::to_bytes(invalid_name.into_body(), usize::MAX)
        .await
        .expect("invalid secret body reads");
    assert!(!String::from_utf8_lossy(&invalid_name_body).contains(secret_value));

    let mut broad_permissions = tokio::fs::metadata(&secret_path)
        .await
        .expect("secret metadata rereads")
        .permissions();
    broad_permissions.set_mode(0o644);
    tokio::fs::set_permissions(&secret_path, broad_permissions)
        .await
        .expect("broad secret permissions set");
    let broad_permissions_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/runs/{}/start-agent", run.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "command_override": "./agent.sh",
                        "env_secret_refs": [{"env_key": "AGENTD_SECRET", "secret_name": "agentd.test-key"}]
                    })
                    .to_string(),
                ))
                .expect("broad secret request builds"),
        )
        .await
        .expect("broad secret response arrives");
    assert_eq!(broad_permissions_response.status(), StatusCode::BAD_REQUEST);
    let broad_permissions_body =
        axum::body::to_bytes(broad_permissions_response.into_body(), usize::MAX)
            .await
            .expect("broad secret body reads");
    assert!(!String::from_utf8_lossy(&broad_permissions_body).contains(secret_value));
    let mut private_permissions = tokio::fs::metadata(&secret_path)
        .await
        .expect("secret metadata rereads")
        .permissions();
    private_permissions.set_mode(0o600);
    tokio::fs::set_permissions(&secret_path, private_permissions)
        .await
        .expect("private secret permissions restored");

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/runs/{}/start-agent", run.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "command_override": "./agent.sh",
                        "env_secret_refs": [{"env_key": "AGENTD_SECRET", "secret_name": "agentd.test-key"}]
                    })
                    .to_string(),
                ))
                .expect("secret start request builds"),
        )
        .await
        .expect("secret start response arrives");
    assert_eq!(response.status(), StatusCode::CREATED);
    let response_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("secret start body reads"),
    )
    .expect("secret start body parses");
    assert!(!response_body.to_string().contains(secret_value));
    let process_id = response_body["process_id"]
        .as_str()
        .expect("process id is returned")
        .parse::<ProcessId>()
        .expect("process id parses");
    processes
        .wait(process_id)
        .await
        .expect("secret process exits");
    let observed = tokio::fs::read_to_string(root.join("observed-secret.txt"))
        .await
        .expect("observed secret reads");
    assert_eq!(observed, format!("{secret_value}|xterm-256color"));
    let output = processes.output(process_id).await.expect("output reads");
    assert!(output
        .iter()
        .all(|chunk| !String::from_utf8_lossy(&chunk.data).contains(secret_value)));
    for message in database
        .list_run_messages(run.id)
        .expect("messages list reads")
    {
        assert!(!message.body.contains(secret_value));
    }
    for event in database.list_events_after(0).expect("events list reads") {
        assert!(!event.payload.to_string().contains(secret_value));
    }

    let _ = tokio::fs::remove_dir_all(root).await;
    let _ = tokio::fs::remove_dir_all(state_root).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restart_endpoint_creates_a_replacement_run() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("restart".to_string(), "/tmp".to_string())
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
        .create_task(project.id, "restart task".to_string(), String::new(), None)
        .expect("task creates");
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
    database
        .update_run(
            starting.id,
            starting.version,
            agentd_domain::RunStatus::Failed,
            None,
        )
        .expect("run fails");
    let (_, refresh_token) = issue_test_client(&database);
    let response = router(database.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/runs/{}/restart", run.id))
                .header("authorization", format!("Bearer {refresh_token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "command_override": "sh",
                        "args": ["-c", "printf restarted"],
                        "task_prompt": null
                    })
                    .to_string(),
                ))
                .expect("restart request builds"),
        )
        .await
        .expect("restart responds");
    assert_eq!(response.status(), StatusCode::CREATED);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("restart body reads"),
    )
    .expect("restart body parses");
    assert_eq!(body["restarted_from"], run.id.to_string());
    assert_ne!(body["run"]["id"], run.id.to_string());
    let replacement_id = Uuid::parse_str(body["run"]["id"].as_str().expect("replacement id"))
        .expect("replacement id parses");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(database
        .list_run_messages(replacement_id)
        .expect("replacement messages list")
        .iter()
        .any(|message| message.role == agentd_domain::MessageRole::Agent
            && message.body.contains("restarted")));
}

#[tokio::test]
async fn run_message_api_persists_and_loads_chat_history() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("chat-api".to_string(), "/tmp/chat-api".to_string())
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
    let (_, refresh_token) = issue_test_client(&database);
    let auth = format!("Bearer {refresh_token}");
    let app = router(database.clone());
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/runs/{}/messages", run.id))
                .header("authorization", &auth)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"protocol": 999, "body": "hello"}).to_string(),
                ))
                .expect("unsupported protocol request builds"),
        )
        .await
        .expect("unsupported protocol response arrives");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/runs/{}/messages", run.id))
                .header("authorization", &auth)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"protocol": 1, "body": "hello"}).to_string(),
                ))
                .expect("message request builds"),
        )
        .await
        .expect("message response arrives");
    assert_eq!(response.status(), StatusCode::CREATED);

    database
        .create_run_message(
            run.id,
            agentd_domain::MessageRole::Agent,
            "needle response".to_string(),
            Some(1),
        )
        .expect("agent message creates");
    database
        .create_run_message(
            run.id,
            agentd_domain::MessageRole::Agent,
            "another response".to_string(),
            Some(2),
        )
        .expect("second agent message creates");

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/runs/{}/messages?q=needle&limit=1", run.id))
                .header("authorization", &auth)
                .body(Body::empty())
                .expect("search request builds"),
        )
        .await
        .expect("search response arrives");
    assert_eq!(response.status(), StatusCode::OK);
    let search_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("search body reads"),
    )
    .expect("search body parses");
    assert_eq!(search_body["messages"].as_array().map(Vec::len), Some(1));
    assert_eq!(search_body["messages"][0]["body"], "needle response");
    assert_eq!(search_body["unread_count"], 2);

    let snapshot = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/snapshot?after=0")
                .header("authorization", &auth)
                .body(Body::empty())
                .expect("snapshot request builds"),
        )
        .await
        .expect("snapshot response arrives");
    let snapshot_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(snapshot.into_body(), usize::MAX)
            .await
            .expect("snapshot body reads"),
    )
    .expect("snapshot body parses");
    assert_eq!(snapshot_body["unread_counts"][run.id.to_string()], 2);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/runs/{}/read", run.id))
                .header("authorization", &auth)
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .expect("read marker request builds"),
        )
        .await
        .expect("read marker response arrives");
    assert_eq!(response.status(), StatusCode::OK);
    let read_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("read marker body reads"),
    )
    .expect("read marker body parses");
    assert_eq!(read_body["unread_count"], 0);

    let response = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/runs/{}/messages", run.id))
                .header("authorization", &auth)
                .body(Body::empty())
                .expect("history request builds"),
        )
        .await
        .expect("history response arrives");
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("history body reads"),
    )
    .expect("history body parses");
    assert_eq!(body["protocol"], 1);
    assert_eq!(body["run_id"], run.id.to_string());
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(body["messages"][0]["body"], "hello");
}

#[tokio::test]
async fn hello_endpoint_returns_host_capabilities() {
    let app = router(Arc::new(
        Database::open_in_memory().expect("database opens"),
    ));
    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/hello")
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("request succeeds");
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("hello body reads"),
    )
    .expect("hello body parses");
    let capabilities = body["capabilities"].as_array().expect("capabilities array");
    assert!(capabilities.iter().any(|value| value == "merge_policy"));
    assert!(capabilities.iter().any(|value| value == "project_tools"));
    assert!(capabilities.iter().any(|value| value == "run_mcp_config"));
}

#[tokio::test]
async fn agent_probe_endpoint_requires_host_read_and_returns_all_adapters() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let app = router(database.clone());
    let unauthorized = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/agents/probe?check_version=false")
                .body(Body::empty())
                .expect("probe request builds"),
        )
        .await
        .expect("probe unauthorized response arrives");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let (_, project_reader_grant) = database
        .create_pairing_grant(
            "project-reader".to_string(),
            &["project:read".to_string()],
            Utc::now() + ChronoDuration::minutes(5),
        )
        .expect("project reader grant creates");
    let (_, project_reader_token) = database
        .exchange_pairing_grant(
            &project_reader_grant,
            "project-reader",
            &["project:read".to_string()],
        )
        .expect("project reader grant exchanges");
    let forbidden = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/agents/probe?check_version=false")
                .header("authorization", format!("Bearer {project_reader_token}"))
                .body(Body::empty())
                .expect("probe forbidden request builds"),
        )
        .await
        .expect("probe forbidden response arrives");
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

    let (_, refresh_token) = issue_test_client(&database);
    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/agents/probe?check_version=false")
                .header("authorization", format!("Bearer {refresh_token}"))
                .body(Body::empty())
                .expect("probe authorized request builds"),
        )
        .await
        .expect("probe authorized response arrives");
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("probe body reads"),
    )
    .expect("probe body parses");
    assert_eq!(body["protocol"], PROTOCOL_VERSION);
    let agents = body["agents"].as_array().expect("agents is an array");
    assert_eq!(agents.len(), 5);
    for agent in agents {
        assert!(agent["kind"].is_string());
        assert!(agent["status"].is_string());
        assert!(agent["capabilities"]["display_name"].is_string());
        assert!(!agent["resolved_path"]
            .as_str()
            .unwrap_or_default()
            .contains('/'));
        assert!(!agent["diagnostic"]
            .as_str()
            .unwrap_or_default()
            .contains("/home/"));
    }
}

#[tokio::test]
async fn pairing_endpoint_is_loopback_only_and_single_use() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let app = router(database);
    let mut remote_create_request = Request::builder()
        .method("POST")
        .uri("/api/v1/pair/create")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({"client_name": "remote"}).to_string(),
        ))
        .expect("request builds");
    remote_create_request.extensions_mut().insert(ConnectInfo(
        "100.64.0.2:1234"
            .parse::<SocketAddr>()
            .expect("address parses"),
    ));
    let remote_create_response = app
        .clone()
        .oneshot(remote_create_request)
        .await
        .expect("remote pair create responds");
    assert_eq!(remote_create_response.status(), StatusCode::FORBIDDEN);
    let mut create_request = Request::builder()
        .method("POST")
        .uri("/api/v1/pair/create")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({
                "client_name": "test-client",
                "requested_scopes": ["project:read", "task:write"]
            })
            .to_string(),
        ))
        .expect("request builds");
    create_request.extensions_mut().insert(ConnectInfo(
        "127.0.0.1:1234"
            .parse::<SocketAddr>()
            .expect("address parses"),
    ));
    let create_response = app
        .clone()
        .oneshot(create_request)
        .await
        .expect("pair create succeeds");
    assert_eq!(create_response.status(), StatusCode::OK);
    let create_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(create_response.into_body(), usize::MAX)
            .await
            .expect("pair create body reads"),
    )
    .expect("pair create body parses");
    let invitation = create_body["invitation"]
        .as_str()
        .expect("invitation is a string");
    let bootstrap_token = invitation.split_once('#').expect("invitation has token").1;
    let exchange_request_body = serde_json::json!({
        "protocol": PROTOCOL_VERSION,
        "bootstrap_token": bootstrap_token,
        "client_name": "test-client",
        "requested_scopes": []
    })
    .to_string();
    let exchange_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/pair/exchange")
                .header("content-type", "application/json")
                .body(Body::from(exchange_request_body.clone()))
                .expect("request builds"),
        )
        .await
        .expect("pair exchange succeeds");
    assert_eq!(exchange_response.status(), StatusCode::OK);
    let exchange_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(exchange_response.into_body(), usize::MAX)
            .await
            .expect("pair exchange body reads"),
    )
    .expect("pair exchange body parses");
    assert_eq!(
        exchange_body["granted_scopes"],
        serde_json::json!(["project:read", "task:write"])
    );
    let reused = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/pair/exchange")
                .header("content-type", "application/json")
                .body(Body::from(exchange_request_body))
                .expect("request builds"),
        )
        .await
        .expect("reused exchange responds");
    assert_eq!(reused.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn local_crud_requires_auth_and_snapshot_contains_records() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let app = router(database.clone());
    let unauthorized = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"name": "blocked", "root_path": "/tmp/blocked"}).to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("unauthorized response arrives");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    let unauthorized_list = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/projects")
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("unauthorized list response arrives");
    assert_eq!(unauthorized_list.status(), StatusCode::UNAUTHORIZED);

    let (_, refresh_token) = issue_test_client(&database);
    let auth_value = format!("Bearer {refresh_token}");
    let project_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/projects")
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"name": "remote", "root_path": "/tmp/remote"}).to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("project response arrives");
    assert_eq!(project_response.status(), StatusCode::CREATED);
    let project_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(project_response.into_body(), usize::MAX)
            .await
            .expect("project body reads"),
    )
    .expect("project body parses");
    let project_id = project_body["project"]["id"]
        .as_str()
        .expect("project id is a string");

    let bot_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{project_id}/bots"))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "name": "developer",
                        "role": "writes code",
                        "system_prompt": "private prompt"
                    })
                    .to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("bot response arrives");
    assert_eq!(bot_response.status(), StatusCode::CREATED);
    let bot_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(bot_response.into_body(), usize::MAX)
            .await
            .expect("bot body reads"),
    )
    .expect("bot body parses");
    let bot_id = bot_body["bot"]["id"].as_str().expect("bot id is a string");

    let task_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{project_id}/tasks"))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "title": "remote task",
                        "assignee_bot_id": bot_id
                    })
                    .to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("task response arrives");
    assert_eq!(task_response.status(), StatusCode::CREATED);
    let task_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(task_response.into_body(), usize::MAX)
            .await
            .expect("task body reads"),
    )
    .expect("task body parses");
    let task_id = task_body["task"]["id"]
        .as_str()
        .expect("task id is a string");

    let message_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{project_id}/messages"))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "task_id": task_id,
                        "sender_bot_id": bot_id,
                        "body": "I will inspect the failing test"
                    })
                    .to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("message response arrives");
    assert_eq!(message_response.status(), StatusCode::CREATED);

    let run_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{project_id}/runs"))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"task_id": task_id, "bot_id": bot_id}).to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("run response arrives");
    assert_eq!(run_response.status(), StatusCode::CREATED);

    let snapshot_response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/snapshot?after=0")
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("snapshot response arrives");
    assert_eq!(snapshot_response.status(), StatusCode::OK);
    let snapshot: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(snapshot_response.into_body(), usize::MAX)
            .await
            .expect("snapshot body reads"),
    )
    .expect("snapshot parses");
    assert_eq!(snapshot["projects"].as_array().map(Vec::len), Some(1));
    assert_eq!(snapshot["bots"].as_array().map(Vec::len), Some(1));
    assert_eq!(snapshot["tasks"].as_array().map(Vec::len), Some(1));
    assert_eq!(snapshot["runs"].as_array().map(Vec::len), Some(1));
    assert_eq!(snapshot["messages"].as_array().map(Vec::len), Some(1));
    assert!(snapshot["messages"].as_array().unwrap().len() <= 100);
    assert!(snapshot["artifacts"].as_array().unwrap().len() <= 100);
    assert!(snapshot["projection_flags"]
        .as_array()
        .unwrap()
        .iter()
        .any(|flag| flag == "messages"));
    assert!(snapshot["projection_flags"]
        .as_array()
        .unwrap()
        .iter()
        .any(|flag| flag == "artifacts"));
    assert!(snapshot["bots"][0].get("system_prompt").is_none());
}

#[tokio::test]
async fn coordinator_schedule_command_is_atomic_and_idempotent() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("schedule".to_string(), "/tmp/schedule".to_string())
        .expect("project creates");
    let coordinator = database
        .create_bot(
            project.id,
            "coordinator".to_string(),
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
            "implement feature".to_string(),
            "details".to_string(),
            Some(worker.id),
        )
        .expect("task creates");
    database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task becomes ready");
    let (_, refresh_token) = issue_test_client(&database);
    let auth_value = format!("Bearer {refresh_token}");
    let app = router(database.clone());
    let request_id = Uuid::new_v4();
    let command = serde_json::json!({
        "request_id": request_id,
        "command": "project.schedule",
        "payload": {
            "project_id": project.id,
            "coordinator_bot_id": coordinator.id,
        }
    })
    .to_string();
    let first = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/commands")
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(command.clone()))
                .expect("first schedule request builds"),
        )
        .await
        .expect("first schedule responds");
    assert_eq!(first.status(), StatusCode::OK);
    let first_body = axum::body::to_bytes(first.into_body(), usize::MAX)
        .await
        .expect("first schedule body reads");
    let first_json: serde_json::Value =
        serde_json::from_slice(&first_body).expect("first schedule body parses");
    assert_eq!(
        first_json["result"]["dispatched"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        database.get_task(task.id).expect("task reads").status,
        TaskStatus::Dispatching
    );
    assert_eq!(database.list_runs(project.id).expect("runs list").len(), 1);

    let second = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/commands")
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(command))
                .expect("replayed schedule request builds"),
        )
        .await
        .expect("replayed schedule responds");
    assert_eq!(second.status(), StatusCode::OK);
    let second_body = axum::body::to_bytes(second.into_body(), usize::MAX)
        .await
        .expect("replayed schedule body reads");
    assert_eq!(first_body, second_body);
    assert_eq!(database.list_runs(project.id).expect("runs list").len(), 1);
}

#[tokio::test]
async fn task_dependency_api_is_authenticated_and_cycle_safe() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("dependencies".to_string(), "/tmp/dependencies".to_string())
        .expect("project creates");
    let first = database
        .create_task(project.id, "first".to_string(), String::new(), None)
        .expect("first task creates");
    let second = database
        .create_task(project.id, "second".to_string(), String::new(), None)
        .expect("second task creates");
    let worker = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("worker creates");
    let (_, refresh_token) = issue_test_client(&database);
    let auth_value = format!("Bearer {refresh_token}");
    let app = router(database.clone());
    let assign = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/tasks/{}/assignee", second.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "expected_version": second.version,
                        "assignee_bot_id": worker.id,
                    })
                    .to_string(),
                ))
                .expect("assignment request builds"),
        )
        .await
        .expect("assignment responds");
    assert_eq!(assign.status(), StatusCode::OK);
    let create = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/tasks/{}/dependencies", second.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "depends_on_task_id": first.id }).to_string(),
                ))
                .expect("dependency request builds"),
        )
        .await
        .expect("dependency responds");
    assert_eq!(create.status(), StatusCode::CREATED);
    let list = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/tasks/{}/dependencies", second.id))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("dependency list request builds"),
        )
        .await
        .expect("dependency list responds");
    assert_eq!(list.status(), StatusCode::OK);
    let list_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(list.into_body(), usize::MAX)
            .await
            .expect("dependency list body reads"),
    )
    .expect("dependency list body parses");
    assert_eq!(list_body["dependencies"].as_array().unwrap().len(), 1);
    let cycle = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/tasks/{}/dependencies", first.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "depends_on_task_id": second.id }).to_string(),
                ))
                .expect("cycle request builds"),
        )
        .await
        .expect("cycle responds");
    assert_eq!(cycle.status(), StatusCode::CONFLICT);
    let unauthorized = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/tasks/{}/dependencies", second.id))
                .body(Body::empty())
                .expect("unauthorized dependency request builds"),
        )
        .await
        .expect("unauthorized dependency responds");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn host_admin_can_revoke_a_remote_client() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let app = router(database.clone());
    let (client_id, refresh_token) = issue_test_client(&database);
    let auth_value = format!("Bearer {refresh_token}");
    let revoke = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/clients/{client_id}/revoke"))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("revoke response arrives");
    assert_eq!(revoke.status(), StatusCode::NO_CONTENT);
    let after_revoke = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/projects")
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("post-revoke response arrives");
    assert_eq!(after_revoke.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn file_write_scope_is_required_for_transfer_operations() {
    let root = std::env::temp_dir().join(format!("agentd-file-scope-{}", Uuid::new_v4()));
    tokio::fs::create_dir_all(&root)
        .await
        .expect("file scope root creates");
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("file-scope".to_string(), root.to_string_lossy().to_string())
        .expect("project creates");
    let scopes = vec![
        "host:read".to_string(),
        "project:read".to_string(),
        "file:read".to_string(),
    ];
    let (_, bootstrap_token) = database
        .create_pairing_grant(
            "readonly".to_string(),
            &scopes,
            Utc::now() + chrono::Duration::minutes(5),
        )
        .expect("readonly pairing creates");
    let (_, refresh_token) = database
        .exchange_pairing_grant(&bootstrap_token, "readonly", &scopes)
        .expect("readonly pairing exchanges");
    let auth_value = format!("Bearer {refresh_token}");
    let app = router(database);

    for (method, uri, body) in [
        (
            "PUT",
            format!("/api/v1/projects/{}/files/read-only.txt", project.id),
            serde_json::json!({"content": "denied"}).to_string(),
        ),
        (
            "POST",
            format!("/api/v1/projects/{}/directories", project.id),
            serde_json::json!({"path": "denied"}).to_string(),
        ),
        (
            "POST",
            format!("/api/v1/projects/{}/files/batch-copy", project.id),
            serde_json::json!({"files": [{"source": "read-only.txt", "destination": "copy.txt"}]})
                .to_string(),
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("authorization", &auth_value)
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .expect("readonly request builds"),
            )
            .await
            .expect("readonly request responds");
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    assert!(!root.join("read-only.txt").exists());
    tokio::fs::remove_dir_all(root)
        .await
        .expect("file scope root removes");
}

#[tokio::test]
async fn file_api_is_scoped_atomic_and_hash_checked() {
    let root = std::env::temp_dir().join(format!("agentd-files-{}", Uuid::new_v4()));
    tokio::fs::create_dir_all(&root)
        .await
        .expect("file root creates");
    tokio::fs::write(root.join("hello.txt"), "hello")
        .await
        .expect("seed file writes");
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("files".to_string(), root.to_string_lossy().to_string())
        .expect("project creates");
    let (_, refresh_token) = issue_test_client(&database);
    let auth_value = format!("Bearer {refresh_token}");
    let app = router(database.clone());

    let list = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/projects/{}/files", project.id))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("file list responds");
    assert_eq!(list.status(), StatusCode::OK);
    let list_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(list.into_body(), usize::MAX)
            .await
            .expect("list body reads"),
    )
    .expect("list body parses");
    assert_eq!(list_body["entries"][0]["name"], "hello.txt");

    let read = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/projects/{}/files/hello.txt", project.id))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("file read responds");
    assert_eq!(read.status(), StatusCode::OK);
    let read_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(read.into_body(), usize::MAX)
            .await
            .expect("read body reads"),
    )
    .expect("read body parses");
    let hello_hash = read_body["sha256"].as_str().expect("hash is a string");
    assert_eq!(read_body["content"], "hello");

    let write = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/projects/{}/files/new.txt", project.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"content": "new content"}).to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("file write responds");
    assert_eq!(write.status(), StatusCode::OK);
    assert_eq!(
        tokio::fs::read_to_string(root.join("new.txt"))
            .await
            .unwrap(),
        "new content"
    );

    let create_directory = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/directories", project.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::json!({"path": "src"}).to_string()))
                .expect("directory request builds"),
        )
        .await
        .expect("directory responds");
    assert_eq!(create_directory.status(), StatusCode::OK);
    assert!(root.join("src").is_dir());

    for (path, content) in [("src/a.txt", "alpha"), ("src/b.txt", "bravo")] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/projects/{}/files/{path}", project.id))
                    .header("authorization", &auth_value)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"content": content}).to_string(),
                    ))
                    .expect("nested file request builds"),
            )
            .await
            .expect("nested file write responds");
        assert_eq!(response.status(), StatusCode::OK);
    }
    let nested_read = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/projects/{}/files/src/a.txt", project.id))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("nested read request builds"),
        )
        .await
        .expect("nested read responds");
    let nested_read_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(nested_read.into_body(), usize::MAX)
            .await
            .expect("nested read body reads"),
    )
    .expect("nested read body parses");
    let nested_hash = nested_read_body["sha256"]
        .as_str()
        .expect("nested hash is a string")
        .to_owned();

    for (path, content) in [("src/copy.txt", "copy me"), ("src/move.txt", "move me")] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/projects/{}/files/{path}", project.id))
                    .header("authorization", &auth_value)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"content": content}).to_string(),
                    ))
                    .expect("transfer source request builds"),
            )
            .await
            .expect("transfer source write responds");
        assert_eq!(response.status(), StatusCode::OK);
    }
    for path in ["copies", "moved"] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/directories", project.id))
                    .header("authorization", &auth_value)
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"path": path}).to_string()))
                    .expect("transfer directory request builds"),
            )
            .await
            .expect("transfer directory responds");
        assert_eq!(response.status(), StatusCode::OK);
    }

    let copied = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/files/batch-copy", project.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "files": [{
                            "source": "src/copy.txt",
                            "destination": "copies/copy.txt"
                        }]
                    })
                    .to_string(),
                ))
                .expect("batch copy request builds"),
        )
        .await
        .expect("batch copy responds");
    assert_eq!(copied.status(), StatusCode::OK);
    assert!(root.join("src/copy.txt").exists());
    assert_eq!(
        tokio::fs::read_to_string(root.join("copies/copy.txt"))
            .await
            .unwrap(),
        "copy me"
    );

    let copy_existing = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/files/batch-copy", project.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "files": [{
                            "source": "src/copy.txt",
                            "destination": "copies/copy.txt"
                        }]
                    })
                    .to_string(),
                ))
                .expect("existing copy request builds"),
        )
        .await
        .expect("existing copy responds");
    assert_eq!(copy_existing.status(), StatusCode::CONFLICT);

    let move_hash_conflict = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/files/batch-move", project.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "files": [{
                            "source": "src/copy.txt",
                            "destination": "moved/copy.txt",
                            "expected_hash": "000000"
                        }]
                    })
                    .to_string(),
                ))
                .expect("move conflict request builds"),
        )
        .await
        .expect("move conflict responds");
    assert_eq!(move_hash_conflict.status(), StatusCode::CONFLICT);
    assert!(root.join("src/copy.txt").exists());

    let moved = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/files/batch-move", project.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "files": [{
                            "source": "src/move.txt",
                            "destination": "moved/move.txt"
                        }]
                    })
                    .to_string(),
                ))
                .expect("batch move request builds"),
        )
        .await
        .expect("batch move responds");
    assert_eq!(moved.status(), StatusCode::OK);
    assert!(!root.join("src/move.txt").exists());
    assert_eq!(
        tokio::fs::read_to_string(root.join("moved/move.txt"))
            .await
            .unwrap(),
        "move me"
    );

    let batch_conflict = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/projects/{}/files/batch-delete",
                    project.id
                ))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "files": [
                            {"path": "src/a.txt", "expected_hash": "000000"},
                            {"path": "src/b.txt"}
                        ]
                    })
                    .to_string(),
                ))
                .expect("batch conflict request builds"),
        )
        .await
        .expect("batch conflict responds");
    assert_eq!(batch_conflict.status(), StatusCode::CONFLICT);
    assert!(root.join("src/a.txt").exists());
    assert!(root.join("src/b.txt").exists());

    let duplicate_batch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/projects/{}/files/batch-delete",
                    project.id
                ))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "files": [
                            {"path": "src/a.txt"},
                            {"path": "src/./a.txt"}
                        ]
                    })
                    .to_string(),
                ))
                .expect("duplicate batch request builds"),
        )
        .await
        .expect("duplicate batch responds");
    assert_eq!(duplicate_batch.status(), StatusCode::BAD_REQUEST);
    assert!(root.join("src/a.txt").exists());

    let batch_delete = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/projects/{}/files/batch-delete",
                    project.id
                ))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "files": [
                            {"path": "src/a.txt", "expected_hash": nested_hash},
                            {"path": "src/b.txt"}
                        ]
                    })
                    .to_string(),
                ))
                .expect("batch delete request builds"),
        )
        .await
        .expect("batch delete responds");
    assert_eq!(batch_delete.status(), StatusCode::OK);
    let batch_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(batch_delete.into_body(), usize::MAX)
            .await
            .expect("batch body reads"),
    )
    .expect("batch body parses");
    assert_eq!(batch_body["deleted"].as_array().map(Vec::len), Some(2));
    assert!(!root.join("src/a.txt").exists());
    assert!(!root.join("src/b.txt").exists());

    let conflict = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/projects/{}/files/hello.txt", project.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "content": "changed",
                        "expected_hash": "000000"
                    })
                    .to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("conflict responds");
    assert_eq!(conflict.status(), StatusCode::CONFLICT);

    let delete_conflict = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/projects/{}/files/hello.txt", project.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"expected_hash": "000000"}).to_string(),
                ))
                .expect("delete conflict request builds"),
        )
        .await
        .expect("delete conflict responds");
    assert_eq!(delete_conflict.status(), StatusCode::CONFLICT);

    let deleted = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/projects/{}/files/hello.txt", project.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"expected_hash": hello_hash}).to_string(),
                ))
                .expect("delete request builds"),
        )
        .await
        .expect("delete responds");
    assert_eq!(deleted.status(), StatusCode::OK);
    assert!(!root.join("hello.txt").exists());

    let traversal = app
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/projects/{}/files/%2e%2e/secret.txt",
                    project.id
                ))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("traversal responds");
    assert_eq!(traversal.status(), StatusCode::BAD_REQUEST);
    assert!(database
        .list_events_after(0)
        .expect("events list reads")
        .iter()
        .any(|event| event.name == "file.changed"));
    assert!(database
        .list_events_after(0)
        .expect("events list reads")
        .iter()
        .any(|event| event.name == "file.deleted"));
    assert!(database
        .list_events_after(0)
        .expect("events list reads")
        .iter()
        .any(|event| event.name == "directory.created"));
    assert!(database
        .list_events_after(0)
        .expect("events list reads")
        .iter()
        .any(|event| event.name == "file.copied"));
    assert!(database
        .list_events_after(0)
        .expect("events list reads")
        .iter()
        .any(|event| event.name == "file.moved"));
    tokio::fs::remove_dir_all(root)
        .await
        .expect("file root removes");
    assert!(!hello_hash.is_empty());
}

#[tokio::test]
async fn artifact_upload_download_and_import_are_authenticated_and_safe() {
    let root = std::env::temp_dir().join(format!("agentd-artifacts-{}", Uuid::new_v4()));
    tokio::fs::create_dir_all(&root)
        .await
        .expect("artifact root creates");
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("artifacts".to_string(), root.to_string_lossy().to_string())
        .expect("project creates");
    let (_, refresh_token) = issue_test_client(&database);
    let auth_value = format!("Bearer {refresh_token}");
    let artifact_root = root.with_file_name(format!("agentd-artifacts-state-{}", Uuid::new_v4()));
    let app = router_with_state(AppState {
        database: database.clone(),
        processes: ProcessManager::default(),
        worktrees: GitWorktreeManager,
        artifact_root: artifact_root.clone(),
        artifact_upload_lock: Arc::new(tokio::sync::Mutex::new(())),
    });
    let upload = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/projects/{}/artifacts?kind=log",
                    project.id
                ))
                .header("authorization", &auth_value)
                .header("content-type", "text/plain")
                .body(Body::from("artifact payload"))
                .expect("request builds"),
        )
        .await
        .expect("upload responds");
    assert_eq!(upload.status(), StatusCode::CREATED);
    let upload_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(upload.into_body(), usize::MAX)
            .await
            .expect("upload body reads"),
    )
    .expect("upload body parses");
    let artifact_id = upload_body["artifact"]["id"]
        .as_str()
        .expect("artifact id is a string");
    assert!(!upload_body["artifact"]["path"]
        .as_str()
        .expect("artifact path is a string")
        .starts_with(root.to_string_lossy().as_ref()));

    let list = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/projects/{}/artifacts", project.id))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("artifact list responds");
    assert_eq!(list.status(), StatusCode::OK);
    let list_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(list.into_body(), usize::MAX)
            .await
            .expect("artifact list body reads"),
    )
    .expect("artifact list body parses");
    assert_eq!(list_body["artifacts"][0]["id"], artifact_id);

    let second_upload = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/projects/{}/artifacts?kind=log",
                    project.id
                ))
                .header("authorization", &auth_value)
                .header("content-type", "text/plain")
                .body(Body::from("second artifact payload"))
                .expect("second upload request builds"),
        )
        .await
        .expect("second upload responds");
    assert_eq!(second_upload.status(), StatusCode::CREATED);
    let second_upload_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(second_upload.into_body(), usize::MAX)
            .await
            .expect("second upload body reads"),
    )
    .expect("second upload body parses");
    let second_artifact_id = second_upload_body["artifact"]["id"]
        .as_str()
        .expect("second artifact id is a string");

    let first_page = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/projects/{}/artifacts?limit=1", project.id))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("first artifact page request builds"),
        )
        .await
        .expect("first artifact page responds");
    assert_eq!(first_page.status(), StatusCode::OK);
    let first_page_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(first_page.into_body(), usize::MAX)
            .await
            .expect("first artifact page body reads"),
    )
    .expect("first artifact page body parses");
    assert_eq!(first_page_body["artifacts"].as_array().unwrap().len(), 1);
    let next_cursor = first_page_body["next_cursor"]
        .as_str()
        .expect("first artifact page has a cursor");

    let second_page = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/projects/{}/artifacts?limit=1&cursor={next_cursor}",
                    project.id
                ))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("second artifact page request builds"),
        )
        .await
        .expect("second artifact page responds");
    assert_eq!(second_page.status(), StatusCode::OK);
    let second_page_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(second_page.into_body(), usize::MAX)
            .await
            .expect("second artifact page body reads"),
    )
    .expect("second artifact page body parses");
    assert_eq!(second_page_body["artifacts"].as_array().unwrap().len(), 1);
    assert!(second_page_body["next_cursor"].is_null());
    let page_ids = [
        first_page_body["artifacts"][0]["id"]
            .as_str()
            .expect("first page artifact id is a string"),
        second_page_body["artifacts"][0]["id"]
            .as_str()
            .expect("second page artifact id is a string"),
    ];
    assert!(page_ids.contains(&artifact_id));
    assert!(page_ids.contains(&second_artifact_id));

    let invalid_cursor = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/projects/{}/artifacts?cursor=not-a-cursor",
                    project.id
                ))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("invalid cursor request builds"),
        )
        .await
        .expect("invalid cursor responds");
    assert_eq!(invalid_cursor.status(), StatusCode::BAD_REQUEST);

    let download = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/artifacts/{artifact_id}"))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("download responds");
    assert_eq!(download.status(), StatusCode::OK);
    assert_eq!(
        axum::body::to_bytes(download.into_body(), usize::MAX)
            .await
            .expect("download body reads"),
        "artifact payload"
    );

    let import = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/artifacts/{artifact_id}/import"))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"relative_path": "imported/output.log"}).to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("import responds");
    assert_eq!(import.status(), StatusCode::OK);
    assert_eq!(
        tokio::fs::read_to_string(root.join("imported/output.log"))
            .await
            .expect("imported file reads"),
        "artifact payload"
    );

    let import_conflict = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/artifacts/{artifact_id}/import"))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"relative_path": "imported/output.log"}).to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("import conflict responds");
    assert_eq!(import_conflict.status(), StatusCode::CONFLICT);
    let import_overwrite = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/artifacts/{artifact_id}/import"))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "relative_path": "imported/output.log",
                        "overwrite": true
                    })
                    .to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("import overwrite responds");
    assert_eq!(import_overwrite.status(), StatusCode::OK);

    let traversal = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/artifacts/{artifact_id}/import"))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"relative_path": "../escape.txt"}).to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("traversal responds");
    assert_eq!(traversal.status(), StatusCode::BAD_REQUEST);

    #[cfg(unix)]
    {
        let outside = root.with_file_name(format!("agentd-artifacts-outside-{}", Uuid::new_v4()));
        tokio::fs::create_dir_all(&outside)
            .await
            .expect("outside directory creates");
        let symlink = root.join("linked");
        tokio::fs::symlink(&outside, &symlink)
            .await
            .expect("symlink creates");
        let symlink_import = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/artifacts/{artifact_id}/import"))
                    .header("authorization", &auth_value)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"relative_path": "linked/output.log"}).to_string(),
                    ))
                    .expect("request builds"),
            )
            .await
            .expect("symlink import responds");
        assert_eq!(symlink_import.status(), StatusCode::BAD_REQUEST);
        tokio::fs::remove_dir_all(outside)
            .await
            .expect("outside directory removes");
    }

    let unauthorized_upload = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/artifacts", project.id))
                .body(Body::from("blocked"))
                .expect("request builds"),
        )
        .await
        .expect("unauthorized upload responds");
    assert_eq!(unauthorized_upload.status(), StatusCode::UNAUTHORIZED);
    let unauthorized_list = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/projects/{}/artifacts", project.id))
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("unauthorized list responds");
    assert_eq!(unauthorized_list.status(), StatusCode::UNAUTHORIZED);
    let unauthorized_download = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/artifacts/{artifact_id}"))
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("unauthorized download responds");
    assert_eq!(unauthorized_download.status(), StatusCode::UNAUTHORIZED);
    let unauthorized_import = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/artifacts/{artifact_id}/import"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"relative_path": "blocked.log"}).to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("unauthorized import responds");
    assert_eq!(unauthorized_import.status(), StatusCode::UNAUTHORIZED);
    let unauthorized_delete = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/artifacts/{artifact_id}"))
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("unauthorized delete responds");
    assert_eq!(unauthorized_delete.status(), StatusCode::UNAUTHORIZED);
    let event_response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/events?after=0")
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("artifact events respond");
    assert_eq!(event_response.status(), StatusCode::OK);
    let event_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(event_response.into_body(), usize::MAX)
            .await
            .expect("artifact events body reads"),
    )
    .expect("artifact events body parses");
    assert!(event_body["events"]
        .as_array()
        .expect("events is an array")
        .iter()
        .any(|event| event["name"] == "artifact.imported"));
    assert_eq!(event_body["snapshot_required"], false);
    assert!(event_body["last_event_seq"].as_i64().unwrap_or_default() > 0);
    let stale_event_response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/events?after=-1")
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("stale event request builds"),
        )
        .await
        .expect("stale event response arrives");
    assert_eq!(stale_event_response.status(), StatusCode::OK);
    let stale_event_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(stale_event_response.into_body(), usize::MAX)
            .await
            .expect("stale event body reads"),
    )
    .expect("stale event body parses");
    assert_eq!(stale_event_body["snapshot_required"], true);
    let events = database.list_events_after(0).expect("events list reads");
    let created_event = events
        .iter()
        .find(|event| event.name == "artifact.created")
        .expect("artifact.created event exists");
    assert!(!created_event
        .payload
        .to_string()
        .contains(root.to_string_lossy().as_ref()));
    let imported_event = events
        .iter()
        .find(|event| event.name == "artifact.imported")
        .expect("artifact.imported event exists");
    assert_eq!(imported_event.payload["path"], "imported/output.log");
    assert!(events.iter().any(|event| event.name == "file.changed"));

    let delete = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/artifacts/{artifact_id}"))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("artifact delete responds");
    assert_eq!(delete.status(), StatusCode::NO_CONTENT);
    let deleted_download = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/artifacts/{artifact_id}"))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("deleted artifact download responds");
    assert_eq!(deleted_download.status(), StatusCode::NOT_FOUND);
    assert!(database
        .list_events_after(0)
        .expect("events list reads after delete")
        .iter()
        .any(|event| event.name == "artifact.deleted"));

    let unsafe_app = router_with_state(AppState {
        database: database.clone(),
        processes: ProcessManager::default(),
        worktrees: GitWorktreeManager,
        artifact_root: root.join(".artifacts"),
        artifact_upload_lock: Arc::new(tokio::sync::Mutex::new(())),
    });
    let unsafe_upload = unsafe_app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/artifacts", project.id))
                .header("authorization", &auth_value)
                .body(Body::from("blocked"))
                .expect("request builds"),
        )
        .await
        .expect("unsafe artifact root responds");
    assert_eq!(unsafe_upload.status(), StatusCode::BAD_REQUEST);
    assert!(!root.join(".artifacts").exists());

    tokio::fs::remove_dir_all(root)
        .await
        .expect("artifact root removes");
    tokio::fs::remove_dir_all(artifact_root)
        .await
        .expect("artifact state root removes");
}

#[tokio::test]
async fn resumable_artifact_upload_supports_resume_and_completion() {
    let root = std::env::temp_dir().join(format!("agentd-resumable-{}", Uuid::new_v4()));
    tokio::fs::create_dir_all(&root)
        .await
        .expect("project root creates");
    let artifact_root = root.with_file_name(format!("agentd-resumable-state-{}", Uuid::new_v4()));
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("resumable".to_string(), root.to_string_lossy().to_string())
        .expect("project creates");
    let (_, refresh_token) = issue_test_client(&database);
    let auth_value = format!("Bearer {refresh_token}");
    let app = router_with_state(AppState {
        database: database.clone(),
        processes: ProcessManager::default(),
        worktrees: GitWorktreeManager,
        artifact_root: artifact_root.clone(),
        artifact_upload_lock: Arc::new(tokio::sync::Mutex::new(())),
    });
    let unauthorized = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/artifact-uploads", project.id))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"kind": "log", "size_bytes": 1}).to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("unauthorized upload session responds");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    let create = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/artifact-uploads", project.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "kind": "log",
                        "mime_type": "text/plain",
                        "size_bytes": 11,
                        "sha256": sha256_hex(b"hello world")
                    })
                    .to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("upload session responds");
    assert_eq!(create.status(), StatusCode::CREATED);
    let create_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(create.into_body(), usize::MAX)
            .await
            .expect("upload session body reads"),
    )
    .expect("upload session body parses");
    let upload_id = create_body["upload_id"]
        .as_str()
        .expect("upload ID is a string");

    let first = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/artifact-uploads/{upload_id}"))
                .header("authorization", &auth_value)
                .header("content-range", "bytes 0-4/11")
                .body(Body::from("hello"))
                .expect("request builds"),
        )
        .await
        .expect("first chunk responds");
    assert_eq!(first.status(), StatusCode::OK);
    let first_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(first.into_body(), usize::MAX)
            .await
            .expect("first chunk body reads"),
    )
    .expect("first chunk body parses");
    assert_eq!(first_body["received_bytes"], 5);

    let wrong_offset = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/artifact-uploads/{upload_id}"))
                .header("authorization", &auth_value)
                .header("content-range", "bytes 0-5/11")
                .body(Body::from("hello "))
                .expect("request builds"),
        )
        .await
        .expect("wrong offset responds");
    assert_eq!(wrong_offset.status(), StatusCode::CONFLICT);

    let second = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/artifact-uploads/{upload_id}"))
                .header("authorization", &auth_value)
                .header("content-range", "bytes 5-10/11")
                .body(Body::from(" world"))
                .expect("request builds"),
        )
        .await
        .expect("second chunk responds");
    assert_eq!(second.status(), StatusCode::OK);

    let complete = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/artifact-uploads/{upload_id}/complete"))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("completion responds");
    assert_eq!(complete.status(), StatusCode::OK);
    let complete_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(complete.into_body(), usize::MAX)
            .await
            .expect("completion body reads"),
    )
    .expect("completion body parses");
    let artifact_id = complete_body["artifact"]["id"]
        .as_str()
        .expect("artifact ID is a string");
    let download = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/artifacts/{artifact_id}"))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("download responds");
    assert_eq!(download.status(), StatusCode::OK);
    assert_eq!(
        axum::body::to_bytes(download.into_body(), usize::MAX)
            .await
            .expect("download body reads"),
        "hello world"
    );
    let bad_hash_create = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/artifact-uploads", project.id))
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "kind": "log",
                        "size_bytes": 3,
                        "sha256": "0000000000000000000000000000000000000000000000000000000000000000"
                    })
                    .to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("bad hash session responds");
    let bad_hash_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(bad_hash_create.into_body(), usize::MAX)
            .await
            .expect("bad hash session body reads"),
    )
    .expect("bad hash session body parses");
    let bad_hash_id = bad_hash_body["upload_id"]
        .as_str()
        .expect("bad hash upload ID is a string");
    let bad_hash_chunk = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/artifact-uploads/{bad_hash_id}"))
                .header("authorization", &auth_value)
                .header("content-range", "bytes 0-2/3")
                .body(Body::from("bad"))
                .expect("request builds"),
        )
        .await
        .expect("bad hash chunk responds");
    assert_eq!(bad_hash_chunk.status(), StatusCode::OK);
    let bad_hash_complete = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/artifact-uploads/{bad_hash_id}/complete"))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("bad hash completion responds");
    assert_eq!(bad_hash_complete.status(), StatusCode::CONFLICT);
    let bad_hash_abort = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/artifact-uploads/{bad_hash_id}"))
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("bad hash abort responds");
    assert_eq!(bad_hash_abort.status(), StatusCode::NO_CONTENT);
    let events = database.list_events_after(0).expect("events list reads");
    assert!(events
        .iter()
        .any(|event| event.name == "artifact.upload.created"));
    assert!(events
        .iter()
        .any(|event| event.name == "artifact.upload.completed"));
    tokio::fs::remove_dir_all(root)
        .await
        .expect("project root removes");
    tokio::fs::remove_dir_all(artifact_root)
        .await
        .expect("artifact state root removes");
}

#[tokio::test]
async fn remote_connect_snapshot_and_event_websocket_work() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("remote".to_string(), "/tmp/remote".to_string())
        .expect("project creates");
    let app = router(database.clone());
    let requested_scopes = DEFAULT_PAIR_SCOPES
        .iter()
        .map(|scope| (*scope).to_string())
        .collect::<Vec<_>>();
    let (_, bootstrap_token) = database
        .create_pairing_grant(
            "test-client".to_string(),
            &requested_scopes,
            Utc::now() + ChronoDuration::minutes(5),
        )
        .expect("pairing grant creates");
    let (remote_client, refresh_token) = database
        .exchange_pairing_grant(&bootstrap_token, "test-client", &requested_scopes)
        .expect("pairing exchanges");
    let auth_value = format!("Bearer {refresh_token}");
    let snapshot_response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/snapshot?after=0")
                .header("authorization", &auth_value)
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("snapshot succeeds");
    assert_eq!(snapshot_response.status(), StatusCode::OK);
    let snapshot: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(snapshot_response.into_body(), usize::MAX)
            .await
            .expect("body reads"),
    )
    .expect("snapshot parses");
    assert_eq!(snapshot["projects"][0]["id"], project.id.to_string());

    let connect_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/connect")
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "protocol": PROTOCOL_VERSION,
                        "client_id": remote_client.id,
                        "last_event_seq": 0,
                        "requested_scopes": ["project:read"]
                    })
                    .to_string(),
                ))
                .expect("request builds"),
        )
        .await
        .expect("connect succeeds");
    assert_eq!(connect_response.status(), StatusCode::OK);

    let request_id = Uuid::new_v4();
    let command_body = serde_json::json!({
        "request_id": request_id,
        "command": "ping",
        "payload": {}
    })
    .to_string();
    let first_command = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/commands")
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(command_body.clone()))
                .expect("request builds"),
        )
        .await
        .expect("command succeeds");
    let first_command_body = axum::body::to_bytes(first_command.into_body(), usize::MAX)
        .await
        .expect("command body reads");
    let second_command = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/commands")
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(command_body))
                .expect("request builds"),
        )
        .await
        .expect("replayed command succeeds");
    let second_command_body = axum::body::to_bytes(second_command.into_body(), usize::MAX)
        .await
        .expect("replayed command body reads");
    assert_eq!(first_command_body, second_command_body);

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener binds");
    let address = listener.local_addr().expect("address reads");
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("server runs");
    });
    let (mut websocket, _) = tokio::time::timeout(
        Duration::from_secs(2),
        connect_async({
            let mut request = format!("ws://{address}/api/v1/events/ws?after=0")
                .into_client_request()
                .expect("websocket request builds");
            request.headers_mut().insert(
                "Authorization",
                auth_value.parse().expect("authorization header builds"),
            );
            request
        }),
    )
    .await
    .expect("websocket connect timeout")
    .expect("websocket connects");
    let ready = tokio::time::timeout(Duration::from_secs(2), websocket.next())
        .await
        .expect("ready timeout")
        .expect("ready arrives")
        .expect("message reads");
    let Message::Text(ready) = ready else {
        panic!("expected text ready message");
    };
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&ready).expect("ready parses")["type"],
        "events.ready"
    );
    database
        .create_task(project.id, "streamed task".to_string(), String::new(), None)
        .expect("task creates");
    let event = tokio::time::timeout(Duration::from_secs(2), websocket.next())
        .await
        .expect("event timeout")
        .expect("event arrives")
        .expect("message reads");
    let Message::Text(event) = event else {
        panic!("expected text event message");
    };
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&event).expect("event parses")["type"],
        "event"
    );
    server.abort();
}

#[tokio::test]
async fn event_websocket_reconnect_replays_from_cursor() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("reconnect".to_string(), "/tmp/reconnect".to_string())
        .expect("project creates");
    let (_, refresh_token) = issue_test_client(&database);
    let auth_value = format!("Bearer {refresh_token}");
    let app = router(database.clone());
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener binds");
    let address = listener.local_addr().expect("address reads");
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("server runs");
    });

    let connect_events = |after: i64| {
        let auth_value = auth_value.clone();
        async move {
            let mut request = format!("ws://{address}/api/v1/events/ws?after={after}")
                .into_client_request()
                .expect("websocket request builds");
            request.headers_mut().insert(
                "Authorization",
                auth_value.parse().expect("authorization header builds"),
            );
            tokio_tungstenite::connect_async(request)
                .await
                .expect("websocket connects")
                .0
        }
    };

    let initial_cursor = database.latest_event_sequence().expect("sequence reads");
    let mut websocket = connect_events(initial_cursor).await;
    let ready = websocket
        .next()
        .await
        .expect("ready arrives")
        .expect("ready reads");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&ready.into_text().expect("ready text"))
            .expect("ready parses")["type"],
        "events.ready"
    );
    database
        .create_task(project.id, "first task".to_string(), String::new(), None)
        .expect("first task creates");
    let first_event = tokio::time::timeout(Duration::from_secs(2), websocket.next())
        .await
        .expect("first event timeout")
        .expect("first event arrives")
        .expect("first event reads");
    let first_event: serde_json::Value =
        serde_json::from_str(&first_event.into_text().expect("first event text"))
            .expect("first event parses");
    let first_sequence = first_event["event"]["sequence"]
        .as_i64()
        .expect("first sequence is numeric");
    assert_eq!(first_event["event"]["name"], "task.created");
    websocket.close(None).await.expect("websocket closes");

    database
        .create_task(project.id, "second task".to_string(), String::new(), None)
        .expect("second task creates");
    let mut reconnected = connect_events(first_sequence).await;
    let _ = reconnected
        .next()
        .await
        .expect("reconnect ready arrives")
        .expect("reconnect ready reads");
    let replayed = tokio::time::timeout(Duration::from_secs(2), reconnected.next())
        .await
        .expect("replayed event timeout")
        .expect("replayed event arrives")
        .expect("replayed event reads");
    let replayed: serde_json::Value =
        serde_json::from_str(&replayed.into_text().expect("replayed event text"))
            .expect("replayed event parses");
    assert_eq!(replayed["type"], "event");
    assert_eq!(replayed["event"]["name"], "task.created");
    assert!(
        replayed["event"]["sequence"]
            .as_i64()
            .expect("replayed sequence is numeric")
            > first_sequence
    );
    reconnected
        .close(None)
        .await
        .expect("reconnected websocket closes");
    server.abort();
}

#[tokio::test]
async fn events_endpoint_requires_snapshot_for_an_expired_cursor() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("event-window".to_string(), "/tmp/event-window".to_string())
        .expect("project creates");
    for index in 0..(EVENT_REPLAY_WINDOW + 2) {
        database
            .create_task(
                project.id,
                format!("event task {index}"),
                String::new(),
                None,
            )
            .expect("task creates");
    }
    let (_, token) = issue_test_client(&database);
    let response = router(database)
        .oneshot(
            Request::builder()
                .uri("/api/v1/events?after=0")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("event request builds"),
        )
        .await
        .expect("event response arrives");
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("event body reads"),
    )
    .expect("event body parses");
    assert_eq!(body["snapshot_required"], true);
    assert!(body["oldest_event_seq"].as_i64().unwrap_or_default() > 1);
}

#[cfg(unix)]
#[tokio::test]
async fn terminal_websocket_streams_pty_output() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("terminal".to_string(), "/tmp".to_string())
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
        .create_task(project.id, "terminal task".to_string(), String::new(), None)
        .expect("task creates");
    let run = database
        .create_run(project.id, task.id, bot.id, None)
        .expect("run creates");
    let state = AppState {
        database: database.clone(),
        processes: ProcessManager::default(),
        worktrees: GitWorktreeManager,
        artifact_root: std::env::temp_dir()
            .join(format!("agentd-terminal-artifacts-{}", Uuid::new_v4())),
        artifact_upload_lock: Arc::new(tokio::sync::Mutex::new(())),
    };
    let process_id = state
        .processes
        .spawn_pty(
            Some(run.id),
            "sh",
            &[
                "-c".to_string(),
                "read value; printf terminal-ok; sleep .1".to_string(),
            ],
            ".",
            TerminalSize::default(),
        )
        .await
        .expect("PTY starts");
    let message_events = state
        .processes
        .subscribe(process_id)
        .await
        .expect("process events subscribe");
    spawn_run_message_persister(
        database.clone(),
        state.processes.clone(),
        run.id,
        process_id,
        message_events,
    );
    database
        .update_run(
            run.id,
            run.version,
            agentd_domain::RunStatus::Running,
            Some(process_id),
        )
        .expect("run updates");
    let requested_scopes = DEFAULT_PAIR_SCOPES
        .iter()
        .map(|scope| (*scope).to_string())
        .collect::<Vec<_>>();
    let (_, bootstrap_token) = database
        .create_pairing_grant(
            "terminal-client".to_string(),
            &requested_scopes,
            Utc::now() + ChronoDuration::minutes(5),
        )
        .expect("pairing grant creates");
    let (_, refresh_token) = database
        .exchange_pairing_grant(&bootstrap_token, "terminal-client", &requested_scopes)
        .expect("pairing exchanges");
    let auth_value = format!("Bearer {refresh_token}");
    let app = router_with_state(state);
    let ticket_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/ws-tickets")
                .header("authorization", &auth_value)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"kind": "terminal", "run_id": run.id}).to_string(),
                ))
                .expect("terminal ticket request builds"),
        )
        .await
        .expect("terminal ticket responds");
    let ticket_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(ticket_response.into_body(), usize::MAX)
            .await
            .expect("terminal ticket body reads"),
    )
    .expect("terminal ticket body parses");
    let ticket = ticket_body["ticket"]
        .as_str()
        .expect("terminal ticket is a string")
        .to_string();
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener binds");
    let address = listener.local_addr().expect("address reads");
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("server runs");
    });
    let (mut websocket, _) = tokio::time::timeout(
        Duration::from_secs(2),
        connect_async(format!(
            "ws://{address}/api/v1/runs/{}/terminal?after=0&ticket={ticket}",
            run.id
        )),
    )
    .await
    .expect("websocket connect timeout")
    .expect("websocket connects");
    let ready = websocket
        .next()
        .await
        .expect("terminal ready arrives")
        .expect("terminal ready reads");
    assert!(matches!(ready, Message::Text(_)));
    websocket
        .send(Message::Text(
            serde_json::json!({ "type": "input", "input": "hello\n" })
                .to_string()
                .into(),
        ))
        .await
        .expect("terminal input sends");
    let mut saw_output = false;
    for _ in 0..8 {
        let message = tokio::time::timeout(Duration::from_secs(1), websocket.next())
            .await
            .expect("terminal event timeout")
            .expect("terminal event arrives")
            .expect("terminal event reads");
        if let Message::Text(text) = message {
            let value: serde_json::Value =
                serde_json::from_str(&text).expect("terminal json parses");
            if let Some(data) = value
                .pointer("/event/Output/data")
                .and_then(serde_json::Value::as_array)
            {
                let bytes = data
                    .iter()
                    .filter_map(serde_json::Value::as_u64)
                    .map(|byte| byte as u8)
                    .collect::<Vec<_>>();
                if bytes.windows(11).any(|window| window == b"terminal-ok") {
                    saw_output = true;
                    break;
                }
            }
        }
    }
    assert!(saw_output, "terminal output was not streamed");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(database
        .list_run_messages(run.id)
        .expect("run messages list")
        .iter()
        .any(|message| message.role == agentd_domain::MessageRole::Agent
            && message.body.contains("terminal-ok")));
    server.abort();
}

#[tokio::test]
async fn delivery_endpoint_merges_review_worktree_and_records_states() {
    let root = std::env::temp_dir().join(format!("agentd-server-merge-{}", Uuid::new_v4()));
    tokio::fs::create_dir_all(&root)
        .await
        .expect("project root creates");
    let run_git = |directory: &std::path::Path, args: &[&str]| {
        std::process::Command::new("git")
            .args(["-C", directory.to_str().expect("utf8 path")])
            .args(args)
            .output()
            .expect("git runs")
    };
    assert!(run_git(&root, &["init", "-b", "main"]).status.success());
    tokio::fs::write(root.join("README.md"), "base\n")
        .await
        .expect("initial file writes");
    assert!(run_git(&root, &["add", "."]).status.success());
    assert!(run_git(
        &root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-m",
            "initial",
        ],
    )
    .status
    .success());
    assert!(run_git(&root, &["config", "user.name", "Test"])
        .status
        .success());
    assert!(
        run_git(&root, &["config", "user.email", "test@example.com"])
            .status
            .success()
    );

    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project(
            "merge-project".to_string(),
            root.to_string_lossy().to_string(),
        )
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            "developer".to_string(),
            "worker".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("bot creates");
    let mut task = database
        .create_task(
            project.id,
            "merge task".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    for status in [
        TaskStatus::Ready,
        TaskStatus::Dispatching,
        TaskStatus::Running,
        TaskStatus::Review,
    ] {
        task = database
            .transition_task(task.id, task.version, status)
            .expect("task advances");
    }
    let worktree_path = root
        .parent()
        .expect("parent")
        .join(format!("agentd-server-merge-wt-{}", Uuid::new_v4()));
    let manager = GitWorktreeManager;
    let worktree_info = manager
        .create(&root, &worktree_path, "agentd/server-merge", Some("main"))
        .await
        .expect("worktree creates");
    tokio::fs::write(worktree_info.path.join("feature.txt"), "feature\n")
        .await
        .expect("feature writes");
    assert!(run_git(&worktree_info.path, &["add", "."]).status.success());
    assert!(run_git(
        &worktree_info.path,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-m",
            "feature",
        ],
    )
    .status
    .success());
    let worktree = database
        .create_worktree_record(
            project.id,
            Some(task.id),
            worktree_info.path.to_string_lossy().to_string(),
            "agentd/server-merge".to_string(),
            WorktreeStatus::Review,
        )
        .expect("worktree record creates");
    let (_, refresh_token) = issue_test_client(&database);
    let auth = format!("Bearer {refresh_token}");
    let app = router_with_state(AppState {
        database: database.clone(),
        processes: ProcessManager::default(),
        worktrees: manager.clone(),
        artifact_root: root.join(".artifacts"),
        artifact_upload_lock: Arc::new(tokio::sync::Mutex::new(())),
    });

    let propose = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/tasks/{}/delivery", task.id))
                .header("authorization", &auth)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "expected_version": task.version,
                        "status": "proposed"
                    })
                    .to_string(),
                ))
                .expect("propose request builds"),
        )
        .await
        .expect("propose response arrives");
    assert_eq!(propose.status(), StatusCode::OK);
    let proposed: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(propose.into_body(), usize::MAX)
            .await
            .expect("propose body reads"),
    )
    .expect("propose body parses");
    task = serde_json::from_value(proposed["task"].clone()).expect("proposed task parses");

    let approve = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/tasks/{}/delivery", task.id))
                .header("authorization", &auth)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "expected_version": task.version,
                        "status": "approved"
                    })
                    .to_string(),
                ))
                .expect("approve request builds"),
        )
        .await
        .expect("approve response arrives");
    assert_eq!(approve.status(), StatusCode::OK);
    let approved: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(approve.into_body(), usize::MAX)
            .await
            .expect("approve body reads"),
    )
    .expect("approve body parses");
    task = serde_json::from_value(approved["task"].clone()).expect("approved task parses");

    let merge = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/tasks/{}/merge", task.id))
                .header("authorization", &auth)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "expected_version": task.version,
                        "worktree_id": worktree.id,
                        "allow_protected_branch": true
                    })
                    .to_string(),
                ))
                .expect("merge request builds"),
        )
        .await
        .expect("merge response arrives");
    assert_eq!(merge.status(), StatusCode::OK);
    let merged: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(merge.into_body(), usize::MAX)
            .await
            .expect("merge body reads"),
    )
    .expect("merge body parses");
    assert_eq!(merged["task"]["delivery_status"], "merged");
    assert_eq!(merged["merge"]["source_branch"], "agentd/server-merge");
    let merged_file = tokio::fs::read_to_string(root.join("feature.txt"))
        .await
        .expect("merged file reads");
    assert_eq!(merged_file.replace("\r\n", "\n"), "feature\n");
    assert!(database
        .list_events_after(0)
        .expect("events list reads")
        .iter()
        .any(|event| event.name == "task.delivery_status_changed"));
    manager
        .remove(&root, &worktree_info.path, false)
        .await
        .expect("worktree removes");
    tokio::fs::remove_dir_all(root)
        .await
        .expect("project root removes");
}

#[test]
fn merge_failure_recovery_retries_with_latest_task_version() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project("recovery".to_string(), "/tmp/recovery".to_string())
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
    let mut task = database
        .create_task(
            project.id,
            "recovery task".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    for status in [
        TaskStatus::Ready,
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
        .expect("delivery proposes");
    task = database
        .transition_delivery(task.id, task.version, DeliveryStatus::Approved)
        .expect("delivery approves");
    let merging = database
        .transition_delivery(task.id, task.version, DeliveryStatus::Merging)
        .expect("delivery starts merging");

    recover_merge_failure(&database, merging.id, merging.version - 1)
        .expect("stale recovery retries with latest version");
    assert_eq!(
        database
            .get_task(merging.id)
            .expect("task loads")
            .delivery_status,
        DeliveryStatus::MergeFailed
    );
}

#[tokio::test]
async fn worktree_diff_requires_auth_and_returns_safe_summary() {
    let root = std::env::current_dir().expect("current directory reads");
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("diff".to_string(), root.to_string_lossy().to_string())
        .expect("project creates");
    let worktree = database
        .create_worktree_record(
            project.id,
            None,
            root.to_string_lossy().to_string(),
            "main".to_string(),
            WorktreeStatus::Ready,
        )
        .expect("worktree creates");
    let app = router(database.clone());
    let unauthorized = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/worktrees/{}/diff", worktree.id))
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("response arrives");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    let (_, bootstrap) = database
        .create_pairing_grant(
            "host-only".to_string(),
            &["host:read".to_string()],
            Utc::now() + ChronoDuration::minutes(5),
        )
        .expect("grant creates");
    let (_, host_token) = database
        .exchange_pairing_grant(&bootstrap, "host-only", &["host:read".to_string()])
        .expect("grant exchanges");
    let forbidden = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/worktrees/{}/diff", worktree.id))
                .header("authorization", format!("Bearer {host_token}"))
                .body(Body::empty())
                .expect("forbidden request builds"),
        )
        .await
        .expect("forbidden response arrives");
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    let (_, token) = issue_test_client(&database);
    let response = app
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/worktrees/{}/diff?max_bytes=1",
                    worktree.id
                ))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("authorized request builds"),
        )
        .await
        .expect("authorized response arrives");
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body reads"),
    )
    .expect("body parses");
    assert_eq!(body["protocol"], PROTOCOL_VERSION);
    assert_eq!(body["worktree_id"], worktree.id.to_string());
    assert!(body["branch"].is_string());
    assert!(body["files"].is_array());
    assert!(!body.to_string().contains(root.to_string_lossy().as_ref()));
}

#[tokio::test]
async fn project_tool_bridge_returns_diff_human_questions_and_mcp_config() {
    let root = std::env::current_dir().expect("current directory reads");
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project(
            "tool-bridge".to_string(),
            root.to_string_lossy().to_string(),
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
    let task = database
        .create_task(
            project.id,
            "tool task".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    let ready = database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task ready");
    let (dispatching, run) = database
        .dispatch_task(project.id, ready.id, bot.id, None)
        .expect("task dispatches");
    let worktree = database
        .create_worktree_record(
            project.id,
            Some(task.id),
            root.to_string_lossy().to_string(),
            "main".to_string(),
            WorktreeStatus::Ready,
        )
        .expect("worktree creates");
    let (_, token) = issue_test_client(&database);
    let app = router(database.clone());

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/tools/call", project.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "actor_role": "worker",
                        "bot_id": bot.id,
                        "request": {
                            "tool": "worktree.diff",
                            "project_id": project.id,
                            "worktree_id": worktree.id
                        }
                    })
                    .to_string(),
                ))
                .expect("diff tool request builds"),
        )
        .await
        .expect("diff tool response arrives");
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("diff tool body reads"),
    )
    .expect("diff tool body parses");
    assert_eq!(body["result"]["worktree_id"], worktree.id.to_string());
    assert!(body["result"]["files"].is_array());
    assert!(!body.to_string().contains(root.to_string_lossy().as_ref()));

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/tools/call", project.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "actor_role": "worker",
                        "bot_id": bot.id,
                        "request": {
                            "tool": "human.ask",
                            "project_id": project.id,
                            "task_id": task.id,
                            "question": "Need a decision"
                        }
                    })
                    .to_string(),
                ))
                .expect("human ask request builds"),
        )
        .await
        .expect("human ask response arrives");
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("human ask body reads"),
    )
    .expect("human ask body parses");
    assert_eq!(body["result"]["response"], "message");
    assert_eq!(body["result"]["data"]["message"]["body"], "Need a decision");

    let mcp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/runs/{}/mcp-config", run.id))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("mcp config request builds"),
        )
        .await
        .expect("mcp config response arrives");
    assert_eq!(mcp.status(), StatusCode::OK);
    let mcp_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(mcp.into_body(), usize::MAX)
            .await
            .expect("mcp config body reads"),
    )
    .expect("mcp config body parses");
    assert_eq!(mcp_body["command"], "agentd");
    assert_eq!(mcp_body["role"], "worker");
    assert!(!mcp_body.to_string().contains("data-dir"));
    assert!(!mcp_body.to_string().contains("token"));
    assert!(!mcp_body
        .to_string()
        .contains(root.to_string_lossy().as_ref()));

    let failed = database
        .transition_task(dispatching.id, dispatching.version, TaskStatus::Failed)
        .expect("task fails");
    let retry = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/tasks/{}/retry", failed.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"expected_version": failed.version}).to_string(),
                ))
                .expect("retry request builds"),
        )
        .await
        .expect("retry response arrives");
    assert_eq!(retry.status(), StatusCode::OK);
    let retry_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(retry.into_body(), usize::MAX)
            .await
            .expect("retry body reads"),
    )
    .expect("retry body parses");
    assert_eq!(retry_body["task"]["status"], "ready");
}

fn create_proposed_delivery_fixture(database: &Database, name: &str) -> (ProjectId, BotId, Task) {
    let project = database
        .create_project(name.to_string(), format!("/tmp/{name}"))
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            format!("{name}-bot"),
            "developer".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("bot creates");
    let task = database
        .create_task(
            project.id,
            format!("{name} task"),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    let task = database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task becomes ready");
    let (task, _) = database
        .dispatch_task(project.id, task.id, bot.id, None)
        .expect("task dispatches");
    let task = database
        .transition_task(task.id, task.version, TaskStatus::Running)
        .expect("task becomes running");
    let task = database
        .transition_task(task.id, task.version, TaskStatus::Review)
        .expect("task enters review");
    let task = database
        .transition_delivery(task.id, task.version, DeliveryStatus::Proposed)
        .expect("delivery becomes proposed");
    (project.id, bot.id, task)
}

#[tokio::test]
async fn delivery_evaluate_endpoint_applies_policies_and_rejects_workers() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let app = router(database.clone());
    let (_, _, task) = create_proposed_delivery_fixture(&database, "delivery-policies");
    let (_, token) = issue_test_client(&database);
    let auth = format!("Bearer {token}");

    let cases = [
        ("manual", false, false, false),
        ("auto_after_tests", true, false, false),
        ("auto_after_review", false, true, false),
        ("coordinator_decides", false, false, true),
    ];
    for (policy, tests_passed, review_approved, coordinator_recommends_approval) in cases {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/tasks/{}/delivery/evaluate", task.id))
                    .header("authorization", &auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "expected_version": task.version,
                            "project_policy": policy,
                            "tests_passed": tests_passed,
                            "review_approved": review_approved,
                            "coordinator_recommends_approval": coordinator_recommends_approval,
                            "actor_role": "authorized_user"
                        })
                        .to_string(),
                    ))
                    .expect("evaluation request builds"),
            )
            .await
            .expect("evaluation responds");
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("evaluation body reads"),
        )
        .expect("evaluation body parses");
        assert_eq!(body["effective_policy"], policy);
        assert_eq!(body["decision"], "approve");
        assert_eq!(body["applied"], false);
    }

    let worker_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/tasks/{}/delivery/evaluate", task.id))
                .header("authorization", &auth)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "expected_version": task.version,
                        "project_policy": "auto_after_tests",
                        "tests_passed": true,
                        "actor_role": "worker"
                    })
                    .to_string(),
                ))
                .expect("worker evaluation request builds"),
        )
        .await
        .expect("worker evaluation responds");
    assert_eq!(worker_response.status(), StatusCode::OK);
    let worker_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(worker_response.into_body(), usize::MAX)
            .await
            .expect("worker evaluation body reads"),
    )
    .expect("worker evaluation body parses");
    assert!(worker_body["decision"]["deny"]["reason"]
        .as_str()
        .expect("worker denial reason")
        .contains("workers"));

    let applied_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/tasks/{}/delivery/evaluate", task.id))
                .header("authorization", &auth)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "expected_version": task.version,
                        "project_policy": "manual",
                        "actor_role": "authorized_user",
                        "apply_if_approved": true
                    })
                    .to_string(),
                ))
                .expect("apply evaluation request builds"),
        )
        .await
        .expect("apply evaluation responds");
    assert_eq!(applied_response.status(), StatusCode::OK);
    let applied_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(applied_response.into_body(), usize::MAX)
            .await
            .expect("apply evaluation body reads"),
    )
    .expect("apply evaluation body parses");
    assert_eq!(applied_body["applied"], true);
    assert_eq!(applied_body["task"]["delivery_status"], "approved");
    assert_eq!(
        database
            .get_task(task.id)
            .expect("updated task loads")
            .delivery_status,
        DeliveryStatus::Approved
    );

    let stale_response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/tasks/{}/delivery/evaluate", task.id))
                .header("authorization", &auth)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "expected_version": task.version,
                        "project_policy": "manual",
                        "actor_role": "authorized_user",
                        "apply_if_approved": true
                    })
                    .to_string(),
                ))
                .expect("stale evaluation request builds"),
        )
        .await
        .expect("stale evaluation responds");
    assert_eq!(stale_response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn delivery_evaluation_uses_persisted_policies_when_omitted() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let (project_id, _, task) = create_proposed_delivery_fixture(&database, "persisted-policy");
    let project = database.get_project(project_id).expect("project loads");
    let project = database
        .update_project_merge_policy(project.id, project.version, MergePolicy::AutoAfterTests)
        .expect("project policy updates");
    let (_, token) = issue_test_client(&database);
    let response = router(database.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/tasks/{}/delivery/evaluate", task.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "expected_version": task.version,
                        "tests_passed": true,
                        "actor_role": "authorized_user"
                    })
                    .to_string(),
                ))
                .expect("evaluation request builds"),
        )
        .await
        .expect("evaluation responds");
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("evaluation body reads"),
    )
    .expect("evaluation body parses");
    assert_eq!(body["effective_policy"], "auto_after_tests");
    assert_eq!(body["decision"], "approve");
    assert_eq!(project.merge_policy, MergePolicy::AutoAfterTests);
}

#[tokio::test]
async fn schedule_provision_creates_and_binds_managed_worktree() {
    let root = std::env::temp_dir().join(format!("agentd-schedule-provision-{}", Uuid::new_v4()));
    tokio::fs::create_dir_all(&root)
        .await
        .expect("project root creates");
    let run_git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(["-C", root.to_str().expect("utf8 root")])
            .args(args)
            .output()
            .expect("git runs")
    };
    assert!(run_git(&["init", "-b", "main"]).status.success());
    std::fs::write(root.join("README.md"), "initial\n").expect("file writes");
    assert!(run_git(&["add", "."]).status.success());
    assert!(run_git(&[
        "-c",
        "user.name=agentd-test",
        "-c",
        "user.email=agentd-test@example.com",
        "commit",
        "-m",
        "initial",
    ])
    .status
    .success());

    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project(
            "Schedule Project".to_string(),
            root.to_string_lossy().to_string(),
        )
        .expect("project creates");
    let coordinator = database
        .create_bot(
            project.id,
            "coordinator".to_string(),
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
            "Implement Feature".to_string(),
            String::new(),
            Some(worker.id),
        )
        .expect("task creates");
    database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task becomes ready");
    let (_, token) = issue_test_client(&database);
    let response = router(database.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/projects/{}/schedule-provision",
                    project.id
                ))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "coordinator_bot_id": coordinator.id,
                        "base_branch": "main"
                    })
                    .to_string(),
                ))
                .expect("schedule request builds"),
        )
        .await
        .expect("schedule responds");
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("schedule body reads"),
    )
    .expect("schedule body parses");
    assert_eq!(body["dispatched"].as_array().map(Vec::len), Some(1));
    assert!(body["dispatched"][0].get("worktree_error").is_none());
    let run = database
        .list_runs(project.id)
        .expect("runs list")
        .pop()
        .unwrap();
    let worktree_path = run.worktree_path.clone().expect("run binds worktree");
    assert!(worktree_path.contains(".agentd-worktrees"));
    assert_eq!(
        database
            .list_worktrees(project.id)
            .expect("worktrees list")
            .len(),
        1
    );
    let worktree = database.list_worktrees(project.id).expect("worktrees list")[0].clone();
    assert!(worktree.branch.starts_with("agentd/schedule-project/"));
    assert_eq!(worktree.status, WorktreeStatus::Ready);
    GitWorktreeManager
        .remove(&root, &worktree.path, false)
        .await
        .expect("managed worktree removes");
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn project_tools_endpoints_enforce_scope_role_and_project() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("tools-api".to_string(), "/tmp/tools-api".to_string())
        .expect("project creates");
    let other_project = database
        .create_project("tools-other".to_string(), "/tmp/tools-other".to_string())
        .expect("other project creates");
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
            "tool task".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    let (_, token) = issue_test_client(&database);
    let app = router(database.clone());

    let listed = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/projects/{}/tools", project.id))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("list request builds"),
        )
        .await
        .expect("list response arrives");
    assert_eq!(listed.status(), StatusCode::OK);
    let listed_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(listed.into_body(), usize::MAX)
            .await
            .expect("list body reads"),
    )
    .expect("list body parses");
    assert!(listed_body["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .any(|tool| tool["name"] == "task.list"));

    let scoped_token = issue_scoped_test_client(&database, &["host:read"]);
    let missing_scope = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/projects/{}/tools", project.id))
                .header("authorization", format!("Bearer {scoped_token}"))
                .body(Body::empty())
                .expect("scope request builds"),
        )
        .await
        .expect("scope response arrives");
    assert_eq!(missing_scope.status(), StatusCode::FORBIDDEN);

    let project_read_token = issue_scoped_test_client(&database, &["project:read"]);
    let create_without_scope = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/tools/call", project.id))
                .header("authorization", format!("Bearer {project_read_token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "actor_role": "authorized_user",
                        "request": {
                            "tool": "task.create",
                            "project_id": project.id,
                            "title": "should be denied"
                        }
                    })
                    .to_string(),
                ))
                .expect("create scope request builds"),
        )
        .await
        .expect("create scope response arrives");
    assert_eq!(create_without_scope.status(), StatusCode::FORBIDDEN);

    let listed_worker = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/projects/{}/tools?role=worker&bot_id={}",
                    project.id, bot.id
                ))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("worker list request builds"),
        )
        .await
        .expect("worker list response arrives");
    assert_eq!(listed_worker.status(), StatusCode::OK);

    let list_call = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/tools/call", project.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "actor_role": "authorized_user",
                        "request": {"tool": "task.list", "project_id": project.id}
                    })
                    .to_string(),
                ))
                .expect("tool call request builds"),
        )
        .await
        .expect("tool call response arrives");
    assert_eq!(list_call.status(), StatusCode::OK);
    let list_call_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(list_call.into_body(), usize::MAX)
            .await
            .expect("tool call body reads"),
    )
    .expect("tool call body parses");
    assert_eq!(list_call_body["result"]["response"], "tasks");

    let worker_denied = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/tools/call", project.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "actor_role": "worker",
                        "bot_id": bot.id,
                        "request": {
                            "tool": "task.update",
                            "project_id": project.id,
                            "task_id": task.id,
                            "expected_version": task.version,
                            "status": "completed"
                        }
                    })
                    .to_string(),
                ))
                .expect("worker call request builds"),
        )
        .await
        .expect("worker call response arrives");
    assert_eq!(worker_denied.status(), StatusCode::FORBIDDEN);

    let worker_schedule_denied = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/tools/call", project.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "actor_role": "worker",
                        "bot_id": bot.id,
                        "request": {
                            "tool": "project.schedule",
                            "project_id": project.id,
                            "coordinator_bot_id": bot.id
                        }
                    })
                    .to_string(),
                ))
                .expect("worker schedule request builds"),
        )
        .await
        .expect("worker schedule response arrives");
    assert_eq!(worker_schedule_denied.status(), StatusCode::FORBIDDEN);

    let cross_project = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/tools/call", project.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "actor_role": "authorized_user",
                        "request": {"tool": "project.read", "project_id": other_project.id}
                    })
                    .to_string(),
                ))
                .expect("cross-project call builds"),
        )
        .await
        .expect("cross-project response arrives");
    assert_eq!(cross_project.status(), StatusCode::FORBIDDEN);
}

#[test]
fn worktree_create_duplicate_request_reuses_operation() {
    let database = Database::open_in_memory().expect("database opens");
    let request_id = Uuid::new_v4();
    let first = database
        .create_or_get_operation(
            request_id,
            "worktree.create",
            serde_json::json!({"worktree_id":"w1"}),
        )
        .expect("operation creates");
    let second = database
        .create_or_get_operation(
            request_id,
            "worktree.create",
            serde_json::json!({"worktree_id":"w2"}),
        )
        .expect("operation reuses");
    assert_eq!(first.id, second.id);
    assert_eq!(first.intent_json, second.intent_json);
}

#[test]
fn git_push_failure_transitions_operation_to_failed() {
    let database = Database::open_in_memory().expect("database opens");
    let operation = database
        .create_or_get_operation(
            Uuid::new_v4(),
            "git.push",
            serde_json::json!({"project_id":"p1"}),
        )
        .expect("operation creates");
    let claimed = database
        .claim_operation(operation.id, operation.version)
        .expect("operation claims");
    let failed = database
        .fail_operation(claimed.id, claimed.version, "git_push_failed")
        .expect("operation fails");
    assert_eq!(failed.status, agentd_storage::OperationStatus::Failed);
    assert_eq!(failed.error_code.as_deref(), Some("git_push_failed"));
}

#[test]
fn command_operation_intent_redacts_free_form_command_text() {
    let database = Database::open_in_memory().expect("database opens");
    let token = "secret-token-value";
    let name = super::commands::safe_command_name(&format!("run.stop {token}"));
    let operation = database
        .create_or_get_operation(
            Uuid::new_v4(),
            format!("command.{name}"),
            serde_json::json!({"command": name}),
        )
        .expect("operation creates");
    assert!(!operation.intent_json.contains(token));
    assert!(!operation.kind.contains(token));
}

#[test]
fn missing_process_is_recorded_as_needs_reconcile_without_launching() {
    let database = Database::open_in_memory().expect("database opens");
    let project = database
        .create_project("reconcile".to_string(), "/tmp".to_string())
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
            "reconcile task".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    let task = database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task ready");
    let (_, run) = database
        .dispatch_task(project.id, task.id, bot.id, None)
        .expect("run dispatches");
    let process_id = Uuid::new_v4();
    super::runs::mark_process_needs_reconcile(&database, run.id, process_id, "process_lost");
    let operation = database
        .get_operation_by_request_id(super::derived_request_id(run.id, "run.reconcile"))
        .expect("reconcile operation reads")
        .expect("reconcile operation exists");
    assert_eq!(
        operation.status,
        agentd_storage::OperationStatus::NeedsReconcile
    );
    assert_eq!(operation.error_code.as_deref(), Some("process_lost"));
    assert_eq!(
        database.get_run(run.id).expect("run reads").process_id,
        None
    );
}

#[cfg(unix)]
#[tokio::test]
async fn run_start_and_stop_duplicate_requests_reuse_receipts_without_respawn() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("run-intent".to_string(), "/tmp".to_string())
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
            "run intent task".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    let task = database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task ready");
    let (_, run) = database
        .dispatch_task(project.id, task.id, bot.id, None)
        .expect("run dispatches");
    let (_, token) = issue_test_client(&database);
    let processes = ProcessManager::default();
    let app = router_with_state(AppState {
        database: database.clone(),
        processes: processes.clone(),
        worktrees: GitWorktreeManager,
        artifact_root: std::env::temp_dir().join(format!("agentd-run-intent-{}", Uuid::new_v4())),
        artifact_upload_lock: Arc::new(tokio::sync::Mutex::new(())),
    });
    let request_id = Uuid::new_v4();
    let start_body = serde_json::json!({
        "request_id": request_id,
        "command": "sh",
        "args": ["-c", "sleep 2"]
    });
    let first = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/runs/{}/start", run.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(start_body.to_string()))
                .expect("start request builds"),
        )
        .await
        .expect("start response arrives");
    assert_eq!(first.status(), StatusCode::CREATED);
    let first_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(first.into_body(), usize::MAX)
            .await
            .expect("start body reads"),
    )
    .expect("start body parses");
    let first_process = first_body["process_id"].clone();
    let second = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/runs/{}/start", run.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(start_body.to_string()))
                .expect("duplicate start request builds"),
        )
        .await
        .expect("duplicate start response arrives");
    assert_eq!(second.status(), StatusCode::OK);
    let second_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(second.into_body(), usize::MAX)
            .await
            .expect("duplicate start body reads"),
    )
    .expect("duplicate start body parses");
    assert_eq!(second_body["operation_id"], first_body["operation_id"]);
    assert_eq!(second_body["process_id"], first_process);
    assert_eq!(processes.active_count(), 1);

    let stop_request_id = Uuid::new_v4();
    let stop_request = |app: Router| {
        app.oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/runs/{}/stop", run.id))
                .header("authorization", format!("Bearer {token}"))
                .header("x-request-id", stop_request_id.to_string())
                .body(Body::empty())
                .expect("stop request builds"),
        )
    };
    let stopped = stop_request(app.clone())
        .await
        .expect("stop response arrives");
    assert_eq!(stopped.status(), StatusCode::OK);
    let stopped_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(stopped.into_body(), usize::MAX)
            .await
            .expect("stop body reads"),
    )
    .expect("stop body parses");
    let stopped_again = stop_request(app)
        .await
        .expect("duplicate stop response arrives");
    assert_eq!(stopped_again.status(), StatusCode::OK);
    let stopped_again_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(stopped_again.into_body(), usize::MAX)
            .await
            .expect("duplicate stop body reads"),
    )
    .expect("duplicate stop body parses");
    assert_eq!(
        stopped_again_body["operation_id"],
        stopped_body["operation_id"]
    );
    assert_eq!(
        database.get_run(run.id).expect("run reads").status,
        agentd_domain::RunStatus::Cancelled
    );
    processes.shutdown().await;
}

fn output_persistence_test_run(database: &Database) -> agentd_domain::BotRun {
    let project = database
        .create_project(
            "output-persistence".to_string(),
            "/tmp/output-persistence".to_string(),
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
    let task = database
        .create_task(
            project.id,
            "output persistence task".to_string(),
            String::new(),
            Some(bot.id),
        )
        .expect("task creates");
    let task = database
        .transition_task(task.id, task.version, TaskStatus::Ready)
        .expect("task becomes ready");
    let (_, run) = database
        .dispatch_task(project.id, task.id, bot.id, None)
        .expect("run dispatches");
    run
}

fn output_persistence_test_chunk(sequence: u64, data: &[u8]) -> OutputChunk {
    OutputChunk {
        process_id: Uuid::new_v4(),
        run_id: None,
        stream: OutputStream::Pty,
        sequence,
        data: data.to_vec(),
        occurred_at: Utc::now(),
    }
}

#[test]
fn output_persistence_failure_records_safe_idempotent_marker_and_keeps_run_status() {
    let database = Database::open_in_memory().expect("database opens");
    let run = output_persistence_test_run(&database);
    let starting = database
        .update_run(
            run.id,
            run.version,
            agentd_domain::RunStatus::Starting,
            Some(Uuid::new_v4()),
        )
        .expect("run starts");
    let running = database
        .update_run(
            starting.id,
            starting.version,
            agentd_domain::RunStatus::Running,
            starting.process_id,
        )
        .expect("run becomes active");
    let terminal = database
        .update_run(
            running.id,
            running.version,
            agentd_domain::RunStatus::Completed,
            running.process_id,
        )
        .expect("run completes");

    // Force the Agent-message write down the controlled failure path while
    // keeping a valid run available for the marker itself.
    let secret_output = b"TOKEN=super-secret /home/private/project/output.txt";
    super::runs::persist_agent_output_forced_failure(
        &database,
        terminal.id,
        output_persistence_test_chunk(7, secret_output),
    );
    let events_after_first_failure = database
        .list_events_after(0)
        .expect("events after first failure")
        .len();
    super::runs::persist_agent_output_forced_failure(
        &database,
        terminal.id,
        output_persistence_test_chunk(7, secret_output),
    );

    let messages = database
        .list_run_messages(terminal.id)
        .expect("run messages list");
    let markers = messages
        .iter()
        .filter(|message| {
            message.role == MessageRole::System && message.body == RUN_OUTPUT_ERROR_BODY
        })
        .collect::<Vec<_>>();
    assert_eq!(markers.len(), 1);
    assert_eq!(markers[0].source_sequence, Some(7));
    assert_eq!(
        database
            .list_events_after(0)
            .expect("events after duplicate failure")
            .len(),
        events_after_first_failure
    );
    assert_eq!(
        database.get_run(terminal.id).expect("run reloads").status,
        agentd_domain::RunStatus::Completed
    );

    let event_text = database
        .list_events_after(0)
        .expect("events list")
        .into_iter()
        .map(|event| event.payload.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(!event_text.contains("super-secret"));
    assert!(!event_text.contains("/home/private/project/output.txt"));
    assert!(!messages
        .iter()
        .any(|message| message.body.contains("super-secret")));
    assert!(!messages
        .iter()
        .any(|message| message.body.contains("/home/private/project/output.txt")));

    // A later chunk remains persistable, and the failed chunk stays available
    // to terminal replay instead of terminating the persister loop.
    super::runs::persist_agent_output(
        &database,
        terminal.id,
        output_persistence_test_chunk(2, b"subsequent output"),
    );
    let messages = database
        .list_run_messages(terminal.id)
        .expect("run messages after subsequent chunk");
    assert!(messages.iter().any(|message| {
        message.role == MessageRole::Agent
            && message.source_sequence == Some(2)
            && message.body == "subsequent output"
    }));
    assert_eq!(
        messages
            .iter()
            .filter(|message| message.body == RUN_OUTPUT_ERROR_BODY)
            .count(),
        1
    );
}

#[test]
fn output_persistence_reconcile_marker_is_idempotent_and_redacted() {
    let database = Database::open_in_memory().expect("database opens");
    let run = output_persistence_test_run(&database);
    super::runs::record_output_persistence_needs_reconcile(&database, run.id, 17);
    let first = database
        .get_operation_by_request_id(super::derived_request_id(run.id, "run.output-persist"))
        .expect("output persistence operation reads")
        .expect("output persistence operation exists");
    assert_eq!(
        first.status,
        agentd_storage::OperationStatus::NeedsReconcile
    );
    assert_eq!(
        first.error_code.as_deref(),
        Some("run_output_persist_failed")
    );
    assert!(!first.intent_json.contains("/tmp/output-persistence"));
    assert!(!first.intent_json.contains("secret"));
    let event_count = database
        .list_events_after(0)
        .expect("events after reconcile marker")
        .len();

    super::runs::record_output_persistence_needs_reconcile(&database, run.id, 18);
    let second = database
        .get_operation_by_request_id(super::derived_request_id(run.id, "run.output-persist"))
        .expect("output persistence operation rereads")
        .expect("output persistence operation remains");
    assert_eq!(second.id, first.id);
    assert_eq!(second.status, first.status);
    assert_eq!(
        database
            .list_events_after(0)
            .expect("events after duplicate reconcile marker")
            .len(),
        event_count
    );
    assert_eq!(
        database.get_run(run.id).expect("run remains queued").status,
        agentd_domain::RunStatus::Queued
    );
}
#[tokio::test]
async fn memory_proposal_http_lifecycle_is_scoped_idempotent_and_redacted() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("proposal-api".to_string(), "/tmp/proposal-api".to_string())
        .expect("project creates");
    let other_project = database
        .create_project(
            "other-proposal-api".to_string(),
            "/tmp/other-proposal-api".to_string(),
        )
        .expect("other project creates");
    let bot = database
        .create_bot(
            project.id,
            "primary".to_string(),
            "worker".to_string(),
            agentd_domain::AgentKind::Codex,
            String::new(),
        )
        .expect("bot creates");
    let second_bot = database
        .create_bot(
            project.id,
            "second".to_string(),
            "worker".to_string(),
            agentd_domain::AgentKind::Codex,
            String::new(),
        )
        .expect("second bot creates");
    let other_bot = database
        .create_bot(
            other_project.id,
            "other".to_string(),
            "worker".to_string(),
            agentd_domain::AgentKind::Codex,
            String::new(),
        )
        .expect("other bot creates");
    let (_client_id, token) = issue_test_client(&database);
    let read_token = issue_scoped_test_client(&database, &["project:read"]);
    let run_token = issue_scoped_test_client(&database, &["run:control"]);
    let app = router(database.clone());
    let request_id = Uuid::new_v4();
    let proposal_request = serde_json::json!({
        "id": Uuid::new_v4(),
        "request_id": request_id,
        "bot_id": bot.id,
        "summary": "remember the proposal",
        "content": "private fact /tmp/private\u{0007}",
        "source_marker": "run output\nline",
    });
    let create = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/memory-proposals", project.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(proposal_request.to_string()))
                .expect("proposal create request builds"),
        )
        .await
        .expect("proposal create response arrives");
    assert_eq!(create.status(), StatusCode::CREATED);
    let create_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(create.into_body(), usize::MAX)
            .await
            .expect("proposal create body reads"),
    )
    .expect("proposal create body parses");
    let proposal_id = create_body["proposal"]["id"]
        .as_str()
        .and_then(|value| Uuid::parse_str(value).ok())
        .expect("proposal id returns");
    assert_eq!(create_body["proposal"]["version"], 1);
    assert!(create_body["proposal"].get("content").is_none());

    let duplicate = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/memory-proposals", project.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(proposal_request.to_string()))
                .expect("duplicate proposal request builds"),
        )
        .await
        .expect("duplicate proposal response arrives");
    assert_eq!(duplicate.status(), StatusCode::CREATED);
    let duplicate_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(duplicate.into_body(), usize::MAX)
            .await
            .expect("duplicate proposal body reads"),
    )
    .expect("duplicate proposal body parses");
    assert_eq!(duplicate_body["proposal"]["id"], proposal_id.to_string());

    let mismatched_request = serde_json::json!({
        "request_id": request_id,
        "bot_id": second_bot.id,
        "summary": "different scope",
        "content": "private fact /tmp/private",
    });
    let mismatched = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/memory-proposals", project.id))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(mismatched_request.to_string()))
                .expect("mismatched proposal request builds"),
        )
        .await
        .expect("mismatched proposal response arrives");
    assert_eq!(mismatched.status(), StatusCode::CONFLICT);
    let mismatched_body = axum::body::to_bytes(mismatched.into_body(), usize::MAX)
        .await
        .expect("mismatched proposal body reads");
    assert!(!String::from_utf8_lossy(&mismatched_body).contains("private fact"));

    let cross_project = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v1/projects/{}/memory-proposals",
                    other_project.id
                ))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(proposal_request.to_string()))
                .expect("cross-project proposal request builds"),
        )
        .await
        .expect("cross-project proposal response arrives");
    assert_eq!(cross_project.status(), StatusCode::FORBIDDEN);

    let read_list = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/projects/{}/memory-proposals", project.id))
                .header("authorization", format!("Bearer {read_token}"))
                .body(Body::empty())
                .expect("proposal list request builds"),
        )
        .await
        .expect("proposal list response arrives");
    assert_eq!(read_list.status(), StatusCode::OK);
    let read_list_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(read_list.into_body(), usize::MAX)
            .await
            .expect("proposal list body reads"),
    )
    .expect("proposal list body parses");
    assert_eq!(read_list_body["proposals"].as_array().unwrap().len(), 1);
    assert!(read_list_body["proposals"][0].get("content").is_none());

    let read_create = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/memory-proposals", project.id))
                .header("authorization", format!("Bearer {read_token}"))
                .header("content-type", "application/json")
                .body(Body::from(proposal_request.to_string()))
                .expect("read-only create request builds"),
        )
        .await
        .expect("read-only create response arrives");
    assert_eq!(read_create.status(), StatusCode::FORBIDDEN);

    let run_create_request = serde_json::json!({
        "request_id": Uuid::new_v4(),
        "bot_id": bot.id,
        "summary": "run-created proposal",
        "content": "run-created fact",
    });
    let run_create = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{}/memory-proposals", project.id))
                .header("authorization", format!("Bearer {run_token}"))
                .header("content-type", "application/json")
                .body(Body::from(run_create_request.to_string()))
                .expect("run scope create request builds"),
        )
        .await
        .expect("run scope create response arrives");
    assert_eq!(run_create.status(), StatusCode::CREATED);

    let get = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/memory-proposals/{proposal_id}"))
                .header("authorization", format!("Bearer {read_token}"))
                .body(Body::empty())
                .expect("proposal get request builds"),
        )
        .await
        .expect("proposal get response arrives");
    assert_eq!(get.status(), StatusCode::OK);
    let get_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(get.into_body(), usize::MAX)
            .await
            .expect("proposal get body reads"),
    )
    .expect("proposal get body parses");
    assert_eq!(get_body["proposal"]["content"], "private fact /tmp/private");

    let conflict_request_id = Uuid::new_v4();
    let conflict = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/memory-proposals/{proposal_id}/accept"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "request_id": conflict_request_id,
                        "expected_version": 2,
                    })
                    .to_string(),
                ))
                .expect("proposal conflict request builds"),
        )
        .await
        .expect("proposal conflict response arrives");
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let conflict_body = axum::body::to_bytes(conflict.into_body(), usize::MAX)
        .await
        .expect("proposal conflict body reads");
    let conflict_text = String::from_utf8_lossy(&conflict_body);
    assert!(conflict_text.contains("expected_version=2"));
    assert!(conflict_text.contains("current_version=1"));
    assert!(!conflict_text.contains("private fact"));

    let accept_request_id = Uuid::new_v4();
    let accept_body = serde_json::json!({
        "request_id": accept_request_id,
        "expected_version": 1,
    });
    let accepted = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/memory-proposals/{proposal_id}/accept"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(accept_body.to_string()))
                .expect("proposal accept request builds"),
        )
        .await
        .expect("proposal accept response arrives");
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(accepted.into_body(), usize::MAX)
            .await
            .expect("proposal accept body reads"),
    )
    .expect("proposal accept body parses");
    assert_eq!(accepted_body["proposal"]["state"], "accepted");
    assert_eq!(accepted_body["proposal"]["version"], 2);
    let memory_after_accept = database
        .get_bot(bot.id)
        .expect("bot reads after proposal accept")
        .memory_markdown;
    assert!(memory_after_accept.contains("private fact /tmp/private"));

    let accepted_again = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/memory-proposals/{proposal_id}/accept"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(accept_body.to_string()))
                .expect("proposal accept retry request builds"),
        )
        .await
        .expect("proposal accept retry response arrives");
    assert_eq!(accepted_again.status(), StatusCode::OK);
    let accepted_again_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(accepted_again.into_body(), usize::MAX)
            .await
            .expect("proposal accept retry body reads"),
    )
    .expect("proposal accept retry body parses");
    assert_eq!(
        accepted_again_body["operation_id"],
        accepted_body["operation_id"]
    );
    assert_eq!(
        database
            .get_bot(bot.id)
            .expect("bot reads after proposal retry")
            .memory_markdown,
        memory_after_accept
    );

    let read_accept = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/memory-proposals/{proposal_id}/accept"))
                .header("authorization", format!("Bearer {read_token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "request_id": Uuid::new_v4(),
                        "expected_version": 2,
                    })
                    .to_string(),
                ))
                .expect("read-only accept request builds"),
        )
        .await
        .expect("read-only accept response arrives");
    assert_eq!(read_accept.status(), StatusCode::FORBIDDEN);

    for event in database.list_events_after(0).expect("events list") {
        if event.name.starts_with("memory_proposal.") || event.name == "bot.memory_updated" {
            let payload = event.payload.to_string();
            assert!(!payload.contains("private fact"));
            assert!(!payload.contains("/tmp/private"));
            assert!(!payload.chars().any(char::is_control));
        }
    }

    let _ = other_bot;
}

#[tokio::test]
async fn dispatch_api_matrix_returns_bounded_receipts_and_is_idempotent() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("dispatch".into(), "/tmp/dispatch".into())
        .expect("project");
    let bot = database
        .create_bot(
            project.id,
            "worker".into(),
            "worker".into(),
            Default::default(),
            "".into(),
        )
        .expect("bot");
    let message = database
        .create_message(project.id, None, None, None, "@worker secret prompt".into())
        .expect("message");
    let (_, token) = issue_test_client(&database);
    let request_id = Uuid::new_v4();
    let payload = serde_json::json!({"request_id":request_id,"message_id":message.id,"mentions":[{"bot_id":bot.id,"name":"worker","syntax":"@worker"}]});
    let app = router(database.clone());
    let call = |uri: String, body: serde_json::Value| {
        let app = app.clone();
        let token = token.clone();
        async move {
            app.oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
        }
    };
    let first = call(
        format!("/api/v1/projects/{}/dispatch", project.id),
        payload.clone(),
    )
    .await;
    assert_eq!(first.status(), StatusCode::OK);
    let duplicate = call(
        format!("/api/v1/projects/{}/dispatch", project.id),
        payload.clone(),
    )
    .await;
    assert_eq!(duplicate.status(), StatusCode::OK);
    let retry = call(
        format!("/api/v1/projects/{}/dispatch/retry", project.id),
        payload,
    )
    .await;
    assert_eq!(retry.status(), StatusCode::OK);
    let unknown = call(format!("/api/v1/projects/{}/dispatch", project.id), serde_json::json!({"request_id":Uuid::new_v4(),"message_id":message.id,"mentions":[{"syntax":"@missing","ordinal":0}]})).await;
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(unknown.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["receipts"][0]["delivery"]["code"], "unknown_mention");
    assert!(body.to_string().find("secret prompt").is_none());
}
