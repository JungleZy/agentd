use super::*;
use reqwest::StatusCode;
use serde_json::json;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;

#[tokio::test]
async fn control_plane_methods_build_delivery_and_tool_requests() {
    use axum::{
        routing::{get, patch, post},
        Json, Router,
    };
    use serde_json::json;

    let task_id = Uuid::new_v4();
    let project_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let app = Router::new()
        .route(
            "/api/v1/runs/{run_id}/mcp-config",
            get(|| async { Json(json!({"protocol": 1, "command": "agentd"})) }),
        )
        .route(
            "/api/v1/runs/{run_id}/start-agent",
            post(
                |request: axum::extract::Json<serde_json::Value>| async move {
                    Json(json!({
                        "protocol": 1,
                        "model": request.0.get("model").cloned(),
                        "auto_attach_mcp": request.0.get("auto_attach_mcp").cloned(),
                        "request_id": request.0.get("request_id").cloned(),
                    }))
                },
            ),
        )
        .route(
            "/api/v1/runs/{run_id}/restart",
            post(|| async { Json(json!({"protocol": 1, "restarted": true})) }),
        )
        .route(
            "/api/v1/tasks/{task_id}/retry",
            post(|| async { Json(json!({"task": {"status": "ready"}})) }),
        )
        .route(
            "/api/v1/tasks/{task_id}/delivery/evaluate",
            post(|| async { Json(json!({"protocol": 1, "applied": false})) }),
        )
        .route(
            "/api/v1/projects/{project_id}/policy",
            patch(|| async { Json(json!({"project": {"merge_policy": "manual"}})) }),
        )
        .route(
            "/api/v1/projects/{project_id}/worktree-root",
            patch(|| async { Json(json!({"project": {"worktree_root": null}})) }),
        )
        .route(
            "/api/v1/outbox",
            get(|| async { Json(json!({"effects": []})) }),
        )
        .route(
            "/api/v1/tasks/{task_id}/policy",
            patch(|| async { Json(json!({"task": {"merge_policy_override": null}})) }),
        )
        .route(
            "/api/v1/projects/{project_id}/schedule-provision",
            post(|| async { Json(json!({"dispatched": [], "blocked": []})) }),
        )
        .route(
            "/api/v1/projects/{project_id}/tools",
            get(|| async { Json(json!({"protocol": 1, "tools": []})) }),
        )
        .route(
            "/api/v1/projects/{project_id}/tools/call",
            post(|| async { Json(json!({"protocol": 1, "response": {"ok": true}})) }),
        );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("listener binds");
    let address = listener.local_addr().expect("address reads");
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let client = RemoteClient::from_metadata(
        RemoteClientMetadata {
            protocol: PROTOCOL_VERSION,
            base_url: format!("http://127.0.0.1:{}/", address.port()),
            client_id: Uuid::new_v4(),
            host_id: Uuid::new_v4(),
        },
        "refresh-token",
    )
    .expect("remote metadata creates");
    let evaluated = client
        .evaluate_task_delivery(task_id, &json!({"expected_version": 1}))
        .await
        .expect("delivery evaluation request succeeds");
    assert_eq!(evaluated["protocol"], 1);
    let mcp_config = client
        .run_mcp_config(run_id)
        .await
        .expect("run MCP config request succeeds");
    assert_eq!(mcp_config["command"], "agentd");
    let started = client
        .start_agent(
            run_id,
            StartAgentRequest {
                model: Some("o4-mini".to_string()),
                auto_attach_mcp: true,
                ..StartAgentRequest::default()
            },
        )
        .await
        .expect("start-agent request succeeds");
    assert_eq!(started["model"], "o4-mini");
    assert_eq!(started["auto_attach_mcp"], true);
    let launch_request_id = Uuid::new_v4();
    let started_with_request_id = client
        .start_agent_with_options_and_request_id(
            run_id,
            launch_request_id,
            None,
            &[],
            None,
            None,
            false,
            &[],
        )
        .await
        .expect("start-agent request id helper succeeds");
    assert_eq!(
        started_with_request_id["request_id"],
        launch_request_id.to_string()
    );
    let restarted = client
        .restart_agent(run_id, StartAgentRequest::default())
        .await
        .expect("restart-agent request succeeds");
    assert_eq!(restarted["restarted"], true);
    let retried = client
        .retry_task(task_id, 3)
        .await
        .expect("task retry request succeeds");
    assert_eq!(retried["task"]["status"], "ready");
    let project_policy = client
        .update_project_merge_policy(project_id, 1, "manual")
        .await
        .expect("project policy update request succeeds");
    assert_eq!(project_policy["project"]["merge_policy"], "manual");
    let worktree_root = client
        .update_project_worktree_root(project_id, 1, None)
        .await
        .expect("project worktree root update request succeeds");
    assert!(worktree_root["project"]["worktree_root"].is_null());
    let outbox = client
        .list_outbox_effects(Some("pending"), 50)
        .await
        .expect("outbox list request succeeds");
    assert!(outbox["effects"].as_array().is_some_and(Vec::is_empty));
    let task_policy = client
        .update_task_merge_policy(task_id, 1, None)
        .await
        .expect("task policy update request succeeds");
    assert!(task_policy["task"]["merge_policy_override"].is_null());
    let scheduled = client
        .schedule_and_provision(project_id, Uuid::new_v4(), Some("main"), true)
        .await
        .expect("schedule provision request succeeds");
    assert_eq!(scheduled["dispatched"].as_array().map(Vec::len), Some(0));
    let tools = client
        .list_project_tools(project_id, Some("coordinator"), None)
        .await
        .expect("tool list request succeeds");
    assert_eq!(tools["protocol"], 1);
    let called = client
        .call_project_tool(
            project_id,
            "authorized_user",
            None,
            &json!({"tool": "task.list", "project_id": project_id}),
        )
        .await
        .expect("tool call request succeeds");
    assert_eq!(called["response"]["ok"], true);
    server.abort();
}

#[tokio::test]
async fn delivery_and_decision_typed_methods_round_trip_loopback() {
    let database =
        std::sync::Arc::new(agentd_storage::Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project(
            "remote-delivery".to_string(),
            "/tmp/remote-delivery".to_string(),
        )
        .expect("project creates");
    let message = database
        .create_message(
            project.id,
            None,
            None,
            None,
            "remote delivery message".to_string(),
        )
        .expect("message creates");
    let scopes = vec![
        "project:read".to_string(),
        "project:write".to_string(),
        "task:write".to_string(),
    ];
    let (_, bootstrap_token) = database
        .create_pairing_grant(
            "remote-delivery".to_string(),
            &scopes,
            chrono::Utc::now() + chrono::Duration::minutes(5),
        )
        .expect("pairing grant creates");
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("listener binds");
    let address = listener.local_addr().expect("address reads");
    let server_database = database.clone();
    let server =
        tokio::spawn(
            async move { axum::serve(listener, agentd_server::router(server_database)).await },
        );
    let invitation = format!("http://127.0.0.1:{}#{bootstrap_token}", address.port());
    let client = RemoteClient::pair_with_scopes(&invitation, "remote-delivery", &scopes)
        .await
        .expect("pairing succeeds");
    let delivery = client
        .create_message_delivery_typed(project.id, message.id, None, None, Uuid::new_v4())
        .await
        .expect("delivery creates");
    assert_eq!(delivery.delivery.status, MessageDeliveryStatusDto::Pending);
    let listed = client
        .list_message_deliveries_typed(project.id, Some(message.id), None)
        .await
        .expect("delivery lists");
    assert_eq!(listed.deliveries.len(), 1);
    let fetched = client
        .get_message_delivery_typed(delivery.delivery.id)
        .await
        .expect("delivery gets");
    assert_eq!(fetched.delivery.id, delivery.delivery.id);
    let accepted = client
        .transition_message_delivery_typed(
            delivery.delivery.id,
            "accepted",
            None,
            delivery.delivery.version,
            Uuid::new_v4(),
        )
        .await
        .expect("delivery transitions");
    assert_eq!(accepted.delivery.status, MessageDeliveryStatusDto::Accepted);

    let decision = client
        .create_human_decision_typed(
            project.id,
            "Pick an option",
            &["one".to_string(), "two".to_string()],
            Some("one"),
            Uuid::new_v4(),
        )
        .await
        .expect("decision creates");
    assert_eq!(decision.decision.status, HumanDecisionStatusDto::Pending);
    let listed = client
        .list_human_decisions_typed(project.id, None, None, Some("pending"))
        .await
        .expect("decisions list");
    assert_eq!(listed.decisions.len(), 1);
    let answered = client
        .answer_human_decision_typed(
            decision.decision.id,
            "one",
            decision.decision.version,
            client.client_id(),
            Uuid::new_v4(),
        )
        .await
        .expect("decision answers");
    assert_eq!(answered.decision.status, HumanDecisionStatusDto::Answered);
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn bot_memory_methods_round_trip_through_server() {
    let database =
        std::sync::Arc::new(agentd_storage::Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("remote-memory".to_string(), "/tmp".to_string())
        .expect("project creates");
    let bot = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            serde_json::from_value(serde_json::json!("custom")).expect("agent kind parses"),
            "system".to_string(),
        )
        .expect("bot creates");
    let scopes = vec!["project:read".to_string(), "project:write".to_string()];
    let (_, bootstrap_token) = database
        .create_pairing_grant(
            "remote-memory".to_string(),
            &scopes,
            chrono::Utc::now() + chrono::Duration::minutes(5),
        )
        .expect("grant creates");
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("listener binds");
    let address = listener.local_addr().expect("address reads");
    let app = agentd_server::router(database.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let invitation = format!("http://127.0.0.1:{}#{bootstrap_token}", address.port());
    let client = RemoteClient::pair_with_scopes(&invitation, "remote-memory", &scopes)
        .await
        .expect("pairing succeeds");

    let soul = client.get_bot_soul(bot.id).await.expect("soul reads");
    assert_eq!(soul["version"], 1);
    let soul = client
        .update_bot_soul(bot.id, 1, "# Soul")
        .await
        .expect("soul updates");
    assert_eq!(soul["version"], 2);
    let memory = client
        .update_bot_memory(bot.id, 2, "# Memory\n\nneedle")
        .await
        .expect("memory updates");
    assert_eq!(memory["version"], 3);
    let memory = client
        .append_bot_memory_fact(bot.id, 3, "fact")
        .await
        .expect("fact appends");
    assert_eq!(memory["version"], 4);

    let note = client
        .upsert_bot_memory_note(bot.id, "Journal/Today", "needle note", None)
        .await
        .expect("note creates");
    assert_eq!(note["note"]["topic"], "journal/today");
    let notes = client
        .list_bot_memory_notes(bot.id)
        .await
        .expect("notes list");
    assert_eq!(notes["notes"].as_array().map(Vec::len), Some(1));
    let hits = client
        .search_bot_memory(bot.id, "needle", 1)
        .await
        .expect("memory searches");
    assert_eq!(hits["hits"].as_array().map(Vec::len), Some(1));
    let note = client
        .get_bot_memory_note(bot.id, "journal/today")
        .await
        .expect("note reads");
    assert_eq!(note["note"]["version"], 1);
    client
        .upsert_bot_memory_note(bot.id, "journal/today", "changed", Some(1))
        .await
        .expect("note updates");
    client
        .delete_bot_memory_note(bot.id, "journal/today", 2)
        .await
        .expect("note deletes");

    server.abort();
}

#[tokio::test]
async fn memory_proposal_typed_lifecycle_is_scoped_idempotent_and_redacted() {
    let database =
        std::sync::Arc::new(agentd_storage::Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project(
            "typed-proposal".to_string(),
            "/tmp/typed-proposal".to_string(),
        )
        .expect("project creates");
    let other_project = database
        .create_project(
            "typed-proposal-other".to_string(),
            "/tmp/typed-proposal-other".to_string(),
        )
        .expect("other project creates");
    let bot = database
        .create_bot(
            project.id,
            "primary".to_string(),
            "worker".to_string(),
            serde_json::from_value(serde_json::json!("custom")).expect("agent kind parses"),
            String::new(),
        )
        .expect("bot creates");
    let second_bot = database
        .create_bot(
            project.id,
            "secondary".to_string(),
            "worker".to_string(),
            serde_json::from_value(serde_json::json!("custom")).expect("agent kind parses"),
            String::new(),
        )
        .expect("second bot creates");
    let scopes = vec![
        "project:read".to_string(),
        "project:write".to_string(),
        "run:control".to_string(),
    ];
    let (_, bootstrap_token) = database
        .create_pairing_grant(
            "typed-proposal".to_string(),
            &scopes,
            chrono::Utc::now() + chrono::Duration::minutes(5),
        )
        .expect("pairing grant creates");
    let (_, read_bootstrap_token) = database
        .create_pairing_grant(
            "typed-proposal-read".to_string(),
            &["project:read".to_string()],
            chrono::Utc::now() + chrono::Duration::minutes(5),
        )
        .expect("read pairing grant creates");
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("listener binds");
    let address = listener.local_addr().expect("listener address reads");
    let server_database = database.clone();
    let server =
        tokio::spawn(
            async move { axum::serve(listener, agentd_server::router(server_database)).await },
        );
    let invitation = format!("http://127.0.0.1:{}#{bootstrap_token}", address.port());
    let client = RemoteClient::pair_with_scopes(&invitation, "typed-proposal", &scopes)
        .await
        .expect("pairing succeeds");
    let read_invitation = format!("http://127.0.0.1:{}#{read_bootstrap_token}", address.port());
    let read_client = RemoteClient::pair_with_scopes(
        &read_invitation,
        "typed-proposal-read",
        &["project:read".to_string()],
    )
    .await
    .expect("read pairing succeeds");

    let empty = client
        .list_memory_proposals_typed(project.id, None, None, false)
        .await
        .expect("empty proposal list succeeds");
    assert!(empty.proposals.is_empty());

    let request_id = Uuid::new_v4();
    let actor_id = Uuid::new_v4();
    let created = client
        .create_memory_proposal_typed(
            project.id,
            bot.id,
            None,
            None,
            "private summary /home/private/prompt.txt",
            "private content /home/private/prompt.txt token=secret-refresh-token",
            Some(4),
            Some(8),
            Some("run-output-marker"),
            request_id,
        )
        .await
        .expect("proposal creates");
    assert_eq!(created.proposal.state, MemoryProposalStateDto::Suggested);
    assert_eq!(created.proposal.version, 1);
    assert!(created.proposal.content.is_none());
    let proposal_id = created.proposal.id;

    let duplicate = client
        .create_memory_proposal_typed(
            project.id,
            bot.id,
            None,
            None,
            "private summary /home/private/prompt.txt",
            "private content /home/private/prompt.txt token=secret-refresh-token",
            Some(4),
            Some(8),
            Some("run-output-marker"),
            request_id,
        )
        .await
        .expect("same create request retries");
    assert_eq!(duplicate.proposal.id, proposal_id);

    let conflict = client
        .create_memory_proposal(
            project.id,
            second_bot.id,
            None,
            None,
            "different scope",
            "different content",
            None,
            None,
            None,
            request_id,
        )
        .await
        .expect_err("same request ID with another scope conflicts");
    assert!(matches!(
        conflict,
        RemoteError::HttpStatus(StatusCode::CONFLICT)
    ));

    let listed = client
        .list_memory_proposals_typed(project.id, None, None, false)
        .await
        .expect("proposal list succeeds");
    assert_eq!(listed.proposals.len(), 1);
    assert!(listed.proposals[0].content.is_none());
    let fetched = client
        .get_memory_proposal_with_content_typed(proposal_id, true)
        .await
        .expect("proposal get succeeds");
    assert_eq!(
        fetched.proposal.content.as_deref(),
        Some("private content /home/private/prompt.txt token=secret-refresh-token")
    );

    let read_create = read_client
        .create_memory_proposal(
            project.id,
            bot.id,
            None,
            None,
            "read scope",
            "read scope content",
            None,
            None,
            None,
            Uuid::new_v4(),
        )
        .await
        .expect_err("read-only scope cannot create");
    assert!(matches!(
        read_create,
        RemoteError::HttpStatus(StatusCode::FORBIDDEN)
    ));

    let version_conflict = client
        .accept_memory_proposal(proposal_id, 2, actor_id, Uuid::new_v4())
        .await
        .expect_err("stale proposal version conflicts");
    assert!(matches!(
        version_conflict,
        RemoteError::HttpStatus(StatusCode::CONFLICT)
    ));

    let accepted_request_id = Uuid::new_v4();
    let accepted = client
        .accept_memory_proposal_typed(proposal_id, 1, actor_id, accepted_request_id)
        .await
        .expect("proposal accepts");
    assert_eq!(accepted.proposal.state, MemoryProposalStateDto::Accepted);
    assert_eq!(accepted.proposal.version, 2);
    assert_eq!(accepted.request_id, accepted_request_id);
    assert!(accepted.proposal.content.is_none());
    assert!(database
        .get_bot(bot.id)
        .expect("bot reads")
        .memory_markdown
        .contains("private content /home/private/prompt.txt"));

    let accepted_retry = client
        .accept_memory_proposal_typed(proposal_id, 1, actor_id, accepted_request_id)
        .await
        .expect("same accept request retries");
    assert_eq!(accepted_retry.operation_id, accepted.operation_id);
    assert_eq!(accepted_retry.proposal.version, 2);
    let memory_after_retry = database
        .get_bot(bot.id)
        .expect("bot reads after retry")
        .memory_markdown;
    assert_eq!(
        memory_after_retry
            .matches("private content /home/private/prompt.txt")
            .count(),
        1
    );

    let cross_project = client
        .create_memory_proposal(
            other_project.id,
            bot.id,
            None,
            None,
            "cross project",
            "cross project content",
            None,
            None,
            None,
            Uuid::new_v4(),
        )
        .await
        .expect_err("cross-project bot reference is rejected");
    assert!(matches!(
        cross_project,
        RemoteError::HttpStatus(StatusCode::FORBIDDEN)
    ));

    let debug = format!("{fetched:?}");
    let display = fetched.to_string();
    for secret in [
        "private content",
        "/home/private/prompt.txt",
        "secret-refresh-token",
    ] {
        assert!(!debug.contains(secret));
        assert!(!display.contains(secret));
    }
    let redacted_unknown: MemoryProposalResponseDto = serde_json::from_value(serde_json::json!({
        "protocol": 1,
        "operation_id": accepted.operation_id,
        "request_id": accepted_request_id,
        "proposal": {
            "id": proposal_id,
            "project_id": project.id,
            "bot_id": bot.id,
            "summary": "summary",
            "content": "private content",
            "content_hash": "hash",
            "state": "accepted",
            "request_id": request_id,
            "version": 2,
            "created_at": "now",
            "updated_at": "now",
            "prompt": "private prompt",
            "path": "/absolute/private/path",
            "token": "secret-refresh-token"
        }
    }))
    .expect("unknown proposal fields are ignored");
    let unknown_debug = format!("{redacted_unknown:?}");
    assert!(!unknown_debug.contains("private content"));
    assert!(!unknown_debug.contains("private prompt"));
    assert!(!unknown_debug.contains("/absolute/private/path"));
    assert!(!unknown_debug.contains("secret-refresh-token"));

    server.abort();
    let _ = server.await;
}

#[test]
fn parses_https_invitation_and_strips_fragment() {
    let (base, token) = parse_invitation("https://example.ts.net/#bootstrap-token").unwrap();
    assert_eq!(base.as_str(), "https://example.ts.net/");
    assert_eq!(token, "bootstrap-token");
}

#[test]
fn accepts_loopback_http_and_rejects_public_http() {
    assert!(parse_invitation("http://127.0.0.1:8732/#token").is_ok());
    assert!(parse_invitation("http://[::1]:8732/#token").is_ok());
    assert!(matches!(
        parse_invitation("http://example.test/#token"),
        Err(RemoteError::UnsafeUrl)
    ));
}

#[test]
fn rejects_invitation_url_ambiguity() {
    for invitation in [
        "https://user:pass@example.ts.net/#token",
        "https://example.ts.net/path/#token",
        "https://example.ts.net/?redirect=other/#token",
        "https://example.ts.net/",
        "https:/#token",
        "ftp://example.ts.net/#token",
    ] {
        assert!(parse_invitation(invitation).is_err(), "{invitation}");
    }
}

#[test]
fn websocket_paths_are_fixed_to_the_validated_origin() {
    let base = Url::parse("https://example.ts.net/").unwrap();
    assert_eq!(
        websocket_url(&base, "/events/ws").unwrap().as_str(),
        "wss://example.ts.net/api/v1/events/ws"
    );
    assert_eq!(
        websocket_url(&base, "/runs/00000000-0000-0000-0000-000000000000/terminal")
            .unwrap()
            .as_str(),
        "wss://example.ts.net/api/v1/runs/00000000-0000-0000-0000-000000000000/terminal"
    );
}

#[test]
fn file_paths_are_scoped_to_a_project() {
    let base = Url::parse("https://example.ts.net/").unwrap();
    let project = Uuid::nil();
    assert_eq!(
            project_file_url(&base, project, "src/main file.rs")
                .unwrap()
                .as_str(),
            "https://example.ts.net/api/v1/projects/00000000-0000-0000-0000-000000000000/files/src/main%20file.rs"
        );
    assert!(project_file_url(&base, project, "../secret").is_err());
    assert!(project_file_url(&base, project, "/etc/passwd").is_err());
}

#[test]
fn artifact_inputs_reject_unsafe_paths_and_kinds() {
    assert!(validate_artifact_kind("log").is_ok());
    assert!(validate_artifact_kind("").is_err());
    assert!(validate_artifact_kind("logs/output").is_err());
    assert!(validate_relative_path("artifacts/output.bin").is_ok());
    assert!(validate_relative_path("../outside.bin").is_err());
    assert!(validate_relative_path("/tmp/outside.bin").is_err());
}

#[test]
fn debug_does_not_include_refresh_token() {
    let client = RemoteClient {
        base_url: Url::parse("https://example.ts.net/").unwrap(),
        client: build_http_client().unwrap(),
        client_id: Uuid::nil(),
        host_id: Uuid::nil(),
        refresh_token: "secret-refresh-token".to_string(),
    };
    assert!(!format!("{client:?}").contains("secret-refresh-token"));
    assert!(!format!("{:?}", client.metadata()).contains("secret-refresh-token"));
}

#[test]
fn metadata_requires_an_origin_without_fragment() {
    let metadata = RemoteClientMetadata {
        protocol: PROTOCOL_VERSION,
        base_url: "https://example.ts.net/#bootstrap".to_string(),
        client_id: Uuid::nil(),
        host_id: Uuid::nil(),
    };
    assert!(matches!(
        RemoteClient::from_metadata(metadata, "refresh"),
        Err(RemoteError::UnsafeUrl)
    ));
}

#[test]
fn event_replay_page_derives_reason_and_preserves_unknown_fields() {
    let page: EventReplayPage = serde_json::from_value(serde_json::json!({
        "events": [],
        "snapshot_required": false,
        "oldest_event_seq": 12,
        "last_event_seq": 12,
        "future_field": {"enabled": true},
        "event": {
            "refresh_token": "secret-refresh-token",
            "path": "/absolute/private/path"
        }
    }))
    .expect("event page parses");
    assert_eq!(page.reason, EventReplayReason::Empty);
    assert!(page.is_empty());
    assert_eq!(page.oldest_sequence(), 12);
    assert_eq!(page.last_sequence(), 12);
    assert_eq!(page.extra["future_field"]["enabled"], true);
    let debug = format!("{page:?}");
    assert!(!debug.contains("secret-refresh-token"));
    assert!(!debug.contains("/absolute/private/path"));

    let snapshot: EventReplayPage = serde_json::from_value(serde_json::json!({
        "events": [],
        "snapshot_required": true,
        "oldest_event_seq": 12,
        "last_event_seq": 99
    }))
    .expect("snapshot page parses");
    assert_eq!(snapshot.reason, EventReplayReason::SnapshotRequired);

    let old_reason: EventReplayPage = serde_json::from_value(serde_json::json!({
        "events": [],
        "snapshot_required": true,
        "oldest_event_seq": 12,
        "last_event_seq": 99,
        "snapshot_reason": "cursor_too_old"
    }))
    .expect("legacy snapshot reason parses");
    assert_eq!(old_reason.reason, EventReplayReason::CursorTooOld);
}

#[tokio::test]
async fn event_replay_helpers_cover_empty_stale_and_reconnect_cursors() {
    let database =
        std::sync::Arc::new(agentd_storage::Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project(
            "remote-replay".to_string(),
            "/tmp/remote-replay".to_string(),
        )
        .expect("project creates");
    let scopes = vec!["project:read".to_string()];
    let (_, bootstrap_token) = database
        .create_pairing_grant(
            "remote-replay".to_string(),
            &scopes,
            chrono::Utc::now() + chrono::Duration::minutes(5),
        )
        .expect("pairing grant creates");
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("listener binds");
    let address = listener.local_addr().expect("listener address reads");
    let app_database = database.clone();
    let server =
        tokio::spawn(
            async move { axum::serve(listener, agentd_server::router(app_database)).await },
        );
    let invitation = format!("http://127.0.0.1:{}#{bootstrap_token}", address.port());
    let client = RemoteClient::pair_with_scopes(&invitation, "remote-replay", &scopes)
        .await
        .expect("pairing succeeds");

    let first = client
        .replay_events(0)
        .await
        .expect("initial replay succeeds");
    assert!(!first.snapshot_required);
    assert!(first.has_events());
    let last_sequence = first.last_event_seq;
    let empty = client
        .event_replay_page(last_sequence)
        .await
        .expect("replay at latest sequence succeeds");
    assert!(empty.events.is_empty());
    assert!(!empty.snapshot_required);
    assert_eq!(empty.reason, EventReplayReason::Empty);
    let raw_empty = client
        .events_page(last_sequence)
        .await
        .expect("raw replay page remains available");
    assert!(raw_empty["events"].is_array());

    database
        .create_task(
            project.id,
            "continued replay".to_string(),
            String::new(),
            None,
        )
        .expect("task creates");
    let resumed = client
        .reconnect(last_sequence)
        .await
        .expect("reconnect replay succeeds");
    assert!(!resumed.snapshot_required);
    assert!(resumed
        .events
        .iter()
        .any(|event| event["name"] == "task.created"));
    assert!(resumed.last_event_seq > last_sequence);

    let resumed_cursor = resumed.last_event_seq;
    for index in 0..300 {
        database
            .create_task(
                project.id,
                format!("paged replay task {index}"),
                String::new(),
                None,
            )
            .expect("paged replay task creates");
    }
    let paged = client
        .reconnect(resumed_cursor)
        .await
        .expect("paged reconnect replay succeeds");
    assert_eq!(paged.events.len(), 300);
    assert!(paged.last_event_seq > resumed_cursor);

    for index in 0..(agentd_storage::EVENT_REPLAY_WINDOW + 2) {
        database
            .create_task(
                project.id,
                format!("stale task {index}"),
                String::new(),
                None,
            )
            .expect("stale task creates");
    }
    let stale = client
        .replay_events(0)
        .await
        .expect("stale replay succeeds");
    assert!(stale.snapshot_required);
    assert!(stale.events.is_empty());
    assert_eq!(stale.reason, EventReplayReason::CursorTooOld);
    assert!(stale.oldest_event_seq > 1);
    assert!(stale.last_event_seq >= stale.oldest_event_seq);

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn event_replay_helpers_report_transport_and_http_errors() {
    use reqwest::StatusCode;

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("listener binds");
    let address = listener.local_addr().expect("listener address reads");
    let app = axum::Router::new().route(
        "/api/v1/events",
        axum::routing::get(|| async { axum::http::StatusCode::SERVICE_UNAVAILABLE }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let client = RemoteClient::from_metadata(
        RemoteClientMetadata {
            protocol: PROTOCOL_VERSION,
            base_url: format!("http://127.0.0.1:{}/", address.port()),
            client_id: Uuid::new_v4(),
            host_id: Uuid::new_v4(),
        },
        "refresh-token",
    )
    .expect("remote metadata creates");
    assert!(matches!(
        client.events_page(-1).await,
        Err(RemoteError::InvalidEventSequence)
    ));
    assert!(matches!(
        client.events_page(0).await,
        Err(RemoteError::HttpStatus(StatusCode::SERVICE_UNAVAILABLE))
    ));
    server.abort();
    let _ = server.await;

    let unreachable = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("transport listener binds");
    let unreachable_port = unreachable
        .local_addr()
        .expect("transport address reads")
        .port();
    drop(unreachable);
    let client = RemoteClient::from_metadata(
        RemoteClientMetadata {
            protocol: PROTOCOL_VERSION,
            base_url: format!("http://127.0.0.1:{unreachable_port}/"),
            client_id: Uuid::new_v4(),
            host_id: Uuid::new_v4(),
        },
        "refresh-token",
    )
    .expect("unreachable metadata creates");
    assert!(matches!(
        client.reconnect(0).await,
        Err(RemoteError::Transport)
    ));
}

#[test]
fn event_replay_cursor_classification_and_backoff_are_bounded() {
    let empty: EventReplayPage = serde_json::from_value(json!({
        "events": [],
        "snapshot_required": false,
        "oldest_event_seq": 0,
        "last_event_seq": 0
    }))
    .expect("empty page parses");
    assert_eq!(empty.reason_for_cursor(0), EventReplayReason::Empty);

    let stale: EventReplayPage = serde_json::from_value(json!({
        "events": [],
        "snapshot_required": true,
        "oldest_event_seq": 10,
        "last_event_seq": 20
    }))
    .expect("stale page parses");
    assert_eq!(stale.reason_for_cursor(0), EventReplayReason::CursorTooOld);

    let ahead: EventReplayPage = serde_json::from_value(json!({
        "events": [],
        "snapshot_required": true,
        "oldest_event_seq": 10,
        "last_event_seq": 20
    }))
    .expect("ahead page parses");
    assert_eq!(ahead.reason_for_cursor(21), EventReplayReason::CursorAhead);
    assert_eq!(
        ahead.reason_for_cursor(-1),
        EventReplayReason::InvalidCursor
    );

    assert_eq!(
        RemoteClient::reconnect_backoff(Duration::from_millis(50), 0),
        Duration::from_millis(50)
    );
    assert_eq!(
        RemoteClient::reconnect_backoff(Duration::from_millis(50), 5),
        Duration::from_millis(1_600)
    );
    assert_eq!(
        RemoteClient::reconnect_backoff(Duration::from_secs(10), 100),
        RemoteClient::MAX_RECONNECT_BACKOFF
    );
    assert!(RemoteError::HttpStatus(StatusCode::UNAUTHORIZED).is_authentication_error());
    assert!(!RemoteError::HttpStatus(StatusCode::UNAUTHORIZED).is_retryable_reconnect_error());
    assert!(RemoteError::HttpStatus(StatusCode::SERVICE_UNAVAILABLE).is_retryable_reconnect_error());
}

#[tokio::test]
async fn reconnect_retries_transient_errors_without_retrying_auth() {
    use axum::{response::IntoResponse, routing::get, Json, Router};
    use http::Uri;

    let transient_attempts = Arc::new(AtomicUsize::new(0));
    let transient_state = transient_attempts.clone();
    let transient_app = Router::new().route(
        "/api/v1/events",
        get(move || {
            let attempt = transient_state.fetch_add(1, Ordering::SeqCst);
            async move {
                if attempt < 2 {
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                } else {
                    Json(json!({
                        "events": [{"sequence": 1, "name": "ready"}],
                        "snapshot_required": false,
                        "oldest_event_seq": 1,
                        "last_event_seq": 1,
                        "future_field": {"kept": true}
                    }))
                    .into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("transient listener binds");
    let address = listener.local_addr().expect("transient address reads");
    let transient_server = tokio::spawn(async move { axum::serve(listener, transient_app).await });
    let transient_client = RemoteClient::from_metadata(
        RemoteClientMetadata {
            protocol: PROTOCOL_VERSION,
            base_url: format!("http://127.0.0.1:{}/", address.port()),
            client_id: Uuid::new_v4(),
            host_id: Uuid::new_v4(),
        },
        "refresh-token",
    )
    .expect("transient metadata creates");
    let replay = transient_client
        .reconnect_with_backoff(0, 3, Duration::ZERO)
        .await
        .expect("transient reconnect eventually succeeds");
    assert_eq!(replay.events.len(), 1);
    assert_eq!(transient_attempts.load(Ordering::SeqCst), 3);
    assert_eq!(replay.extra["future_field"]["kept"], true);
    transient_server.abort();
    let _ = transient_server.await;

    let auth_attempts = Arc::new(AtomicUsize::new(0));
    let auth_state = auth_attempts.clone();
    let auth_app = Router::new().route(
        "/api/v1/events",
        get(move || {
            auth_state.fetch_add(1, Ordering::SeqCst);
            async { StatusCode::UNAUTHORIZED }
        }),
    );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("auth listener binds");
    let address = listener.local_addr().expect("auth address reads");
    let auth_server = tokio::spawn(async move { axum::serve(listener, auth_app).await });
    let auth_client = RemoteClient::from_metadata(
        RemoteClientMetadata {
            protocol: PROTOCOL_VERSION,
            base_url: format!("http://127.0.0.1:{}/", address.port()),
            client_id: Uuid::new_v4(),
            host_id: Uuid::new_v4(),
        },
        "refresh-token",
    )
    .expect("auth metadata creates");
    let error = auth_client
        .reconnect_with_backoff(0, 5, Duration::ZERO)
        .await
        .expect_err("auth reconnect fails immediately");
    assert!(matches!(
        error,
        RemoteError::HttpStatus(StatusCode::UNAUTHORIZED)
    ));
    assert!(error.is_authentication_error());
    assert_eq!(auth_attempts.load(Ordering::SeqCst), 1);
    auth_server.abort();
    let _ = auth_server.await;

    let duplicate_app = Router::new().route(
        "/api/v1/events",
        get(|uri: Uri| async move {
            let after = uri
                .query()
                .and_then(|query| query.strip_prefix("after="))
                .unwrap_or("0");
            let events = if after == "0" {
                json!([
                    {"sequence": 1, "name": "one"},
                    {"sequence": 2, "name": "two"}
                ])
            } else {
                json!([
                    {"sequence": 2, "name": "two"},
                    {"sequence": 3, "name": "three"}
                ])
            };
            Json(json!({
                "events": events,
                "snapshot_required": false,
                "oldest_event_seq": 1,
                "last_event_seq": 3
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("duplicate listener binds");
    let address = listener.local_addr().expect("duplicate address reads");
    let duplicate_server = tokio::spawn(async move { axum::serve(listener, duplicate_app).await });
    let duplicate_client = RemoteClient::from_metadata(
        RemoteClientMetadata {
            protocol: PROTOCOL_VERSION,
            base_url: format!("http://127.0.0.1:{}/", address.port()),
            client_id: Uuid::new_v4(),
            host_id: Uuid::new_v4(),
        },
        "refresh-token",
    )
    .expect("duplicate metadata creates");
    let replay = duplicate_client
        .reconnect_with_backoff(0, 1, Duration::ZERO)
        .await
        .expect("duplicate replay succeeds");
    let sequences = replay
        .events
        .iter()
        .map(|event| event["sequence"].as_i64().expect("sequence is numeric"))
        .collect::<Vec<_>>();
    assert_eq!(sequences, vec![1, 2, 3]);
    duplicate_server.abort();
    let _ = duplicate_server.await;

    let out_of_order_app = Router::new().route(
        "/api/v1/events",
        get(|| async {
            Json(json!({
                "events": [
                    {"sequence": 2, "name": "two"},
                    {"sequence": 1, "name": "one"}
                ],
                "snapshot_required": false,
                "oldest_event_seq": 1,
                "last_event_seq": 2
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("out-of-order listener binds");
    let address = listener.local_addr().expect("out-of-order address reads");
    let out_of_order_server =
        tokio::spawn(async move { axum::serve(listener, out_of_order_app).await });
    let out_of_order_client = RemoteClient::from_metadata(
        RemoteClientMetadata {
            protocol: PROTOCOL_VERSION,
            base_url: format!("http://127.0.0.1:{}/", address.port()),
            client_id: Uuid::new_v4(),
            host_id: Uuid::new_v4(),
        },
        "refresh-token",
    )
    .expect("out-of-order metadata creates");
    assert!(matches!(
        out_of_order_client
            .reconnect_with_backoff(0, 1, Duration::ZERO)
            .await,
        Err(RemoteError::InvalidResponse)
    ));
    out_of_order_server.abort();
    let _ = out_of_order_server.await;
}

#[tokio::test]
async fn worktree_diff_calls_authenticated_endpoint() {
    let database =
        std::sync::Arc::new(agentd_storage::Database::open_in_memory().expect("database opens"));
    let root = std::env::current_dir().expect("current directory reads");
    let project = database
        .create_project(
            "remote-diff".to_string(),
            root.to_string_lossy().to_string(),
        )
        .expect("project creates");
    let worktree = database
        .create_worktree_record(
            project.id,
            None,
            root.to_string_lossy().to_string(),
            "main".to_string(),
            serde_json::from_value(serde_json::json!("ready")).expect("worktree status parses"),
        )
        .expect("worktree creates");
    let scopes = vec!["project:read".to_string()];
    let (_, bootstrap_token) = database
        .create_pairing_grant(
            "remote-diff".to_string(),
            &scopes,
            chrono::Utc::now() + chrono::Duration::minutes(5),
        )
        .expect("grant creates");
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("listener binds");
    let address = listener.local_addr().expect("address reads");
    let app = agentd_server::router(database.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let invitation = format!("http://127.0.0.1:{}#{bootstrap_token}", address.port());
    let client = RemoteClient::pair_with_scopes(&invitation, "remote-diff", &scopes)
        .await
        .expect("pairing succeeds");
    let body = client
        .worktree_diff(worktree.id, Some(64))
        .await
        .expect("diff request succeeds");
    assert_eq!(body["protocol"], 1);
    assert_eq!(body["worktree_id"], worktree.id.to_string());
    assert!(body["branch"].is_string());
    assert!(body["files"].is_array());
    server.abort();
}

#[tokio::test]
async fn artifact_methods_complete_a_paired_http_flow() {
    let root = std::env::temp_dir().join(format!("agentd-remote-artifacts-{}", Uuid::new_v4()));
    tokio::fs::create_dir_all(&root)
        .await
        .expect("project root creates");
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(["-C", root.to_str().expect("root is utf8")])
            .args(args)
            .output()
            .expect("git runs")
    };
    assert!(git(&["init", "-b", "main"]).status.success());
    assert!(git(&["config", "user.name", "agentd-test"])
        .status
        .success());
    assert!(git(&["config", "user.email", "agentd@example.test"])
        .status
        .success());
    tokio::fs::write(root.join("README.md"), "remote diff\n")
        .await
        .expect("file writes");
    assert!(git(&["add", "."]).status.success());
    assert!(git(&["commit", "-m", "initial"]).status.success());
    let database =
        std::sync::Arc::new(agentd_storage::Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project(
            "remote-artifacts".to_string(),
            root.to_string_lossy().to_string(),
        )
        .expect("project creates");
    let worktree = database
        .create_worktree_record(
            project.id,
            None,
            root.to_string_lossy().to_string(),
            "main".to_string(),
            serde_json::from_value(serde_json::json!("ready")).expect("worktree status parses"),
        )
        .expect("worktree record creates");
    let scopes = vec![
        "host:read".to_string(),
        "project:read".to_string(),
        "file:read".to_string(),
        "file:write".to_string(),
    ];
    let (_, bootstrap_token) = database
        .create_pairing_grant(
            "remote-test".to_string(),
            &scopes,
            chrono::Utc::now() + chrono::Duration::minutes(5),
        )
        .expect("pairing grant creates");
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("listener binds");
    let address = listener.local_addr().expect("listener address reads");
    let artifact_root =
        root.with_file_name(format!("agentd-remote-artifacts-state-{}", Uuid::new_v4()));
    let app = agentd_server::router_with_state(agentd_server::AppState {
        database: database.clone(),
        processes: agentd_execution::ProcessManager::default(),
        worktrees: agentd_worktrees::GitWorktreeManager,
        artifact_root: artifact_root.clone(),
        artifact_upload_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let invitation = format!("http://127.0.0.1:{}#{bootstrap_token}", address.port());
    let client = RemoteClient::pair_with_scopes(&invitation, "remote-test", &scopes)
        .await
        .expect("remote pairing succeeds");
    let probe = client
        .probe_agents(false)
        .await
        .expect("remote adapter probe succeeds");
    assert_eq!(probe["protocol"], 1);
    assert_eq!(probe["agents"].as_array().map(Vec::len), Some(5));
    let diff = client
        .worktree_diff(worktree.id, Some(64))
        .await
        .expect("remote worktree diff succeeds");
    assert_eq!(diff["protocol"], 1);
    assert_eq!(diff["worktree_id"], worktree.id.to_string());
    assert_eq!(diff["branch"], "main");
    assert_eq!(diff["dirty"], false);
    assert!(diff.get("path").is_none());
    client
        .create_directory(project.id, "files")
        .await
        .expect("remote directory creation succeeds");
    client
        .create_directory(project.id, "files/copies")
        .await
        .expect("remote copy directory creation succeeds");
    client
        .create_directory(project.id, "files/moved")
        .await
        .expect("remote move directory creation succeeds");
    client
        .write_file(project.id, "files/source.txt", "remote file", None)
        .await
        .expect("remote file write succeeds");
    client
        .batch_copy_files(
            project.id,
            &[FileTransfer {
                source: "files/source.txt".to_string(),
                destination: "files/copies/source.txt".to_string(),
                expected_hash: None,
            }],
        )
        .await
        .expect("remote batch copy succeeds");
    assert_eq!(
        tokio::fs::read_to_string(root.join("files/copies/source.txt"))
            .await
            .expect("copied remote file reads"),
        "remote file"
    );
    client
        .batch_move_files(
            project.id,
            &[FileTransfer {
                source: "files/source.txt".to_string(),
                destination: "files/moved/source.txt".to_string(),
                expected_hash: None,
            }],
        )
        .await
        .expect("remote batch move succeeds");
    assert!(!root.join("files/source.txt").exists());
    client
        .delete_file(project.id, "files/moved/source.txt", None)
        .await
        .expect("remote file delete succeeds");
    let uploaded = client
        .upload_artifact(
            project.id,
            None,
            "log",
            Some("text/plain"),
            b"remote artifact",
        )
        .await
        .expect("remote upload succeeds");
    let artifact_id = uploaded["artifact"]["id"]
        .as_str()
        .expect("artifact ID is a string")
        .parse::<Uuid>()
        .expect("artifact ID parses");
    let listed = client
        .list_artifacts(project.id, None)
        .await
        .expect("remote list succeeds");
    assert_eq!(listed["artifacts"][0]["id"], artifact_id.to_string());
    let second_uploaded = client
        .upload_artifact(
            project.id,
            None,
            "log",
            Some("text/plain"),
            b"remote second artifact",
        )
        .await
        .expect("second remote upload succeeds");
    let second_artifact_id = second_uploaded["artifact"]["id"]
        .as_str()
        .expect("second artifact ID is a string")
        .parse::<Uuid>()
        .expect("second artifact ID parses");
    let first_page = client
        .list_artifacts_page(project.id, None, None, Some(1))
        .await
        .expect("remote first artifact page succeeds");
    let next_cursor = first_page["next_cursor"]
        .as_str()
        .expect("remote first artifact page has a cursor");
    let second_page = client
        .list_artifacts_page(project.id, None, Some(next_cursor), Some(1))
        .await
        .expect("remote second artifact page succeeds");
    let page_ids = [
        first_page["artifacts"][0]["id"]
            .as_str()
            .expect("remote first page artifact ID is a string")
            .parse::<Uuid>()
            .expect("remote first page artifact ID parses"),
        second_page["artifacts"][0]["id"]
            .as_str()
            .expect("remote second page artifact ID is a string")
            .parse::<Uuid>()
            .expect("remote second page artifact ID parses"),
    ];
    assert!(page_ids.contains(&artifact_id));
    assert!(page_ids.contains(&second_artifact_id));
    assert!(second_page["next_cursor"].is_null());
    assert_eq!(
        client
            .download_artifact(artifact_id)
            .await
            .expect("remote download succeeds"),
        b"remote artifact"
    );
    let imported = client
        .import_artifact(artifact_id, "reports/artifact.log", false)
        .await
        .expect("remote import succeeds");
    assert_eq!(imported["path"], "reports/artifact.log");
    assert_eq!(
        tokio::fs::read_to_string(root.join("reports/artifact.log"))
            .await
            .expect("imported artifact reads"),
        "remote artifact"
    );
    client
        .delete_artifact(artifact_id)
        .await
        .expect("remote artifact delete succeeds");
    let resumable_content = b"remote resumable artifact";
    let resumable = client
        .create_artifact_upload(
            project.id,
            None,
            "log",
            Some("text/plain"),
            resumable_content.len() as u64,
            Some(&sha256_hex(resumable_content)),
        )
        .await
        .expect("resumable session creates");
    let resumable_id = resumable["upload_id"]
        .as_str()
        .expect("resumable ID is a string")
        .parse::<Uuid>()
        .expect("resumable ID parses");
    client
        .upload_artifact_chunk(
            resumable_id,
            0,
            resumable_content.len() as u64,
            &resumable_content[..6],
        )
        .await
        .expect("first resumable chunk uploads");
    let resumable_artifact = client
        .resume_artifact_upload(resumable_id, resumable_content, 4)
        .await
        .expect("resumable upload completes");
    let resumable_artifact_id = resumable_artifact["artifact"]["id"]
        .as_str()
        .expect("resumable artifact ID is a string")
        .parse::<Uuid>()
        .expect("resumable artifact ID parses");
    assert_eq!(
        client
            .download_artifact(resumable_artifact_id)
            .await
            .expect("resumable artifact downloads"),
        resumable_content
    );
    let stream_content = b"remote streamed artifact";
    let stream_path = root.join("stream-source.bin");
    tokio::fs::write(&stream_path, stream_content)
        .await
        .expect("stream source writes");
    let stream_file = tokio::fs::File::open(&stream_path)
        .await
        .expect("stream source opens");
    let streamed = client
        .upload_artifact_resumable_reader(
            project.id,
            ArtifactUploadOptions {
                task_id: None,
                kind: "binary",
                mime_type: Some("application/octet-stream"),
                size_bytes: stream_content.len() as u64,
                sha256: None,
            },
            stream_file,
            5,
        )
        .await
        .expect("streamed upload completes");
    let streamed_id = streamed["artifact"]["id"]
        .as_str()
        .expect("streamed artifact ID is a string")
        .parse::<Uuid>()
        .expect("streamed artifact ID parses");
    assert_eq!(
        client
            .download_artifact(streamed_id)
            .await
            .expect("streamed artifact downloads"),
        stream_content
    );
    server.abort();
    let _ = server.await;
    tokio::fs::remove_dir_all(root)
        .await
        .expect("project root removes");
    tokio::fs::remove_dir_all(artifact_root)
        .await
        .expect("artifact state root removes");
}

#[test]
fn typed_connect_accepts_legacy_and_unknown_fields() {
    let value = serde_json::json!({"protocol":1,"accepted":true,"host_id":uuid::Uuid::nil(),"last_event_seq":4,"capabilities":["codex"],"future":true});
    let dto: ConnectResponseDto = serde_json::from_value(value).unwrap();
    assert_eq!(dto.last_event_seq, 4);
    assert!(dto.capability_details.is_none());
}

#[test]
fn typed_snapshot_defaults_optional_fields() {
    let dto: SnapshotResponseDto = serde_json::from_value(serde_json::json!({"protocol":1,"last_event_seq":0,"snapshot_required":true,"new_field":"ok"})).unwrap();
    assert!(dto.snapshot_required);
    assert!(dto.snapshot_version.is_none());
    assert!(dto.snapshot_seq.is_none());
    assert!(dto.event_floor.is_none());
    assert!(dto.oldest_event_seq.is_none());
    assert!(dto.event_ceiling.is_none());
    assert!(dto.projection_flags.is_none());
}

#[test]
fn typed_snapshot_metadata_accepts_the_complete_projection_contract() {
    let dto: SnapshotResponseDto = serde_json::from_value(serde_json::json!({
        "protocol": 1,
        "snapshot_version": 1,
        "snapshot_seq": 7,
        "last_event_seq": 7,
        "event_floor": 2,
        "oldest_event_seq": 3,
        "event_ceiling": 7,
        "projection_flags": [
            "projects",
            "bots",
            "tasks",
            "dependencies",
            "runs",
            "worktrees",
            "messages",
            "artifacts",
            "events",
            "unread_counts"
        ],
        "projects": [],
        "bots": [],
        "tasks": [],
        "dependencies": [],
        "runs": [],
        "worktrees": [],
        "messages": [],
        "artifacts": [],
        "events": [],
        "unread_counts": {},
        "refresh_token": "secret-refresh-token",
        "path": "/absolute/private/path",
        "prompt": "private prompt"
    }))
    .expect("complete snapshot metadata parses");
    assert_eq!(dto.snapshot_version, Some(1));
    assert_eq!(dto.snapshot_seq, Some(7));
    assert_eq!(dto.event_floor, Some(2));
    assert_eq!(dto.oldest_event_seq, Some(3));
    assert_eq!(dto.event_ceiling, Some(7));
    assert_eq!(dto.last_event_seq, 7);
    assert_eq!(
        dto.projection_flags.as_deref(),
        Some(
            [
                "projects".to_string(),
                "bots".to_string(),
                "tasks".to_string(),
                "dependencies".to_string(),
                "runs".to_string(),
                "worktrees".to_string(),
                "messages".to_string(),
                "artifacts".to_string(),
                "events".to_string(),
                "unread_counts".to_string(),
            ]
            .as_slice()
        )
    );
    let debug = format!("{dto:?}");
    assert!(!debug.contains("secret-refresh-token"));
    assert!(!debug.contains("/absolute/private/path"));
    assert!(!debug.contains("private prompt"));
}

#[test]
fn typed_snapshot_legacy_json_remains_a_compatible_baseline() {
    let dto: SnapshotResponseDto = serde_json::from_value(serde_json::json!({
        "protocol": 1,
        "last_event_seq": 9,
        "projects": [],
        "bots": [],
        "tasks": [],
        "runs": [],
        "worktrees": [],
        "messages": [],
        "artifacts": [],
        "events": [],
        "unread_counts": {}
    }))
    .expect("legacy snapshot parses");
    assert_eq!(dto.protocol, PROTOCOL_VERSION);
    assert_eq!(dto.last_event_seq, 9);
    assert!(dto.snapshot_version.is_none());
    assert!(dto.snapshot_seq.is_none());
    assert!(dto.event_floor.is_none());
    assert!(dto.oldest_event_seq.is_none());
    assert!(dto.event_ceiling.is_none());
    assert!(dto.projection_flags.is_none());
}

#[test]
fn typed_snapshot_debug_redacts_unknown_values() {
    let dto: SnapshotResponseDto = serde_json::from_value(serde_json::json!({"protocol":1,"last_event_seq":1,"refresh_token":"secret","path":"/home/user/private"})).unwrap();
    let debug = format!("{:?}", dto);
    assert!(!debug.contains("secret"));
    assert!(!debug.contains("/home/user/private"));
    assert!(debug.contains("extra_field_count"));
}

#[tokio::test]
async fn snapshot_projection_metadata_covers_empty_stale_and_ahead_cursors() {
    let database = std::sync::Arc::new(
        agentd_storage::Database::open_in_memory().expect("snapshot database opens"),
    );
    let scopes = vec!["project:read".to_string()];
    let (_, bootstrap_token) = database
        .create_pairing_grant(
            "snapshot-contract".to_string(),
            &scopes,
            chrono::Utc::now() + chrono::Duration::minutes(5),
        )
        .expect("snapshot pairing grant creates");
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("snapshot listener binds");
    let address = listener
        .local_addr()
        .expect("snapshot listener address reads");
    let server_database = database.clone();
    let server =
        tokio::spawn(
            async move { axum::serve(listener, agentd_server::router(server_database)).await },
        );
    let invitation = format!("http://127.0.0.1:{}#{bootstrap_token}", address.port());
    let client = RemoteClient::pair_with_scopes(&invitation, "snapshot-contract", &scopes)
        .await
        .expect("snapshot pairing succeeds");

    let empty = client
        .snapshot_typed()
        .await
        .expect("empty snapshot dto decodes");
    assert_eq!(empty.snapshot_version, Some(1));
    assert_eq!(empty.snapshot_seq, Some(0));
    assert_eq!(empty.event_floor, Some(0));
    assert_eq!(empty.oldest_event_seq, Some(0));
    assert_eq!(empty.event_ceiling, Some(0));
    assert_eq!(empty.last_event_seq, 0);
    assert!(!empty.snapshot_required);
    assert_eq!(
        empty.projection_flags.as_deref(),
        Some(
            [
                "projects".to_string(),
                "bots".to_string(),
                "tasks".to_string(),
                "dependencies".to_string(),
                "runs".to_string(),
                "worktrees".to_string(),
                "messages".to_string(),
                "artifacts".to_string(),
                "events".to_string(),
                "unread_counts".to_string(),
            ]
            .as_slice()
        )
    );

    let project = database
        .create_project(
            "snapshot-contract".to_string(),
            "/tmp/snapshot-contract-private-root".to_string(),
        )
        .expect("snapshot project creates");
    let current = client
        .snapshot_typed_after(0)
        .await
        .expect("current snapshot decodes");
    assert_eq!(current.event_floor, Some(0));
    assert_eq!(current.oldest_event_seq, Some(1));
    assert_eq!(current.event_ceiling, Some(current.last_event_seq));
    assert!(!current.snapshot_required);
    assert_eq!(current.extra["events"].as_array().map(Vec::len), Some(1));

    let ahead = client
        .snapshot_typed_after(current.event_ceiling.unwrap() + 1)
        .await
        .expect("ahead snapshot decodes");
    assert!(ahead.snapshot_required);
    assert_eq!(ahead.event_floor, Some(0));
    assert_eq!(ahead.event_ceiling, Some(current.last_event_seq));
    assert!(ahead.extra["events"].as_array().unwrap().is_empty());

    for index in 0..(agentd_storage::EVENT_REPLAY_WINDOW as usize + 2) {
        database
            .create_task(
                project.id,
                format!("snapshot stale task {index}"),
                String::new(),
                None,
            )
            .expect("snapshot stale task creates");
    }
    let stale = client
        .snapshot_typed_after(0)
        .await
        .expect("stale snapshot decodes");
    assert!(stale.snapshot_required);
    assert!(stale.event_floor.unwrap_or_default() > 0);
    assert!(stale.oldest_event_seq.unwrap_or_default() > 1);
    assert!(stale.extra["events"].as_array().unwrap().is_empty());

    server.abort();
    let _ = server.await;
}
