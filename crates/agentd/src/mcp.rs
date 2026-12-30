use agentd_orchestration::{ProjectToolExecutor, ProjectToolRequest, ToolActorContext, ToolError};
use serde_json::{json, Map, Value};
use std::{
    io::{self, BufRead, Write},
    path::Path,
};

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// Serve newline-delimited JSON-RPC requests over stdio.
///
/// The executor performs the authoritative authorization check for every tool
/// call. Tool visibility returned by `tools/list` is only a convenience for the
/// client and is never used as an authorization decision.
pub(crate) fn serve_stdio<R, W>(
    mut reader: R,
    mut writer: W,
    executor: &ProjectToolExecutor,
    actor: &ToolActorContext,
) -> io::Result<()>
where
    R: BufRead,
    W: Write,
{
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }

        let response = match serde_json::from_str::<Value>(&line) {
            Ok(value) => handle_json_value(value, executor, actor),
            Err(_) => Some(error_response(Value::Null, -32700, "Parse error")),
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut writer, &response).map_err(io::Error::other)?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
    }
    Ok(())
}

fn handle_json_value(
    value: Value,
    executor: &ProjectToolExecutor,
    actor: &ToolActorContext,
) -> Option<Value> {
    let Some(object) = value.as_object() else {
        return Some(error_response(Value::Null, -32600, "Invalid Request"));
    };
    let has_id = object.contains_key("id");
    let id = object.get("id").cloned().unwrap_or(Value::Null);

    let valid_id = matches!(id, Value::Null | Value::String(_) | Value::Number(_));
    let method = object.get("method").and_then(Value::as_str);
    let jsonrpc_is_valid = object.get("jsonrpc").and_then(Value::as_str) == Some("2.0");
    if !valid_id || method.is_none() || !jsonrpc_is_valid {
        return has_id.then(|| error_response(id, -32600, "Invalid Request"));
    }

    let params = object.get("params").cloned();
    let result = dispatch_method(method.expect("checked above"), params, executor, actor);
    if !has_id {
        return None;
    }
    Some(match result {
        Ok(result) => success_response(id, result),
        Err(RpcFailure::InvalidParams) => error_response(id, -32602, "Invalid params"),
        Err(RpcFailure::MethodNotFound) => error_response(id, -32601, "Method not found"),
    })
}

enum RpcFailure {
    InvalidParams,
    MethodNotFound,
}

fn dispatch_method(
    method: &str,
    params: Option<Value>,
    executor: &ProjectToolExecutor,
    actor: &ToolActorContext,
) -> Result<Value, RpcFailure> {
    match method {
        "initialize" => {
            ensure_object_or_missing(params)?;
            Ok(json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {"tools": {}},
                "serverInfo": {
                    "name": "agentd",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }))
        }
        "notifications/initialized" | "ping" => {
            ensure_object_or_missing(params)?;
            Ok(json!({}))
        }
        "tools/list" => {
            ensure_object_or_missing(params)?;
            let tools = executor
                .list_tools(actor)
                .into_iter()
                .map(|descriptor| {
                    json!({
                        "name": descriptor.name,
                        "description": descriptor.description,
                        "inputSchema": tool_input_schema(&descriptor.name),
                    })
                })
                .collect::<Vec<_>>();
            Ok(json!({"tools": tools}))
        }
        "tools/call" => dispatch_tool_call(params, executor, actor),
        _ => Err(RpcFailure::MethodNotFound),
    }
}

fn dispatch_tool_call(
    params: Option<Value>,
    executor: &ProjectToolExecutor,
    actor: &ToolActorContext,
) -> Result<Value, RpcFailure> {
    let params = params
        .and_then(|value| value.as_object().cloned())
        .ok_or(RpcFailure::InvalidParams)?;
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .ok_or(RpcFailure::InvalidParams)?;

    // A name absent from the complete catalog is an unavailable project tool,
    // while a catalogued tool is always sent to execute for a fresh permission
    // check, even when it was omitted from this actor's tools/list response.
    if !ProjectToolExecutor::catalog()
        .iter()
        .any(|descriptor| descriptor.name == name)
    {
        return Ok(tool_error_result(
            "project tool is unavailable in this executor",
        ));
    }

    let mut arguments = match params.get("arguments") {
        None => Map::new(),
        Some(Value::Object(arguments)) => arguments.clone(),
        Some(_) => return Err(RpcFailure::InvalidParams),
    };
    arguments.insert("tool".to_string(), Value::String(name.to_string()));
    arguments
        .entry("project_id".to_string())
        .or_insert_with(|| Value::String(actor.project_id.to_string()));

    let request = serde_json::from_value::<ProjectToolRequest>(Value::Object(arguments))
        .map_err(|_| RpcFailure::InvalidParams)?;
    match executor.execute(actor, request) {
        Ok(response) => {
            let structured = sanitize_output(
                serde_json::to_value(response).map_err(|_| RpcFailure::InvalidParams)?,
            );
            let text = serde_json::to_string(&structured).map_err(|_| RpcFailure::InvalidParams)?;
            Ok(json!({
                "content": [{"type": "text", "text": text}],
                "structuredContent": structured,
                "isError": false,
            }))
        }
        Err(error) => Ok(tool_error_result(tool_error_message(&error))),
    }
}

fn ensure_object_or_missing(params: Option<Value>) -> Result<(), RpcFailure> {
    match params {
        None | Some(Value::Object(_)) => Ok(()),
        _ => Err(RpcFailure::InvalidParams),
    }
}

fn success_response(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error_response(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tool_error_result(message: &str) -> Value {
    json!({
        "content": [{"type": "text", "text": message}],
        "structuredContent": {"error": message},
        "isError": true,
    })
}

fn tool_error_message(error: &ToolError) -> &'static str {
    match error {
        ToolError::PermissionDenied => "project tool is not authorized",
        ToolError::MissingScope { .. } => "project tool is missing a required scope",
        ToolError::RoleDenied => "actor role is not permitted for this project tool",
        ToolError::ProjectMismatch => "project does not match the actor context",
        ToolError::ResourceProjectMismatch => "resource does not belong to the actor project",
        ToolError::InvalidRequest => "project tool request is invalid",
        ToolError::Unavailable => "project tool is unavailable in this executor",
        ToolError::VersionConflict => "optimistic concurrency conflict",
        ToolError::Storage(_) => "project tool storage operation failed",
    }
}

fn sanitize_output(value: Value) -> Value {
    match value {
        Value::Array(values) => Value::Array(values.into_iter().map(sanitize_output).collect()),
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .map(|(key, value)| {
                    let value = match key.as_str() {
                        "root_path" => Value::String("<project-root>".to_string()),
                        "system_prompt" | "credential_ref" => {
                            Value::String("<redacted>".to_string())
                        }
                        "path" | "worktree_path" => sanitize_path_value(value),
                        _ if key.to_ascii_lowercase().contains("secret")
                            || key.to_ascii_lowercase().contains("token") =>
                        {
                            Value::String("<redacted>".to_string())
                        }
                        _ => sanitize_output(value),
                    };
                    (key, value)
                })
                .collect(),
        ),
        Value::String(value) if is_absolute_path(&value) => Value::String("<redacted-path>".into()),
        value => value,
    }
}

fn sanitize_path_value(value: Value) -> Value {
    match value {
        Value::String(path) if is_absolute_path(&path) => Value::String("<redacted-path>".into()),
        other => sanitize_output(other),
    }
}

fn is_absolute_path(path: &str) -> bool {
    Path::new(path).is_absolute()
        || path.starts_with("\\\\")
        || (path.len() >= 3
            && path.as_bytes()[0].is_ascii_alphabetic()
            && path.as_bytes()[1] == b':'
            && (path.as_bytes()[2] == b'/' || path.as_bytes()[2] == b'\\'))
}

fn tool_input_schema(name: &str) -> Value {
    let mut properties = Map::new();
    properties.insert(
        "project_id".into(),
        json!({
            "type": "string",
            "format": "uuid",
            "description": "Project ID. Defaults to the actor project and is checked on every call."
        }),
    );
    let mut required = Vec::new();
    let string = |description: &str| json!({"type": "string", "description": description});
    let uuid =
        |description: &str| json!({"type": "string", "format": "uuid", "description": description});
    let integer = |description: &str| json!({"type": "integer", "description": description});
    let optional_uuid = |description: &str| json!({"anyOf": [{"type": "string", "format": "uuid"}, {"type": "null"}], "description": description});
    let optional_string = |description: &str| json!({"anyOf": [{"type": "string"}, {"type": "null"}], "description": description});
    let optional_integer = |description: &str| json!({"anyOf": [{"type": "integer"}, {"type": "null"}], "description": description});

    match name {
        "project.read" | "bot.list" | "task.list" => {}
        "bot.soul.read" => {
            properties.insert("bot_id".into(), uuid("Bot ID whose soul should be read"));
            required.push("bot_id");
        }
        "bot.soul.update" => {
            properties.insert(
                "bot_id".into(),
                uuid("Bot ID whose soul should be replaced"),
            );
            properties.insert(
                "expected_version".into(),
                integer("Current Bot version required for optimistic concurrency"),
            );
            properties.insert(
                "soul_markdown".into(),
                string("Replacement SOUL.md Markdown content"),
            );
            required.extend(["bot_id", "expected_version", "soul_markdown"]);
        }
        "bot.memory.read" => {
            properties.insert(
                "bot_id".into(),
                uuid("Bot ID whose main memory should be read"),
            );
            required.push("bot_id");
        }
        "bot.memory.append_fact" => {
            properties.insert(
                "bot_id".into(),
                uuid("Bot ID whose main memory should be updated"),
            );
            properties.insert(
                "expected_version".into(),
                integer("Current Bot version required for optimistic concurrency"),
            );
            properties.insert(
                "fact".into(),
                string("One non-empty, single-line fact to prepend to MEMORY.md"),
            );
            required.extend(["bot_id", "expected_version", "fact"]);
        }
        "bot.memory.search" => {
            properties.insert(
                "bot_id".into(),
                uuid("Bot ID whose memory should be searched"),
            );
            properties.insert("query".into(), string("Keyword query"));
            properties.insert(
                "limit".into(),
                integer("Maximum number of matching lines to return"),
            );
            required.extend(["bot_id", "query", "limit"]);
        }
        "bot.memory.note.list" => {
            properties.insert(
                "bot_id".into(),
                uuid("Bot ID whose memory notes should be listed"),
            );
            required.push("bot_id");
        }
        "bot.memory.note.read" => {
            properties.insert("bot_id".into(), uuid("Bot ID that owns the memory note"));
            properties.insert("topic".into(), string("Memory note topic"));
            required.extend(["bot_id", "topic"]);
        }
        "bot.memory.note.write" => {
            properties.insert("bot_id".into(), uuid("Bot ID that owns the memory note"));
            properties.insert("topic".into(), string("Memory note topic"));
            properties.insert("content".into(), string("Memory note Markdown content"));
            properties.insert(
                "expected_version".into(),
                optional_integer("Expected note version, or null when creating a note"),
            );
            required.extend(["bot_id", "topic", "content"]);
        }
        "task.create" => {
            properties.insert("title".into(), string("Task title"));
            properties.insert("description".into(), string("Task description"));
            properties.insert("assignee_bot_id".into(), optional_uuid("Worker Bot ID"));
            required.push("title");
        }
        "task.assign" => {
            properties.insert("task_id".into(), uuid("Task ID"));
            properties.insert("expected_version".into(), integer("Expected task version"));
            properties.insert("assignee_bot_id".into(), optional_uuid("Worker Bot ID"));
            required.extend(["task_id", "expected_version"]);
        }
        "task.update" => {
            properties.insert("task_id".into(), uuid("Task ID"));
            properties.insert("expected_version".into(), integer("Expected task version"));
            properties.insert(
                "status".into(),
                json!({"type": ["string", "null"], "enum": [
                    "backlog", "ready", "dispatching", "running", "waiting_user", "review",
                    "cancel_requested", "cancelled", "failed", "completed", "archived", null
                ]}),
            );
            properties.insert(
                "delivery_status".into(),
                json!({"type": ["string", "null"], "enum": [
                    "none", "proposed", "approved", "merging", "merged", "rejected", "merge_failed", null
                ]}),
            );
            required.extend(["task_id", "expected_version"]);
        }
        "task.add_dependency" => {
            properties.insert("task_id".into(), uuid("Task ID"));
            properties.insert("depends_on_task_id".into(), uuid("Dependency task ID"));
            required.extend(["task_id", "depends_on_task_id"]);
        }
        "project.schedule" => {
            properties.insert("coordinator_bot_id".into(), uuid("Coordinator Bot ID"));
            required.push("coordinator_bot_id");
        }
        "message.send" => {
            properties.insert("task_id".into(), optional_uuid("Task ID"));
            properties.insert("recipient_bot_id".into(), optional_uuid("Recipient Bot ID"));
            properties.insert("body".into(), string("Message body"));
            required.push("body");
        }
        "artifact.publish" => {
            properties.insert("task_id".into(), optional_uuid("Task ID"));
            properties.insert("kind".into(), string("Artifact kind"));
            properties.insert("path".into(), string("Project-relative artifact path"));
            properties.insert("sha256".into(), optional_string("Optional SHA-256 value"));
            properties.insert("mime_type".into(), optional_string("Optional MIME type"));
            properties.insert("size_bytes".into(), integer("Artifact size in bytes"));
            required.extend(["kind", "path", "size_bytes"]);
        }
        "worktree.diff" => {
            properties.insert("worktree_id".into(), uuid("Worktree ID"));
            required.push("worktree_id");
        }
        "run.status" => {
            properties.insert("run_id".into(), uuid("Run ID"));
            required.push("run_id");
        }
        "run.request_input" => {
            properties.insert("run_id".into(), uuid("Run ID"));
            properties.insert("input".into(), string("Input for the Run"));
            required.extend(["run_id", "input"]);
        }
        "human.ask" => {
            properties.insert("task_id".into(), optional_uuid("Task ID"));
            properties.insert("question".into(), string("Question for a human"));
            required.push("question");
        }
        "task.merge" => {
            properties.insert("task_id".into(), uuid("Task ID"));
            properties.insert("expected_version".into(), integer("Expected task version"));
            required.extend(["task_id", "expected_version"]);
        }
        "project.push" => {
            properties.insert("branch".into(), optional_string("Optional branch name"));
        }
        "worktree.cleanup" => {
            properties.insert("worktree_id".into(), uuid("Worktree ID"));
            properties.insert(
                "expected_version".into(),
                integer("Expected worktree version"),
            );
            properties.insert("force".into(), json!({"type": "boolean"}));
            required.extend(["worktree_id", "expected_version"]);
        }
        _ => {}
    }

    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": true,
    })
}
