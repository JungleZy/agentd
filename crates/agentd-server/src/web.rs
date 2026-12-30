use super::*;
use axum::{http::header, response::Response};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration as StdDuration, Instant},
};

struct WebSocketTicket {
    client: AuthClient,
    kind: String,
    run_id: Option<RunId>,
    expires_at: Instant,
}

static WEBSOCKET_TICKETS: LazyLock<Mutex<HashMap<String, WebSocketTicket>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn issue_websocket_ticket(
    client: AuthClient,
    kind: String,
    run_id: Option<RunId>,
) -> String {
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let ticket = WebSocketTicket {
        client,
        kind,
        run_id,
        expires_at: Instant::now() + StdDuration::from_secs(60),
    };
    let mut tickets = WEBSOCKET_TICKETS.lock().expect("websocket ticket lock");
    tickets.retain(|_, value| value.expires_at > Instant::now());
    tickets.insert(token.clone(), ticket);
    token
}

pub(crate) fn authenticate_websocket(
    headers: &HeaderMap,
    state: &AppState,
    ticket: Option<&str>,
    kind: &str,
    run_id: Option<RunId>,
    required_scope: &str,
) -> Result<AuthClient, ApiError> {
    if headers.get("authorization").is_some() {
        return authenticate(headers, state, required_scope);
    }
    let token = ticket.ok_or(ApiError::Unauthorized)?;
    let mut tickets = WEBSOCKET_TICKETS.lock().expect("websocket ticket lock");
    let ticket = tickets.remove(token).ok_or(ApiError::Unauthorized)?;
    if ticket.expires_at <= Instant::now() || ticket.kind != kind || ticket.run_id != run_id {
        return Err(ApiError::Unauthorized);
    }
    if !ticket
        .client
        .granted_scopes
        .iter()
        .any(|scope| scope == required_scope)
    {
        return Err(ApiError::Forbidden);
    }
    Ok(ticket.client)
}

const INDEX: &str = include_str!("../static/index.html");
const APP: &str = include_str!("../static/app.js");
const CHAT_STATE: &str = include_str!("../static/chat-state.js");
const STYLE: &str = include_str!("../static/style.css");

pub(crate) async fn web_index() -> Response {
    static_response(INDEX, "text/html; charset=utf-8")
}

pub(crate) async fn web_app_script() -> Response {
    static_response(APP, "text/javascript; charset=utf-8")
}

pub(crate) async fn web_chat_state_script() -> Response {
    static_response(CHAT_STATE, "text/javascript; charset=utf-8")
}

pub(crate) async fn web_stylesheet() -> Response {
    static_response(STYLE, "text/css; charset=utf-8")
}

fn static_response(body: &'static str, content_type: &'static str) -> Response {
    Response::builder()
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, "no-cache")
        .body(body.into())
        .expect("static response builds")
}
