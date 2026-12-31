use crate::{
    cli::{
        ConfigCommand, DecisionStatusArg, DeliveryStatusArg, HostsCommand, McpConfigFormat,
        McpRole, MergePolicyArg, OutboxStatusArg, PairCommand, RemoteCommand,
        RemoteDecisionCommand, RemoteDeliveryCommand, RemoteMemoryProposalCommand, SecretsCommand,
    },
    config_sync::{self, SyncSummary},
    doctor,
    host_config::{HostEntry, HostStore},
    paths, project_config,
    secrets::{validate_secret_name, SecretStore},
};
use agentd_domain::ProjectId;
use agentd_orchestration::{ProjectToolExecutor, ToolActorContext, ToolActorRole};
use agentd_remote::{RemoteClient, RemoteClientMetadata};
use agentd_storage::Database;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const REMOTE_PROTOCOL_VERSION: u32 = 1;
const DEFAULT_MEMORY_SEARCH_LIMIT: usize = 50;
const MAX_REMOTE_WORKTREE_DIFF_BYTES: usize = 256 * 1024;

pub async fn run_serve(bind: SocketAddr, data_dir: Option<PathBuf>) -> Result<()> {
    crate::runtime::serve_command(bind, data_dir).await
}

pub fn run_mcp(
    project_id: ProjectId,
    role: McpRole,
    bot_id: Option<uuid::Uuid>,
    scopes: Vec<String>,
    data_dir: Option<PathBuf>,
) -> Result<()> {
    let data_dir = data_dir.unwrap_or_else(paths::default_data_dir);
    std::fs::create_dir_all(&data_dir)?;
    let database_path = data_dir.join("agentd.sqlite3");
    let database = Arc::new(Database::open(&database_path)?);
    let executor = ProjectToolExecutor::new(database);
    let actor = ToolActorContext {
        project_id,
        bot_id,
        role: match role {
            McpRole::Worker => ToolActorRole::Worker,
            McpRole::Coordinator => ToolActorRole::Coordinator,
            McpRole::User => ToolActorRole::AuthorizedUser,
        },
        scopes,
    };
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    crate::mcp::serve_stdio(stdin.lock(), stdout.lock(), &executor, &actor)?;
    Ok(())
}

fn mcp_role_name(role: McpRole) -> &'static str {
    match role {
        McpRole::Worker => "worker",
        McpRole::Coordinator => "coordinator",
        McpRole::User => "user",
    }
}

fn mcp_stdio_args(
    project_id: ProjectId,
    role: McpRole,
    bot_id: Option<uuid::Uuid>,
    scopes: &[String],
) -> Vec<String> {
    let mut args = vec![
        "mcp".to_string(),
        "--project-id".to_string(),
        project_id.to_string(),
        "--role".to_string(),
        mcp_role_name(role).to_string(),
    ];
    if let Some(bot_id) = bot_id {
        args.push("--bot-id".to_string());
        args.push(bot_id.to_string());
    }
    if !scopes.is_empty() {
        args.push("--scope".to_string());
        args.extend(scopes.iter().cloned());
    }
    args
}

pub(crate) fn mcp_config_output(
    project_id: ProjectId,
    role: McpRole,
    bot_id: Option<uuid::Uuid>,
    scopes: Vec<String>,
    format: McpConfigFormat,
) -> Result<String> {
    let args = mcp_stdio_args(project_id, role, bot_id, &scopes);
    let server = serde_json::json!({
        "command": "agentd",
        "args": args,
    });
    match format {
        McpConfigFormat::Json => Ok(serde_json::to_string_pretty(&server)?),
        McpConfigFormat::ClaudeJson => Ok(serde_json::to_string_pretty(
            &serde_json::json!({"mcpServers": {"agentd": server}}),
        )?),
        McpConfigFormat::CodexToml => {
            let args = serde_json::to_string(&args)?;
            Ok(format!(
                "[mcp_servers.agentd]\ncommand = \"agentd\"\nargs = {args}\n"
            ))
        }
    }
}

pub fn run_mcp_config(
    project_id: ProjectId,
    role: McpRole,
    bot_id: Option<uuid::Uuid>,
    scopes: Vec<String>,
    format: McpConfigFormat,
) -> Result<()> {
    println!(
        "{}",
        mcp_config_output(project_id, role, bot_id, scopes, format)?
    );
    Ok(())
}
pub fn run_probe(json: bool, skip_version: bool) -> Result<()> {
    let reports = agentd_adapters::probe_all_agents_with_path(None, !skip_version);
    if json {
        println!("{}",serde_json::to_string(&reports.iter().map(|x|serde_json::json!({"name":x.display_name,"status":format!("{:?}",x.status),"path":x.resolved_path,"version":x.version,"diagnostic":x.diagnostic})).collect::<Vec<_>>())?);
    } else {
        for x in reports {
            println!(
                "{}: {:?}, path={}, version={}",
                x.display_name,
                x.status,
                x.resolved_path
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "-".into()),
                x.version.unwrap_or_else(|| "-".into())
            );
        }
    }
    Ok(())
}
pub fn run_validate(root: PathBuf, json: bool) -> Result<()> {
    let c = project_config::load_project(&root).map_err(|e| anyhow!(e))?;
    let bots: Vec<_> = c
        .bots
        .iter()
        .map(|bot| {
            serde_json::json!({
                "role": bot.role,
                "has_soul": bot.soul_markdown.is_some() || !bot.role_markdown.trim().is_empty(),
                "has_memory": bot.memory_markdown.is_some(),
                "role_length": bot.role_markdown.len(),
            })
        })
        .collect();
    if json {
        println!(
            "{}",
            serde_json::json!({"root":c.root,"config_keys":c.values.iter().map(|(k,_)|k).collect::<Vec<_>>(),"config_count":c.values.len(),"bots":bots})
        );
    } else {
        println!(
            "valid project {}\nconfiguration items: {}\nbots:",
            c.root.display(),
            c.values.len()
        );
        for b in &c.bots {
            println!(
                "  {} (has_soul: {}, has_memory: {})",
                b.role,
                b.soul_markdown.is_some() || !b.role_markdown.trim().is_empty(),
                b.memory_markdown.is_some()
            );
        }
    }
    Ok(())
}

pub fn run_config_import(
    project_root: PathBuf,
    project_id: uuid::Uuid,
    data_dir: Option<PathBuf>,
    overwrite: bool,
    json: bool,
) -> Result<()> {
    let summary = config_sync::import_project(project_root, project_id, data_dir, overwrite)?;
    print_sync_summary(&summary, json)
}

pub fn run_config_export(
    project_root: PathBuf,
    project_id: uuid::Uuid,
    data_dir: Option<PathBuf>,
    force: bool,
    json: bool,
) -> Result<()> {
    let summary = config_sync::export_project(project_root, project_id, data_dir, force)?;
    print_sync_summary(&summary, json)
}

fn print_sync_summary(summary: &SyncSummary, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(summary)?);
    } else {
        println!("created: {}", format_roles(&summary.created));
        println!("updated: {}", format_roles(&summary.updated));
        println!("skipped: {}", format_roles(&summary.skipped));
    }
    Ok(())
}

fn format_roles(roles: &[String]) -> String {
    if roles.is_empty() {
        "-".into()
    } else {
        roles.join(", ")
    }
}
pub async fn run_status(url: String, json: bool) -> Result<()> {
    let base = url.trim_end_matches('/');
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?;
    let health = client
        .get(format!("{base}/api/v1/health"))
        .send()
        .await?
        .error_for_status()?
        .json::<serde_json::Value>()
        .await?;
    let hello = client
        .get(format!("{base}/api/v1/hello"))
        .send()
        .await?
        .error_for_status()?
        .json::<serde_json::Value>()
        .await?;
    let result = serde_json::json!({"health":health,"hello":hello});
    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        println!("health: {}", result["health"]);
        println!("host: {}", result["hello"]["host"]);
        println!("capabilities: {}", result["hello"]["capabilities"]);
    }
    Ok(())
}

/// Emit a deliberately small journal report. The current storage API does not expose
/// enumeration, so this command remains useful as a safe capability diagnostic and
/// never prints database paths, intent documents, prompts, or provider stderr.
pub fn run_run_journal(
    data_dir: Option<PathBuf>,
    project: Option<uuid::Uuid>,
    task: Option<uuid::Uuid>,
    run: Option<uuid::Uuid>,
    bot: Option<uuid::Uuid>,
    limit: u16,
    json: bool,
) -> Result<()> {
    let mut entries = Vec::new();
    if let Some(bot_id) = bot {
        let dir = data_dir.unwrap_or_else(paths::default_data_dir);
        let database = Database::open(dir.join("agentd.sqlite3"))?;
        for note in database.list_bot_memory_notes(bot_id)? {
            if !note.topic.starts_with("journal/") {
                continue;
            }
            if project.is_some_and(|id| note.project_id != id) {
                continue;
            }
            let parsed = serde_json::from_str::<serde_json::Value>(&note.content).ok();
            let object = parsed.as_ref().and_then(|v| v.as_object());
            let matches_uuid = |filter: Option<uuid::Uuid>, key: &str| {
                filter.is_none_or(|id| {
                    object.and_then(|o| o.get(key)).and_then(|v| v.as_str())
                        == Some(id.to_string()).as_deref()
                })
            };
            if !matches_uuid(task, "task_id") || !matches_uuid(run, "run_id") {
                continue;
            }
            let item = serde_json::json!({
                "topic": note.topic,
                "updated_at": note.updated_at,
                "status": object.and_then(|o| o.get("status")).and_then(|v| v.as_str()),
                "result": object.and_then(|o| o.get("result")).and_then(|v| v.as_str()),
                "source_sequence": object.and_then(|o| o.get("source_sequence")).and_then(|v| v.as_i64()),
                "failure": object.is_some_and(|o| o.get("failure").is_some()),
                "needs_reconcile": object.is_some_and(|o| o.get("needs_reconcile").and_then(|v| v.as_bool()).unwrap_or(false)),
            });
            entries.push(item);
            if entries.len() >= limit as usize {
                break;
            }
        }
    }
    let report = serde_json::json!({
        "available": bot.is_some(),
        "reason": if bot.is_some() { serde_json::Value::Null } else { serde_json::json!("bot filter required for local journal lookup") },
        "filters": { "project": project, "task": task, "run": run, "bot": bot },
        "limit": limit,
        "entries": entries,
        "counts": { "failure": entries.iter().filter(|e| e["failure"] == true).count(), "needs_reconcile": entries.iter().filter(|e| e["needs_reconcile"] == true).count() },
        "source_sequence": null
    });
    let failure_count = entries.iter().filter(|e| e["failure"] == true).count();
    let reconcile_count = entries
        .iter()
        .filter(|e| e["needs_reconcile"] == true)
        .count();
    if json {
        println!("{}", serde_json::to_string(&report)?);
    } else {
        println!(
            "run journal: {}",
            if bot.is_some() {
                "available"
            } else {
                "unavailable"
            }
        );
        println!("entries: {}", entries.len());
        println!("failures: {failure_count}");
        println!("needs_reconcile: {reconcile_count}");
    }
    Ok(())
}

pub fn run_hosts_list(config_dir: Option<PathBuf>, json: bool) -> Result<()> {
    let store = HostStore::new(config_dir.unwrap_or_else(paths::default_config_dir));
    let entries = store.list()?;
    if json {
        let output = entries
            .iter()
            .map(host_to_json)
            .collect::<Vec<serde_json::Value>>();
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        for entry in entries {
            let labels = if entry.default_labels.is_empty() {
                String::new()
            } else {
                format!(" labels={}", entry.default_labels.join(","))
            };
            let credential = entry
                .credential_ref
                .map(|value| format!(" credential_ref={value}"))
                .unwrap_or_default();
            println!("{} {}{}{}", entry.name, entry.url, labels, credential);
        }
    }
    Ok(())
}

pub fn run_hosts_add(
    config_dir: Option<PathBuf>,
    name: String,
    url: String,
    host_id: Option<String>,
    default_labels: Vec<String>,
    credential_ref: Option<String>,
) -> Result<()> {
    let store = HostStore::new(config_dir.unwrap_or_else(paths::default_config_dir));
    store.add(HostEntry {
        name,
        url,
        host_id,
        client_id: None,
        default_labels,
        credential_ref,
    })
}

pub fn run_hosts_remove(config_dir: Option<PathBuf>, alias: String) -> Result<()> {
    let store = HostStore::new(config_dir.unwrap_or_else(paths::default_config_dir));
    store.remove(&alias)
}

pub fn run_secrets_list(data_dir: Option<PathBuf>, json: bool) -> Result<()> {
    let store = SecretStore::new(data_dir.unwrap_or_else(paths::default_data_dir));
    let names = store.list()?;
    if json {
        println!("{}", serde_json::to_string_pretty(&names)?);
    } else {
        for name in names {
            println!("{name}");
        }
    }
    Ok(())
}

pub fn run_secrets_set(data_dir: Option<PathBuf>, name: String, from_stdin: bool) -> Result<()> {
    if !from_stdin {
        return Err(anyhow!("secrets set requires --from-stdin"));
    }
    let mut value = String::new();
    std::io::stdin().read_to_string(&mut value)?;
    let store = SecretStore::new(data_dir.unwrap_or_else(paths::default_data_dir));
    store.set(&name, &value)
}

pub fn run_secrets_delete(data_dir: Option<PathBuf>, name: String) -> Result<()> {
    let store = SecretStore::new(data_dir.unwrap_or_else(paths::default_data_dir));
    store.delete(&name)
}

#[derive(Debug, Deserialize)]
struct PairCreateResponse {
    protocol: u32,
    invitation: String,
    expires_at: String,
    requested_scopes: Vec<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct PairCreateOutput {
    invitation: String,
    expires_at: String,
    requested_scopes: Vec<String>,
}

#[derive(Debug, Serialize)]
struct PairCreateRequest<'a> {
    client_name: &'a str,
    requested_scopes: &'a [String],
}

#[derive(Debug, Deserialize)]
struct PairExchangeResponse {
    protocol: u32,
    client_id: uuid::Uuid,
    host_id: uuid::Uuid,
    refresh_token: String,
    granted_scopes: Vec<String>,
}

#[derive(Debug, Serialize)]
struct PairExchangeRequest<'a> {
    protocol: u32,
    bootstrap_token: &'a str,
    client_name: &'a str,
    requested_scopes: &'a [String],
}

#[derive(Debug, Serialize)]
pub(crate) struct PairExchangeOutput {
    alias: String,
    host_id: String,
    url: String,
    credential_ref: String,
    granted_scopes: Vec<String>,
}

fn parse_base_url(value: &str, require_loopback: bool) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(value).map_err(|_| anyhow!("invalid URL"))?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || (url.path() != "/" && !url.path().is_empty())
    {
        return Err(anyhow!("URL must be a base HTTP or HTTPS URL"));
    }
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err(anyhow!("URL must use HTTP or HTTPS and include a host"));
    }
    if require_loopback {
        let host = url.host_str().unwrap_or_default();
        let is_loopback = host
            .parse::<IpAddr>()
            .map(|address| address.is_loopback())
            .unwrap_or(false);
        if !is_loopback {
            return Err(anyhow!("pair create URL must use a loopback host"));
        }
    } else if url.scheme() == "http" {
        let host = url.host_str().unwrap_or_default();
        let is_loopback = host
            .parse::<IpAddr>()
            .map(|address| address.is_loopback())
            .unwrap_or(false);
        if !is_loopback {
            return Err(anyhow!("HTTP invitation URLs must use a loopback host"));
        }
    }
    Ok(url)
}

fn api_url(mut base: reqwest::Url, path: &str) -> reqwest::Url {
    base.set_path(path);
    base.set_query(None);
    base.set_fragment(None);
    base
}

fn parse_invitation(value: &str) -> Result<(reqwest::Url, String)> {
    let invitation = reqwest::Url::parse(value).map_err(|_| anyhow!("invalid invitation URL"))?;
    let token = invitation
        .fragment()
        .filter(|fragment| !fragment.is_empty())
        .ok_or_else(|| anyhow!("invitation URL has no pairing token"))?
        .to_string();
    let mut base = invitation;
    base.set_fragment(None);
    parse_base_url(base.as_str(), false)?;
    Ok((base, token))
}

fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| anyhow!("unable to create HTTP client"))
}

pub(crate) async fn pair_create_output(
    client_name: &str,
    url: &str,
    requested_scopes: Vec<String>,
) -> Result<PairCreateOutput> {
    if client_name.trim().is_empty() {
        return Err(anyhow!("client name is required"));
    }
    let base = parse_base_url(url, true)?;
    let response = http_client()?
        .post(api_url(base, "/api/v1/pair/create"))
        .json(&PairCreateRequest {
            client_name,
            requested_scopes: &requested_scopes,
        })
        .send()
        .await
        .map_err(|_| anyhow!("pair create request failed"))?;
    if !response.status().is_success() {
        return Err(anyhow!(
            "pair create request failed with status {}",
            response.status()
        ));
    }
    let response = response
        .json::<PairCreateResponse>()
        .await
        .map_err(|_| anyhow!("pair create response was invalid"))?;
    if response.protocol != REMOTE_PROTOCOL_VERSION || response.invitation.trim().is_empty() {
        return Err(anyhow!("pair create response has an invalid protocol"));
    }
    Ok(PairCreateOutput {
        invitation: response.invitation,
        expires_at: response.expires_at,
        requested_scopes: response.requested_scopes,
    })
}

pub async fn run_pair_create(
    client_name: String,
    url: String,
    requested_scopes: Vec<String>,
    json: bool,
) -> Result<()> {
    let output = pair_create_output(&client_name, &url, requested_scopes).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        println!("invitation: {}", output.invitation);
        println!("expires_at: {}", output.expires_at);
        println!(
            "requested_scopes: {}",
            if output.requested_scopes.is_empty() {
                "-".to_string()
            } else {
                output.requested_scopes.join(", ")
            }
        );
    }
    Ok(())
}

pub(crate) async fn pair_exchange_output(
    invitation: &str,
    alias: String,
    client_name: Option<String>,
    requested_scopes: Vec<String>,
    credential_ref: Option<String>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<PairExchangeOutput> {
    crate::host_config::validate_alias(&alias)?;
    let credential_ref = credential_ref.unwrap_or_else(|| format!("host-{alias}-token"));
    validate_secret_name(&credential_ref)?;
    let config_dir = config_dir.unwrap_or_else(paths::default_config_dir);
    let data_dir = data_dir.unwrap_or_else(paths::default_data_dir);
    let host_store = HostStore::new(&config_dir);
    if host_store.list()?.iter().any(|entry| entry.name == alias) {
        return Err(anyhow!("host alias already exists"));
    }
    let secret_store = SecretStore::new(&data_dir);
    if secret_store
        .list()?
        .iter()
        .any(|name| name == &credential_ref)
    {
        return Err(anyhow!("credential reference already exists"));
    }

    let (base_url, bootstrap_token) = parse_invitation(invitation)?;
    let client_name = client_name.unwrap_or_else(|| alias.clone());
    if client_name.trim().is_empty() {
        return Err(anyhow!("client name is required"));
    }
    let response = http_client()?
        .post(api_url(base_url.clone(), "/api/v1/pair/exchange"))
        .json(&PairExchangeRequest {
            protocol: REMOTE_PROTOCOL_VERSION,
            bootstrap_token: &bootstrap_token,
            client_name: &client_name,
            requested_scopes: &requested_scopes,
        })
        .send()
        .await
        .map_err(|_| anyhow!("pair exchange request failed"))?;
    if !response.status().is_success() {
        return Err(anyhow!(
            "pair exchange request failed with status {}",
            response.status()
        ));
    }
    let response = response
        .json::<PairExchangeResponse>()
        .await
        .map_err(|_| anyhow!("pair exchange response was invalid"))?;
    if response.protocol != REMOTE_PROTOCOL_VERSION || response.refresh_token.is_empty() {
        return Err(anyhow!("pair exchange response has an invalid protocol"));
    }

    let remote_client = RemoteClient::from_metadata(
        RemoteClientMetadata {
            protocol: response.protocol,
            base_url: base_url.to_string(),
            client_id: response.client_id,
            host_id: response.host_id,
        },
        response.refresh_token.clone(),
    )
    .map_err(|_| anyhow!("pair exchange response has invalid host metadata"))?;
    let metadata = remote_client.metadata();
    secret_store.set(&credential_ref, &response.refresh_token)?;
    let entry = HostEntry {
        name: alias.clone(),
        url: metadata.base_url.clone(),
        host_id: Some(metadata.host_id.to_string()),
        client_id: Some(metadata.client_id.to_string()),
        default_labels: Vec::new(),
        credential_ref: Some(credential_ref.clone()),
    };
    if let Err(error) = host_store.add(entry) {
        let _ = secret_store.delete(&credential_ref);
        return Err(error);
    }
    Ok(PairExchangeOutput {
        alias,
        host_id: metadata.host_id.to_string(),
        url: metadata.base_url,
        credential_ref,
        granted_scopes: response.granted_scopes,
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn run_pair_exchange(
    invitation: String,
    alias: String,
    client_name: Option<String>,
    requested_scopes: Vec<String>,
    credential_ref: Option<String>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = pair_exchange_output(
        &invitation,
        alias,
        client_name,
        requested_scopes,
        credential_ref,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        println!("alias: {}", output.alias);
        println!("host_id: {}", output.host_id);
        println!("url: {}", output.url);
        println!("credential_ref: {}", output.credential_ref);
        println!(
            "granted_scopes: {}",
            if output.granted_scopes.is_empty() {
                "-".to_string()
            } else {
                output.granted_scopes.join(", ")
            }
        );
    }
    Ok(())
}

pub(crate) async fn remote_probe_output(
    alias: &str,
    skip_version: bool,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    client
        .probe_agents(!skip_version)
        .await
        .map_err(|_| anyhow!("remote probe request failed"))
}

pub async fn run_remote_probe(
    alias: String,
    skip_version: bool,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_probe_output(&alias, skip_version, config_dir, data_dir).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        let agents = output
            .get("agents")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| anyhow!("remote probe response was invalid"))?;
        for agent in agents {
            let display_name = agent
                .get("display_name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");
            let status = agent
                .get("status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");
            let path = agent
                .get("resolved_path")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("-");
            let version = agent
                .get("version")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("-");
            println!("{display_name}: status={status}, path={path}, version={version}");
        }
    }
    Ok(())
}

fn remote_client_for_alias(
    alias: &str,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    require_client_id: bool,
) -> Result<RemoteClient> {
    crate::host_config::validate_alias(alias)?;
    let host_store = HostStore::new(config_dir.unwrap_or_else(paths::default_config_dir));
    let entry = host_store
        .list()?
        .into_iter()
        .find(|entry| entry.name == alias)
        .ok_or_else(|| anyhow!("host alias not found"))?;
    let credential_ref = entry
        .credential_ref
        .ok_or_else(|| anyhow!("host has no credential reference"))?;
    let host_id = entry
        .host_id
        .as_deref()
        .ok_or_else(|| anyhow!("host has no host id"))?
        .parse::<uuid::Uuid>()
        .map_err(|_| anyhow!("host id is invalid"))?;
    let client_id = match entry.client_id.as_deref() {
        Some(value) => value
            .parse::<uuid::Uuid>()
            .map_err(|_| anyhow!("host client id is invalid"))?,
        None if require_client_id => {
            return Err(anyhow!(
                "host has no client id; pair the host again before connecting"
            ))
        }
        None => uuid::Uuid::nil(),
    };
    let token = SecretStore::new(data_dir.unwrap_or_else(paths::default_data_dir))
        .read(&credential_ref)
        .map_err(|_| anyhow!("host credential could not be read"))?;
    RemoteClient::from_metadata(
        RemoteClientMetadata {
            protocol: REMOTE_PROTOCOL_VERSION,
            base_url: entry.url,
            client_id,
            host_id,
        },
        token,
    )
    .map_err(|_| anyhow!("host metadata is invalid"))
}

/// Return the validated base URL and bearer token for a configured Host.
///
/// `agentd-remote` intentionally keeps its HTTP transport private.  The
/// proposal API was added after that crate's public surface, so the CLI uses
/// these fixed JSON endpoints directly while retaining the same host config
/// and secret validation as `RemoteClient`.
fn remote_http_context(
    alias: &str,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<(reqwest::Url, String)> {
    let client = remote_client_for_alias(alias, config_dir.clone(), data_dir.clone(), false)?;
    let host_store = HostStore::new(config_dir.unwrap_or_else(paths::default_config_dir));
    let entry = host_store
        .list()?
        .into_iter()
        .find(|entry| entry.name == alias)
        .ok_or_else(|| anyhow!("host alias not found"))?;
    let credential_ref = entry
        .credential_ref
        .ok_or_else(|| anyhow!("host has no credential reference"))?;
    let token = SecretStore::new(data_dir.unwrap_or_else(paths::default_data_dir))
        .read(&credential_ref)
        .map_err(|_| anyhow!("host credential could not be read"))?;
    Ok((client.base_url().clone(), token))
}

async fn remote_memory_proposal_request_raw(
    alias: &str,
    path: &str,
    query: &[(&str, String)],
    body: Option<serde_json::Value>,
    operation: &str,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<(reqwest::StatusCode, serde_json::Value)> {
    let (base_url, token) = remote_http_context(alias, config_dir, data_dir)?;
    let mut url = api_url(base_url, &format!("/api/v1{path}"));
    if !query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (name, value) in query {
            pairs.append_pair(name, value);
        }
    }
    let client = http_client()?;
    let request = match body {
        Some(body) => client.post(url).json(&body),
        None => client.get(url),
    };
    let response = request
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| anyhow!("remote {operation} request failed"))?;
    let status = response.status();
    if !status.is_success() {
        return Ok((status, serde_json::Value::Null));
    }
    let value = response
        .json::<serde_json::Value>()
        .await
        .map_err(|_| anyhow!("remote {operation} response was invalid"))?;
    Ok((status, value))
}

async fn remote_memory_proposal_request(
    alias: &str,
    path: &str,
    query: &[(&str, String)],
    body: Option<serde_json::Value>,
    operation: &str,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let (status, value) = remote_memory_proposal_request_raw(
        alias, path, query, body, operation, config_dir, data_dir,
    )
    .await?;
    if !status.is_success() {
        return Err(anyhow!("remote {operation} request failed"));
    }
    Ok(value)
}

pub(crate) async fn remote_connect_output(
    alias: &str,
    after: i64,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, true)?;
    let response = client
        .connect(after)
        .await
        .map_err(|_| anyhow!("remote connect request failed"))?;
    let fields = ["host_id", "granted_scopes", "capabilities", "event_replay"];
    if fields.iter().any(|field| response.get(*field).is_none()) {
        return Err(anyhow!("remote connect response was invalid"));
    }
    let mut output = serde_json::Map::new();
    for field in fields {
        output.insert(field.to_string(), response[field].clone());
    }
    if let Some(last_event_seq) = response.get("last_event_seq") {
        output.insert("last_event_seq".to_string(), last_event_seq.clone());
    }
    Ok(serde_json::Value::Object(output))
}

pub async fn run_remote_connect(
    alias: String,
    after: i64,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_connect_output(&alias, after, config_dir, data_dir).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        println!("host_id: {}", output["host_id"]);
        println!(
            "granted_scopes: {}",
            format_json_list(&output["granted_scopes"])
        );
        println!(
            "capabilities: {}",
            format_json_list(&output["capabilities"])
        );
        println!("event_replay: {}", output["event_replay"]);
        if let Some(last_event_seq) = output.get("last_event_seq") {
            println!("last_event_seq: {last_event_seq}");
        }
    }
    Ok(())
}

pub(crate) async fn remote_projects_output(
    alias: &str,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let snapshot = client
        .snapshot()
        .await
        .map_err(|_| anyhow!("remote snapshot request failed"))?;
    let projects = snapshot
        .get("projects")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| anyhow!("remote snapshot response was invalid"))?;
    let bots = snapshot
        .get("bots")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| anyhow!("remote snapshot response was invalid"))?;
    let tasks = snapshot
        .get("tasks")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| anyhow!("remote snapshot response was invalid"))?;
    let bot_counts = count_by_project(bots);
    let task_counts = count_by_project(tasks);
    let mut output_projects = Vec::with_capacity(projects.len());
    for project in projects {
        let id = project
            .get("id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| anyhow!("remote snapshot project was invalid"))?;
        let name = project
            .get("name")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| anyhow!("remote snapshot project was invalid"))?;
        output_projects.push(serde_json::json!({
            "id": id,
            "name": name,
            "bot_count": bot_counts.get(id).copied().unwrap_or(0),
            "task_count": task_counts.get(id).copied().unwrap_or(0),
        }));
    }
    Ok(serde_json::json!({
        "host_id": snapshot.get("host").and_then(|host| host.get("id")).cloned(),
        "projects": output_projects,
    }))
}

fn count_by_project(values: &[serde_json::Value]) -> std::collections::BTreeMap<String, usize> {
    let mut counts = std::collections::BTreeMap::new();
    for value in values {
        if let Some(project_id) = value.get("project_id").and_then(serde_json::Value::as_str) {
            *counts.entry(project_id.to_string()).or_insert(0) += 1;
        }
    }
    counts
}

pub async fn run_remote_projects(
    alias: String,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_projects_output(&alias, config_dir, data_dir).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        println!("host_id: {}", output["host_id"]);
        let projects = output["projects"]
            .as_array()
            .ok_or_else(|| anyhow!("remote projects response was invalid"))?;
        if projects.is_empty() {
            println!("projects: -");
        } else {
            for project in projects {
                println!(
                    "project {} ({}) bots={} tasks={}",
                    project["name"], project["id"], project["bot_count"], project["task_count"]
                );
            }
        }
    }
    Ok(())
}

fn sanitized_project_policy_output(
    response: serde_json::Value,
    project_id: uuid::Uuid,
) -> Result<serde_json::Value> {
    let project = response
        .get("project")
        .ok_or_else(|| anyhow!("remote project policy response was invalid"))?;
    let returned_id = project
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow!("remote project policy response was invalid"))?;
    if returned_id != project_id.to_string() {
        return Err(anyhow!("remote project policy response was invalid"));
    }
    let merge_policy = project
        .get("merge_policy")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow!("remote project policy response was invalid"))?;
    let version = project
        .get("version")
        .and_then(serde_json::Value::as_i64)
        .ok_or_else(|| anyhow!("remote project policy response was invalid"))?;
    Ok(serde_json::json!({
        "project": {
            "id": returned_id,
            "merge_policy": merge_policy,
            "version": version,
        }
    }))
}

pub(crate) async fn remote_project_policy_output(
    alias: &str,
    project_id: uuid::Uuid,
    policy: MergePolicyArg,
    expected_version: i64,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let response = client
        .update_project_merge_policy(project_id, expected_version, policy.as_str())
        .await
        .map_err(|_| anyhow!("remote project policy request failed"))?;
    sanitized_project_policy_output(response, project_id)
}

pub async fn run_remote_project_policy(
    alias: String,
    project_id: uuid::Uuid,
    policy: MergePolicyArg,
    expected_version: i64,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_project_policy_output(
        &alias,
        project_id,
        policy,
        expected_version,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        let project = output
            .get("project")
            .ok_or_else(|| anyhow!("remote project policy response was invalid"))?;
        println!("project_id: {}", project["id"]);
        println!("merge_policy: {}", project["merge_policy"]);
        println!("version: {}", project["version"]);
    }
    Ok(())
}

fn sanitized_task_policy_output(
    response: serde_json::Value,
    task_id: uuid::Uuid,
) -> Result<serde_json::Value> {
    let task = response
        .get("task")
        .ok_or_else(|| anyhow!("remote task policy response was invalid"))?;
    let returned_id = task
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow!("remote task policy response was invalid"))?;
    if returned_id != task_id.to_string() {
        return Err(anyhow!("remote task policy response was invalid"));
    }
    let version = task
        .get("version")
        .and_then(serde_json::Value::as_i64)
        .ok_or_else(|| anyhow!("remote task policy response was invalid"))?;
    let merge_policy_override = task
        .get("merge_policy_override")
        .cloned()
        .ok_or_else(|| anyhow!("remote task policy response was invalid"))?;
    if !merge_policy_override.is_null() && !merge_policy_override.is_string() {
        return Err(anyhow!("remote task policy response was invalid"));
    }
    Ok(serde_json::json!({
        "task": {
            "id": returned_id,
            "merge_policy_override": merge_policy_override,
            "version": version,
        }
    }))
}

pub(crate) async fn remote_task_policy_output(
    alias: &str,
    task_id: uuid::Uuid,
    expected_version: i64,
    policy: Option<MergePolicyArg>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let policy = policy.map(MergePolicyArg::as_str);
    let response = client
        .update_task_merge_policy(task_id, expected_version, policy)
        .await
        .map_err(|_| anyhow!("remote task policy request failed"))?;
    sanitized_task_policy_output(response, task_id)
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_task_policy(
    alias: String,
    task_id: uuid::Uuid,
    expected_version: i64,
    policy: Option<MergePolicyArg>,
    clear: bool,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    if policy.is_none() && !clear {
        return Err(anyhow!("task policy requires --policy or --clear"));
    }
    let output = remote_task_policy_output(
        &alias,
        task_id,
        expected_version,
        policy,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        let task = output
            .get("task")
            .ok_or_else(|| anyhow!("remote task policy response was invalid"))?;
        println!("task_id: {}", task["id"]);
        println!("merge_policy_override: {}", task["merge_policy_override"]);
        println!("version: {}", task["version"]);
    }
    Ok(())
}

pub(crate) async fn remote_schedule_output(
    alias: &str,
    project_id: uuid::Uuid,
    coordinator_bot_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let result = client
        .schedule_project(project_id, coordinator_bot_id)
        .await
        .map_err(|_| anyhow!("remote schedule request failed"))?;
    let dispatched = result
        .get("dispatched")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| anyhow!("remote schedule response was invalid"))?
        .iter()
        .map(|record| {
            let task_id = record
                .get("task")
                .and_then(|task| task.get("id"))
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| anyhow!("remote schedule response was invalid"))?;
            let run_id = record
                .get("run")
                .and_then(|run| run.get("id"))
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| anyhow!("remote schedule response was invalid"))?;
            Ok(serde_json::json!({"task_id": task_id, "run_id": run_id}))
        })
        .collect::<Result<Vec<_>>>()?;
    let blocked = result
        .get("blocked")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| anyhow!("remote schedule response was invalid"))?
        .iter()
        .map(|record| {
            let task_id = record
                .get("task_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| anyhow!("remote schedule response was invalid"))?;
            let reason = record
                .get("reason")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| anyhow!("remote schedule response was invalid"))?;
            Ok(serde_json::json!({"task_id": task_id, "reason": reason}))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(serde_json::json!({
        "project_id": project_id,
        "coordinator_bot_id": coordinator_bot_id,
        "dispatched": dispatched,
        "blocked": blocked,
    }))
}

pub async fn run_remote_schedule(
    alias: String,
    project_id: uuid::Uuid,
    coordinator_bot_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output =
        remote_schedule_output(&alias, project_id, coordinator_bot_id, config_dir, data_dir)
            .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        println!("project_id: {}", output["project_id"]);
        println!("coordinator_bot_id: {}", output["coordinator_bot_id"]);
        let dispatched = output["dispatched"].as_array().cloned().unwrap_or_default();
        println!("dispatched: {}", dispatched.len());
        for record in dispatched {
            println!("  task {} -> run {}", record["task_id"], record["run_id"]);
        }
        let blocked = output["blocked"].as_array().cloned().unwrap_or_default();
        println!("blocked: {}", blocked.len());
        for record in blocked {
            println!("  task {}: {}", record["task_id"], record["reason"]);
        }
    }
    Ok(())
}

pub(crate) async fn remote_schedule_provision_output(
    alias: &str,
    project_id: uuid::Uuid,
    coordinator_bot_id: uuid::Uuid,
    base_branch: Option<String>,
    auto_create_worktree: bool,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let result = client
        .schedule_and_provision(
            project_id,
            coordinator_bot_id,
            base_branch.as_deref(),
            auto_create_worktree,
        )
        .await
        .map_err(|_| anyhow!("remote schedule-provision request failed"))?;
    let dispatched = result
        .get("dispatched")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| anyhow!("remote schedule-provision response was invalid"))?
        .iter()
        .map(|record| {
            let task_id = record
                .get("task")
                .and_then(|task| task.get("id"))
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| anyhow!("remote schedule-provision response was invalid"))?;
            let run_id = record
                .get("run")
                .and_then(|run| run.get("id"))
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| anyhow!("remote schedule-provision response was invalid"))?;
            let mut output = serde_json::Map::new();
            output.insert("task_id".to_string(), serde_json::json!(task_id));
            output.insert("run_id".to_string(), serde_json::json!(run_id));
            if let Some(error) = record
                .get("worktree_error")
                .and_then(serde_json::Value::as_str)
            {
                output.insert("worktree_error".to_string(), serde_json::json!(error));
            }
            Ok(serde_json::Value::Object(output))
        })
        .collect::<Result<Vec<_>>>()?;
    let blocked = result
        .get("blocked")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| anyhow!("remote schedule-provision response was invalid"))?
        .iter()
        .map(|record| {
            let task_id = record
                .get("task_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| anyhow!("remote schedule-provision response was invalid"))?;
            let reason = record
                .get("reason")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| anyhow!("remote schedule-provision response was invalid"))?;
            Ok(serde_json::json!({"task_id": task_id, "reason": reason}))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(serde_json::json!({
        "project_id": project_id,
        "coordinator_bot_id": coordinator_bot_id,
        "base_branch": base_branch,
        "auto_create_worktree": auto_create_worktree,
        "dispatched": dispatched,
        "blocked": blocked,
    }))
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_schedule_provision(
    alias: String,
    project_id: uuid::Uuid,
    coordinator_bot_id: uuid::Uuid,
    base_branch: Option<String>,
    no_worktree: bool,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_schedule_provision_output(
        &alias,
        project_id,
        coordinator_bot_id,
        base_branch,
        !no_worktree,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        println!("project_id: {}", output["project_id"]);
        println!("coordinator_bot_id: {}", output["coordinator_bot_id"]);
        println!("base_branch: {}", output["base_branch"]);
        println!("auto_create_worktree: {}", output["auto_create_worktree"]);
        let dispatched = output["dispatched"].as_array().cloned().unwrap_or_default();
        println!("dispatched: {}", dispatched.len());
        for record in dispatched {
            println!("  task {} -> run {}", record["task_id"], record["run_id"]);
            if let Some(error) = record.get("worktree_error") {
                println!("    worktree_error: {error}");
            }
        }
        let blocked = output["blocked"].as_array().cloned().unwrap_or_default();
        println!("blocked: {}", blocked.len());
        for record in blocked {
            println!("  task {}: {}", record["task_id"], record["reason"]);
        }
    }
    Ok(())
}

fn read_regular_file(path: &Path) -> Result<String> {
    let metadata =
        std::fs::symlink_metadata(path).map_err(|_| anyhow!("unable to read set file"))?;
    if metadata.file_type().is_symlink() {
        return Err(anyhow!("set file must not be a symbolic link"));
    }
    if !metadata.is_file() {
        return Err(anyhow!("set file must be a regular file"));
    }
    std::fs::read_to_string(path).map_err(|_| anyhow!("unable to read set file"))
}

pub(crate) async fn remote_bot_soul_output(
    alias: &str,
    bot_id: uuid::Uuid,
    set_file: Option<PathBuf>,
    expected_version: Option<i64>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let output = match (set_file, expected_version) {
        (Some(path), Some(expected_version)) => {
            let soul_markdown = read_regular_file(&path)?;
            let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
            client
                .update_bot_soul(bot_id, expected_version, &soul_markdown)
                .await
                .map_err(|_| anyhow!("remote bot soul update request failed"))?
        }
        (Some(_), None) => {
            return Err(anyhow!(
                "--expected-version is required when --set-file is provided"
            ))
        }
        (None, Some(_)) => {
            return Err(anyhow!(
                "--set-file is required when --expected-version is provided"
            ))
        }
        (None, None) => {
            let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
            client
                .get_bot_soul(bot_id)
                .await
                .map_err(|_| anyhow!("remote bot soul request failed"))?
        }
    };
    if !output.is_object()
        || output.get("bot_id").and_then(serde_json::Value::as_str) != Some(&bot_id.to_string())
        || output
            .get("soul_markdown")
            .and_then(serde_json::Value::as_str)
            .is_none()
        || output
            .get("version")
            .and_then(serde_json::Value::as_i64)
            .is_none()
    {
        return Err(anyhow!("remote bot soul response was invalid"));
    }
    Ok(output)
}

pub async fn run_remote_bot_soul(
    alias: String,
    bot_id: uuid::Uuid,
    set_file: Option<PathBuf>,
    expected_version: Option<i64>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_bot_soul_output(
        &alias,
        bot_id,
        set_file,
        expected_version,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        println!("bot_id: {}", output["bot_id"]);
        println!("version: {}", output["version"]);
        println!("soul:");
        let soul = output["soul_markdown"]
            .as_str()
            .ok_or_else(|| anyhow!("remote bot soul response was invalid"))?;
        print!("{soul}");
        if !soul.ends_with('\n') {
            println!();
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_bot_memory_output(
    alias: &str,
    bot_id: uuid::Uuid,
    append_fact: Option<String>,
    expected_version: Option<i64>,
    search: Option<String>,
    limit: Option<usize>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    if append_fact.is_some() && search.is_some() {
        return Err(anyhow!(
            "--append-fact and --search cannot be used together"
        ));
    }
    if append_fact.is_some() && expected_version.is_none() {
        return Err(anyhow!(
            "--expected-version is required when --append-fact is provided"
        ));
    }
    if append_fact.is_none() && expected_version.is_some() {
        return Err(anyhow!("--expected-version requires --append-fact"));
    }
    if search.is_none() && limit.is_some() {
        return Err(anyhow!("--limit requires --search"));
    }

    let searching = search.is_some();
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let output = match (append_fact, search) {
        (Some(fact), None) => client
            .append_bot_memory_fact(
                bot_id,
                expected_version.expect("append fact version was checked"),
                &fact,
            )
            .await
            .map_err(|_| anyhow!("remote bot memory append request failed"))?,
        (None, Some(query)) => client
            .search_bot_memory(bot_id, &query, limit.unwrap_or(DEFAULT_MEMORY_SEARCH_LIMIT))
            .await
            .map_err(|_| anyhow!("remote bot memory search request failed"))?,
        (None, None) => client
            .get_bot_memory(bot_id)
            .await
            .map_err(|_| anyhow!("remote bot memory request failed"))?,
        (Some(_), Some(_)) => unreachable!("append and search were checked above"),
    };
    if output.get("bot_id").and_then(serde_json::Value::as_str) != Some(&bot_id.to_string()) {
        return Err(anyhow!("remote bot memory response was invalid"));
    }
    if searching {
        if output
            .get("hits")
            .and_then(serde_json::Value::as_array)
            .is_none()
            || output
                .get("query")
                .and_then(serde_json::Value::as_str)
                .is_none()
            || output
                .get("limit")
                .and_then(serde_json::Value::as_u64)
                .is_none()
        {
            return Err(anyhow!("remote bot memory search response was invalid"));
        }
    } else if output
        .get("memory_markdown")
        .and_then(serde_json::Value::as_str)
        .is_none()
        || output
            .get("version")
            .and_then(serde_json::Value::as_i64)
            .is_none()
    {
        return Err(anyhow!("remote bot memory response was invalid"));
    }
    Ok(output)
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_bot_memory(
    alias: String,
    bot_id: uuid::Uuid,
    append_fact: Option<String>,
    expected_version: Option<i64>,
    search: Option<String>,
    limit: Option<usize>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let searching = search.is_some();
    let output = remote_bot_memory_output(
        &alias,
        bot_id,
        append_fact,
        expected_version,
        search,
        limit,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else if searching {
        println!("bot_id: {}", output["bot_id"]);
        println!("query: {}", output["query"]);
        println!("limit: {}", output["limit"]);
        let hits = output["hits"]
            .as_array()
            .ok_or_else(|| anyhow!("remote bot memory search response was invalid"))?;
        println!("hits: {}", hits.len());
        for hit in hits {
            let source = format_memory_hit_source(hit.get("source"));
            let line_number = hit
                .get("line_number")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let snippet = hit
                .get("snippet")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            println!("  {source}:{line_number}: {snippet}");
        }
    } else {
        println!("bot_id: {}", output["bot_id"]);
        println!("version: {}", output["version"]);
        println!("memory:");
        let memory = output["memory_markdown"]
            .as_str()
            .ok_or_else(|| anyhow!("remote bot memory response was invalid"))?;
        print!("{memory}");
        if !memory.ends_with('\n') {
            println!();
        }
    }
    Ok(())
}

fn format_memory_hit_source(source: Option<&serde_json::Value>) -> String {
    match source {
        Some(value) if value.as_str() == Some("main_memory") => "main_memory".to_string(),
        Some(value) => value
            .get("note")
            .and_then(|note| note.get("topic"))
            .and_then(serde_json::Value::as_str)
            .map(|topic| format!("note:{topic}"))
            .unwrap_or_else(|| "unknown".to_string()),
        None => "unknown".to_string(),
    }
}

fn cap_worktree_diff_output(mut output: serde_json::Value) -> Result<serde_json::Value> {
    let patch = output
        .get("patch")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow!("remote worktree diff response was invalid"))?
        .to_string();
    let service_max_bytes = output
        .get("max_bytes")
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .unwrap_or(MAX_REMOTE_WORKTREE_DIFF_BYTES);
    let max_bytes = service_max_bytes.min(MAX_REMOTE_WORKTREE_DIFF_BYTES);
    if patch.len() > max_bytes {
        let mut boundary = max_bytes;
        while boundary > 0 && !patch.is_char_boundary(boundary) {
            boundary -= 1;
        }
        let patch = &patch[..boundary];
        output["patch"] = serde_json::Value::String(patch.to_string());
        output["bytes"] = serde_json::Value::from(patch.len());
        output["max_bytes"] = serde_json::Value::from(max_bytes);
        output["truncated"] = serde_json::Value::Bool(true);
    }
    Ok(output)
}

pub(crate) async fn remote_worktree_diff_output(
    alias: &str,
    worktree_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let output = client
        .worktree_diff(worktree_id, Some(MAX_REMOTE_WORKTREE_DIFF_BYTES))
        .await
        .map_err(|_| anyhow!("remote worktree diff request failed"))?;
    cap_worktree_diff_output(output)
}

pub async fn run_remote_worktree_diff(
    alias: String,
    worktree_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_worktree_diff_output(&alias, worktree_id, config_dir, data_dir).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        println!("worktree_id: {}", output["worktree_id"]);
        println!("project_id: {}", output["project_id"]);
        println!(
            "task_id: {}",
            output.get("task_id").unwrap_or(&serde_json::Value::Null)
        );
        println!("branch: {}", output["branch"]);
        println!("dirty: {}", output["dirty"]);
        println!("bytes: {} / {}", output["bytes"], output["max_bytes"]);
        println!("truncated: {}", output["truncated"]);
        let files = output["files"]
            .as_array()
            .ok_or_else(|| anyhow!("remote worktree diff response was invalid"))?;
        println!("files: {}", files.len());
        for file in files {
            println!(
                "  {} {} +{} -{}",
                file.get("status")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("?"),
                file.get("path")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("?"),
                file.get("insertions")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0),
                file.get("deletions")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0)
            );
        }
        println!("patch:");
        let patch = output["patch"]
            .as_str()
            .ok_or_else(|| anyhow!("remote worktree diff response was invalid"))?;
        print!("{patch}");
        if !patch.ends_with('\n') {
            println!();
        }
    }
    Ok(())
}

pub(crate) async fn remote_mcp_config_output(
    alias: &str,
    run_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let response = client
        .run_mcp_config(run_id)
        .await
        .map_err(|_| anyhow!("remote MCP config request failed"))?;
    let command = response
        .get("command")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow!("remote MCP config response was invalid"))?;
    let args = response
        .get("args")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| anyhow!("remote MCP config response was invalid"))?;
    if args.iter().any(|arg| arg.as_str().is_none()) {
        return Err(anyhow!("remote MCP config response was invalid"));
    }
    let protocol = response
        .get("protocol")
        .cloned()
        .ok_or_else(|| anyhow!("remote MCP config response was invalid"))?;
    let response_run_id = response
        .get("run_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow!("remote MCP config response was invalid"))?;
    if response_run_id != run_id.to_string() || command.trim().is_empty() {
        return Err(anyhow!("remote MCP config response was invalid"));
    }
    let project_id = response
        .get("project_id")
        .cloned()
        .ok_or_else(|| anyhow!("remote MCP config response was invalid"))?;
    let bot_id = response
        .get("bot_id")
        .cloned()
        .ok_or_else(|| anyhow!("remote MCP config response was invalid"))?;
    let role = response
        .get("role")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow!("remote MCP config response was invalid"))?;
    Ok(serde_json::json!({
        "protocol": protocol,
        "run_id": response_run_id,
        "project_id": project_id,
        "bot_id": bot_id,
        "role": role,
        "command": command,
        "args": args,
    }))
}

pub async fn run_remote_mcp_config(
    alias: String,
    run_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_mcp_config_output(&alias, run_id, config_dir, data_dir).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        println!("command: {}", output["command"]);
        println!("args:");
        for arg in output["args"]
            .as_array()
            .ok_or_else(|| anyhow!("remote MCP config response was invalid"))?
        {
            println!("  {}", arg.as_str().unwrap_or(""));
        }
    }
    Ok(())
}

pub(crate) async fn remote_task_retry_output(
    alias: &str,
    task_id: uuid::Uuid,
    expected_version: i64,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let output = client
        .retry_task(task_id, expected_version)
        .await
        .map_err(|_| anyhow!("remote task retry request failed"))?;
    let returned_task_id = output
        .get("task")
        .and_then(|task| task.get("id"))
        .and_then(serde_json::Value::as_str);
    if returned_task_id != Some(&task_id.to_string()) {
        return Err(anyhow!("remote task retry response was invalid"));
    }
    Ok(output)
}

pub async fn run_remote_task_retry(
    alias: String,
    task_id: uuid::Uuid,
    expected_version: i64,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output =
        remote_task_retry_output(&alias, task_id, expected_version, config_dir, data_dir).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        let task = output
            .get("task")
            .ok_or_else(|| anyhow!("remote task retry response was invalid"))?;
        println!("task_id: {}", task["id"]);
        println!("status: {}", task["status"]);
        println!("delivery_status: {}", task["delivery_status"]);
        println!("version: {}", task["version"]);
    }
    Ok(())
}

pub(crate) async fn remote_worktree_root_output(
    alias: &str,
    project_id: uuid::Uuid,
    expected_version: i64,
    worktree_root: Option<String>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let response = client
        .update_project_worktree_root(project_id, expected_version, worktree_root)
        .await
        .map_err(|_| anyhow!("remote worktree root request failed"))?;
    let project = response
        .get("project")
        .ok_or_else(|| anyhow!("remote worktree root response was invalid"))?;
    let returned_id = project
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow!("remote worktree root response was invalid"))?;
    if returned_id != project_id.to_string() {
        return Err(anyhow!("remote worktree root response was invalid"));
    }
    let worktree_root = project
        .get("worktree_root")
        .cloned()
        .ok_or_else(|| anyhow!("remote worktree root response was invalid"))?;
    if !worktree_root.is_null() && !worktree_root.is_string() {
        return Err(anyhow!("remote worktree root response was invalid"));
    }
    let version = project
        .get("version")
        .and_then(serde_json::Value::as_i64)
        .ok_or_else(|| anyhow!("remote worktree root response was invalid"))?;
    Ok(serde_json::json!({
        "project": {
            "id": returned_id,
            "worktree_root": worktree_root,
            "version": version,
        }
    }))
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_worktree_root(
    alias: String,
    project_id: uuid::Uuid,
    expected_version: i64,
    path: Option<String>,
    clear: bool,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    if clear == path.is_some() {
        return Err(anyhow!(
            "worktree root requires exactly one of --path or --clear"
        ));
    }
    let output = remote_worktree_root_output(
        &alias,
        project_id,
        expected_version,
        path,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        let project = output
            .get("project")
            .ok_or_else(|| anyhow!("remote worktree root response was invalid"))?;
        println!("project_id: {}", project["id"]);
        println!("worktree_root: {}", project["worktree_root"]);
        println!("version: {}", project["version"]);
    }
    Ok(())
}

pub(crate) async fn remote_outbox_output(
    alias: &str,
    status: Option<OutboxStatusArg>,
    limit: usize,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let response = client
        .list_outbox_effects(status.map(OutboxStatusArg::as_str), limit)
        .await
        .map_err(|_| anyhow!("remote outbox request failed"))?;
    if response
        .get("effects")
        .and_then(serde_json::Value::as_array)
        .is_none()
    {
        return Err(anyhow!("remote outbox response was invalid"));
    }
    Ok(response)
}

pub async fn run_remote_outbox(
    alias: String,
    status: Option<OutboxStatusArg>,
    limit: usize,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_outbox_output(&alias, status, limit, config_dir, data_dir).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        let effects = output
            .get("effects")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| anyhow!("remote outbox response was invalid"))?;
        println!("effects: {}", effects.len());
        for effect in effects {
            let id = effect
                .get("id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("?");
            let kind = effect
                .get("kind")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("?");
            let entity_kind = effect
                .get("entity_kind")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("?");
            let entity_id = effect
                .get("entity_id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("?");
            let effect_status = effect
                .get("status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("?");
            let attempts = effect
                .get("attempts")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0);
            println!(
                "  {id} {kind} {entity_kind}:{entity_id} status={effect_status} attempts={attempts}"
            );
        }
    }
    Ok(())
}

fn sanitized_memory_proposal(
    value: &serde_json::Value,
    expected_project_id: Option<uuid::Uuid>,
    expected_proposal_id: Option<uuid::Uuid>,
) -> Result<serde_json::Value> {
    let operation = "memory proposal";
    let object = value
        .as_object()
        .ok_or_else(|| anyhow!("remote {operation} response was invalid"))?;
    let id = sanitize_uuid_field(object, "id", operation)?;
    if expected_proposal_id
        .is_some_and(|expected| id.as_str() != Some(expected.to_string().as_str()))
    {
        return Err(anyhow!("remote {operation} response was invalid"));
    }
    let project_id = sanitize_uuid_field(object, "project_id", operation)?;
    if expected_project_id
        .is_some_and(|expected| project_id.as_str() != Some(expected.to_string().as_str()))
    {
        return Err(anyhow!("remote {operation} response was invalid"));
    }
    let state = sanitize_string_field(object, "state", operation)?;
    if !matches!(
        state.as_str(),
        Some("suggested" | "accepted" | "rejected" | "superseded")
    ) {
        return Err(anyhow!("remote {operation} response was invalid"));
    }
    let mut output = serde_json::Map::new();
    output.insert("id".to_string(), id);
    output.insert("project_id".to_string(), project_id);
    output.insert(
        "bot_id".to_string(),
        sanitize_uuid_field(object, "bot_id", operation)?,
    );
    output.insert(
        "task_id".to_string(),
        sanitize_optional_uuid_field(object, "task_id", operation)?,
    );
    output.insert(
        "run_id".to_string(),
        sanitize_optional_uuid_field(object, "run_id", operation)?,
    );
    output.insert("state".to_string(), state);
    output.insert(
        "content_hash".to_string(),
        sanitize_string_field(object, "content_hash", operation)?,
    );
    output.insert(
        "request_id".to_string(),
        sanitize_string_field(object, "request_id", operation)?,
    );
    output.insert(
        "version".to_string(),
        sanitize_i64_field(object, "version", operation)?,
    );
    output.insert(
        "created_at".to_string(),
        sanitize_string_field(object, "created_at", operation)?,
    );
    output.insert(
        "updated_at".to_string(),
        sanitize_string_field(object, "updated_at", operation)?,
    );
    Ok(serde_json::Value::Object(output))
}

fn sanitized_memory_proposal_response(
    response: serde_json::Value,
    expected_project_id: Option<uuid::Uuid>,
    expected_proposal_id: Option<uuid::Uuid>,
) -> Result<serde_json::Value> {
    require_lifecycle_protocol(&response, "memory proposal")?;
    let proposal = response
        .get("proposal")
        .ok_or_else(|| anyhow!("remote memory proposal response was invalid"))?;
    Ok(serde_json::json!({
        "protocol": REMOTE_PROTOCOL_VERSION,
        "proposal": sanitized_memory_proposal(proposal, expected_project_id, expected_proposal_id)?,
    }))
}

fn sanitized_memory_proposal_list_response(
    response: serde_json::Value,
    project_id: uuid::Uuid,
) -> Result<serde_json::Value> {
    require_lifecycle_protocol(&response, "memory proposal list")?;
    let returned_project_id = response
        .get("project_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow!("remote memory proposal list response was invalid"))?;
    if returned_project_id != project_id.to_string() {
        return Err(anyhow!("remote memory proposal list response was invalid"));
    }
    let proposals = response
        .get("proposals")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| anyhow!("remote memory proposal list response was invalid"))?
        .iter()
        .map(|proposal| sanitized_memory_proposal(proposal, Some(project_id), None))
        .collect::<Result<Vec<_>>>()?;
    Ok(serde_json::json!({
        "protocol": REMOTE_PROTOCOL_VERSION,
        "project_id": project_id,
        "proposals": proposals,
    }))
}

fn print_memory_proposal(proposal: &serde_json::Value) -> Result<()> {
    println!("proposal_id: {}", proposal["id"]);
    println!("project_id: {}", proposal["project_id"]);
    println!("bot_id: {}", proposal["bot_id"]);
    println!("task_id: {}", proposal["task_id"]);
    println!("run_id: {}", proposal["run_id"]);
    println!("state: {}", proposal["state"]);
    println!("content_hash: {}", proposal["content_hash"]);
    println!("request_id: {}", proposal["request_id"]);
    println!("version: {}", proposal["version"]);
    println!("created_at: {}", proposal["created_at"]);
    println!("updated_at: {}", proposal["updated_at"]);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_memory_proposal_list_output(
    alias: &str,
    project_id: uuid::Uuid,
    bot_id: Option<uuid::Uuid>,
    task_id: Option<uuid::Uuid>,
    run_id: Option<uuid::Uuid>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let mut query = Vec::new();
    if let Some(bot_id) = bot_id {
        query.push(("bot_id", bot_id.to_string()));
    }
    if let Some(task_id) = task_id {
        query.push(("task_id", task_id.to_string()));
    }
    if let Some(run_id) = run_id {
        query.push(("run_id", run_id.to_string()));
    }
    let response = remote_memory_proposal_request(
        alias,
        &format!("/projects/{project_id}/memory-proposals"),
        &query,
        None,
        "memory proposal list",
        config_dir,
        data_dir,
    )
    .await?;
    sanitized_memory_proposal_list_response(response, project_id)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_memory_proposal_create_output(
    alias: &str,
    project_id: uuid::Uuid,
    bot_id: uuid::Uuid,
    task_id: Option<uuid::Uuid>,
    run_id: Option<uuid::Uuid>,
    summary: String,
    content: String,
    source_start: Option<i64>,
    source_end: Option<i64>,
    source_marker: Option<String>,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    if summary.trim().is_empty() {
        return Err(anyhow!("memory proposal summary is required"));
    }
    if content.trim().is_empty() {
        return Err(anyhow!("memory proposal content is required"));
    }
    if source_start
        .zip(source_end)
        .is_some_and(|(start, end)| start > end)
    {
        return Err(anyhow!("memory proposal source range is invalid"));
    }
    let response = remote_memory_proposal_request(
        alias,
        &format!("/projects/{project_id}/memory-proposals"),
        &[],
        Some(serde_json::json!({
            "protocol": REMOTE_PROTOCOL_VERSION,
            "request_id": request_id,
            "bot_id": bot_id,
            "task_id": task_id,
            "run_id": run_id,
            "summary": summary,
            "content": content,
            "source_start": source_start,
            "source_end": source_end,
            "source_marker": source_marker,
        })),
        "memory proposal create",
        config_dir,
        data_dir,
    )
    .await?;
    sanitized_memory_proposal_response(response, Some(project_id), None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_memory_proposal_show_output(
    alias: &str,
    proposal_id: uuid::Uuid,
    project_id: Option<uuid::Uuid>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let query = project_id
        .map(|project_id| vec![("project_id", project_id.to_string())])
        .unwrap_or_default();
    let response = remote_memory_proposal_request(
        alias,
        &format!("/memory-proposals/{proposal_id}"),
        &query,
        None,
        "memory proposal show",
        config_dir,
        data_dir,
    )
    .await?;
    sanitized_memory_proposal_response(response, project_id, Some(proposal_id))
}

#[allow(clippy::too_many_arguments)]
async fn remote_memory_proposal_transition_output(
    alias: &str,
    proposal_id: uuid::Uuid,
    project_id: Option<uuid::Uuid>,
    expected_version: i64,
    request_id: uuid::Uuid,
    action: &str,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    if !matches!(action, "accept" | "reject" | "supersede") {
        return Err(anyhow!("unsupported memory proposal transition"));
    }
    let body = serde_json::json!({
        "protocol": REMOTE_PROTOCOL_VERSION,
        "request_id": request_id,
        "expected_version": expected_version,
        "project_id": project_id,
    });
    let (status, mut response) = remote_memory_proposal_request_raw(
        alias,
        &format!("/memory-proposals/{proposal_id}/{action}"),
        &[],
        Some(body.clone()),
        &format!("memory proposal {action}"),
        config_dir.clone(),
        data_dir.clone(),
    )
    .await?;
    if status == reqwest::StatusCode::NOT_FOUND {
        let mut transition_body = body;
        transition_body["state"] = serde_json::Value::String(match action {
            "accept" => "accepted".to_string(),
            "reject" => "rejected".to_string(),
            "supersede" => "superseded".to_string(),
            _ => unreachable!("action was checked above"),
        });
        let (fallback_status, fallback_response) = remote_memory_proposal_request_raw(
            alias,
            &format!("/memory-proposals/{proposal_id}/transition"),
            &[],
            Some(transition_body),
            &format!("memory proposal {action}"),
            config_dir,
            data_dir,
        )
        .await?;
        if !fallback_status.is_success() {
            return Err(anyhow!("remote memory proposal {action} request failed"));
        }
        response = fallback_response;
    } else if !status.is_success() {
        return Err(anyhow!("remote memory proposal {action} request failed"));
    }
    sanitized_memory_proposal_response(response, project_id, Some(proposal_id))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_memory_proposal_accept_output(
    alias: &str,
    proposal_id: uuid::Uuid,
    project_id: Option<uuid::Uuid>,
    expected_version: i64,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    remote_memory_proposal_transition_output(
        alias,
        proposal_id,
        project_id,
        expected_version,
        request_id,
        "accept",
        config_dir,
        data_dir,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_memory_proposal_reject_output(
    alias: &str,
    proposal_id: uuid::Uuid,
    project_id: Option<uuid::Uuid>,
    expected_version: i64,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    remote_memory_proposal_transition_output(
        alias,
        proposal_id,
        project_id,
        expected_version,
        request_id,
        "reject",
        config_dir,
        data_dir,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_memory_proposal_supersede_output(
    alias: &str,
    proposal_id: uuid::Uuid,
    project_id: Option<uuid::Uuid>,
    expected_version: i64,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    remote_memory_proposal_transition_output(
        alias,
        proposal_id,
        project_id,
        expected_version,
        request_id,
        "supersede",
        config_dir,
        data_dir,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_memory_proposal_list(
    alias: String,
    project_id: uuid::Uuid,
    bot_id: Option<uuid::Uuid>,
    task_id: Option<uuid::Uuid>,
    run_id: Option<uuid::Uuid>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_memory_proposal_list_output(
        &alias, project_id, bot_id, task_id, run_id, config_dir, data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        let proposals = output["proposals"]
            .as_array()
            .ok_or_else(|| anyhow!("remote memory proposal list response was invalid"))?;
        println!("project_id: {project_id}");
        println!("proposals: {}", proposals.len());
        for proposal in proposals {
            print_memory_proposal(proposal)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_memory_proposal_create(
    alias: String,
    project_id: uuid::Uuid,
    bot_id: uuid::Uuid,
    task_id: Option<uuid::Uuid>,
    run_id: Option<uuid::Uuid>,
    summary: String,
    content: String,
    source_start: Option<i64>,
    source_end: Option<i64>,
    source_marker: Option<String>,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_memory_proposal_create_output(
        &alias,
        project_id,
        bot_id,
        task_id,
        run_id,
        summary,
        content,
        source_start,
        source_end,
        source_marker,
        request_id,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        print_memory_proposal(&output["proposal"])?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_memory_proposal_show(
    alias: String,
    proposal_id: uuid::Uuid,
    project_id: Option<uuid::Uuid>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output =
        remote_memory_proposal_show_output(&alias, proposal_id, project_id, config_dir, data_dir)
            .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        print_memory_proposal(&output["proposal"])?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_memory_proposal_accept(
    alias: String,
    proposal_id: uuid::Uuid,
    project_id: Option<uuid::Uuid>,
    expected_version: i64,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_memory_proposal_accept_output(
        &alias,
        proposal_id,
        project_id,
        expected_version,
        request_id,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        print_memory_proposal(&output["proposal"])?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_memory_proposal_reject(
    alias: String,
    proposal_id: uuid::Uuid,
    project_id: Option<uuid::Uuid>,
    expected_version: i64,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_memory_proposal_reject_output(
        &alias,
        proposal_id,
        project_id,
        expected_version,
        request_id,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        print_memory_proposal(&output["proposal"])?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_memory_proposal_supersede(
    alias: String,
    proposal_id: uuid::Uuid,
    project_id: Option<uuid::Uuid>,
    expected_version: i64,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_memory_proposal_supersede_output(
        &alias,
        proposal_id,
        project_id,
        expected_version,
        request_id,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        print_memory_proposal(&output["proposal"])?;
    }
    Ok(())
}

fn require_lifecycle_protocol(response: &serde_json::Value, operation: &str) -> Result<()> {
    if response.get("protocol").and_then(serde_json::Value::as_u64)
        != Some(REMOTE_PROTOCOL_VERSION as u64)
    {
        return Err(anyhow!("remote {operation} response was invalid"));
    }
    Ok(())
}

fn sanitize_uuid_field(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    operation: &str,
) -> Result<serde_json::Value> {
    let value = object
        .get(field)
        .ok_or_else(|| anyhow!("remote {operation} response was invalid"))?;
    let string = value
        .as_str()
        .ok_or_else(|| anyhow!("remote {operation} response was invalid"))?;
    uuid::Uuid::parse_str(string)
        .map_err(|_| anyhow!("remote {operation} response was invalid"))?;
    Ok(serde_json::Value::String(string.to_string()))
}

fn sanitize_optional_uuid_field(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    operation: &str,
) -> Result<serde_json::Value> {
    let value = object
        .get(field)
        .ok_or_else(|| anyhow!("remote {operation} response was invalid"))?;
    if value.is_null() {
        return Ok(serde_json::Value::Null);
    }
    let string = value
        .as_str()
        .ok_or_else(|| anyhow!("remote {operation} response was invalid"))?;
    uuid::Uuid::parse_str(string)
        .map_err(|_| anyhow!("remote {operation} response was invalid"))?;
    Ok(serde_json::Value::String(string.to_string()))
}

fn sanitize_string_field(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    operation: &str,
) -> Result<serde_json::Value> {
    let value = object
        .get(field)
        .ok_or_else(|| anyhow!("remote {operation} response was invalid"))?;
    if !value.is_string() {
        return Err(anyhow!("remote {operation} response was invalid"));
    }
    Ok(value.clone())
}

fn sanitize_i64_field(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    operation: &str,
) -> Result<serde_json::Value> {
    let value = object
        .get(field)
        .ok_or_else(|| anyhow!("remote {operation} response was invalid"))?;
    if value.as_i64().is_none() {
        return Err(anyhow!("remote {operation} response was invalid"));
    }
    Ok(value.clone())
}

fn sanitized_delivery(
    value: &serde_json::Value,
    expected_project_id: Option<uuid::Uuid>,
    expected_delivery_id: Option<uuid::Uuid>,
) -> Result<serde_json::Value> {
    let operation = "delivery";
    let object = value
        .as_object()
        .ok_or_else(|| anyhow!("remote {operation} response was invalid"))?;
    let id = sanitize_uuid_field(object, "id", operation)?;
    if expected_delivery_id
        .is_some_and(|expected| id.as_str() != Some(expected.to_string().as_str()))
    {
        return Err(anyhow!("remote {operation} response was invalid"));
    }
    let project_id = sanitize_uuid_field(object, "project_id", operation)?;
    if expected_project_id
        .is_some_and(|expected| project_id.as_str() != Some(expected.to_string().as_str()))
    {
        return Err(anyhow!("remote {operation} response was invalid"));
    }
    let status = sanitize_string_field(object, "status", operation)?;
    if !matches!(
        status.as_str(),
        Some("pending" | "accepted" | "ignored" | "running" | "done" | "failed")
    ) {
        return Err(anyhow!("remote {operation} response was invalid"));
    }
    let mut output = serde_json::Map::new();
    output.insert("id".to_string(), id);
    output.insert("project_id".to_string(), project_id);
    output.insert(
        "message_id".to_string(),
        sanitize_uuid_field(object, "message_id", operation)?,
    );
    output.insert(
        "bot_id".to_string(),
        sanitize_optional_uuid_field(object, "bot_id", operation)?,
    );
    output.insert(
        "task_id".to_string(),
        sanitize_optional_uuid_field(object, "task_id", operation)?,
    );
    output.insert(
        "run_id".to_string(),
        sanitize_optional_uuid_field(object, "run_id", operation)?,
    );
    output.insert("status".to_string(), status);
    output.insert(
        "attempt".to_string(),
        sanitize_i64_field(object, "attempt", operation)?,
    );
    output.insert(
        "request_id".to_string(),
        sanitize_uuid_field(object, "request_id", operation)?,
    );
    output.insert(
        "version".to_string(),
        sanitize_i64_field(object, "version", operation)?,
    );
    output.insert(
        "created_at".to_string(),
        sanitize_string_field(object, "created_at", operation)?,
    );
    output.insert(
        "updated_at".to_string(),
        sanitize_string_field(object, "updated_at", operation)?,
    );
    Ok(serde_json::Value::Object(output))
}

fn sanitized_delivery_response(
    response: serde_json::Value,
    expected_project_id: Option<uuid::Uuid>,
    expected_delivery_id: Option<uuid::Uuid>,
) -> Result<serde_json::Value> {
    require_lifecycle_protocol(&response, "delivery")?;
    let delivery = response
        .get("delivery")
        .ok_or_else(|| anyhow!("remote delivery response was invalid"))?;
    Ok(serde_json::json!({
        "protocol": REMOTE_PROTOCOL_VERSION,
        "delivery": sanitized_delivery(delivery, expected_project_id, expected_delivery_id)?,
    }))
}

fn sanitized_delivery_list_response(
    response: serde_json::Value,
    project_id: uuid::Uuid,
) -> Result<serde_json::Value> {
    require_lifecycle_protocol(&response, "delivery list")?;
    let returned_project_id = response
        .get("project_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow!("remote delivery list response was invalid"))?;
    if returned_project_id != project_id.to_string() {
        return Err(anyhow!("remote delivery list response was invalid"));
    }
    let deliveries = response
        .get("deliveries")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| anyhow!("remote delivery list response was invalid"))?
        .iter()
        .map(|delivery| sanitized_delivery(delivery, Some(project_id), None))
        .collect::<Result<Vec<_>>>()?;
    Ok(serde_json::json!({
        "protocol": REMOTE_PROTOCOL_VERSION,
        "project_id": project_id,
        "deliveries": deliveries,
    }))
}

fn print_delivery(delivery: &serde_json::Value) -> Result<()> {
    println!("delivery_id: {}", delivery["id"]);
    println!("project_id: {}", delivery["project_id"]);
    println!("status: {}", delivery["status"]);
    println!("attempt: {}", delivery["attempt"]);
    println!("version: {}", delivery["version"]);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_delivery_list_output(
    alias: &str,
    project_id: uuid::Uuid,
    message_id: Option<uuid::Uuid>,
    task_id: Option<uuid::Uuid>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let response = client
        .list_message_deliveries(project_id, message_id, task_id)
        .await
        .map_err(|_| anyhow!("remote delivery list request failed"))?;
    sanitized_delivery_list_response(response, project_id)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_delivery_create_output(
    alias: &str,
    project_id: uuid::Uuid,
    message_id: uuid::Uuid,
    bot_id: Option<uuid::Uuid>,
    task_id: Option<uuid::Uuid>,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let response = client
        .create_message_delivery(project_id, message_id, bot_id, task_id, request_id)
        .await
        .map_err(|_| anyhow!("remote delivery create request failed"))?;
    sanitized_delivery_response(response, Some(project_id), None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_delivery_transition_output(
    alias: &str,
    delivery_id: uuid::Uuid,
    status: DeliveryStatusArg,
    run_id: Option<uuid::Uuid>,
    expected_version: i64,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let response = client
        .transition_message_delivery(
            delivery_id,
            status.as_str(),
            run_id,
            expected_version,
            request_id,
        )
        .await
        .map_err(|_| anyhow!("remote delivery transition request failed"))?;
    sanitized_delivery_response(response, None, Some(delivery_id))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_delivery_bind_run_output(
    alias: &str,
    delivery_id: uuid::Uuid,
    run_id: uuid::Uuid,
    expected_version: i64,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let response = client
        .bind_delivery_run(delivery_id, run_id, expected_version, request_id)
        .await
        .map_err(|_| anyhow!("remote delivery bind-run request failed"))?;
    sanitized_delivery_response(response, None, Some(delivery_id))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_delivery_attempt_output(
    alias: &str,
    delivery_id: uuid::Uuid,
    expected_version: i64,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let response = client
        .increment_delivery_attempt(delivery_id, expected_version, request_id)
        .await
        .map_err(|_| anyhow!("remote delivery attempt request failed"))?;
    sanitized_delivery_response(response, None, Some(delivery_id))
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_delivery_list(
    alias: String,
    project_id: uuid::Uuid,
    message_id: Option<uuid::Uuid>,
    task_id: Option<uuid::Uuid>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_delivery_list_output(
        &alias, project_id, message_id, task_id, config_dir, data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        let deliveries = output["deliveries"]
            .as_array()
            .ok_or_else(|| anyhow!("remote delivery list response was invalid"))?;
        println!("project_id: {project_id}");
        println!("deliveries: {}", deliveries.len());
        for delivery in deliveries {
            print_delivery(delivery)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_delivery_create(
    alias: String,
    project_id: uuid::Uuid,
    message_id: uuid::Uuid,
    bot_id: Option<uuid::Uuid>,
    task_id: Option<uuid::Uuid>,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_delivery_create_output(
        &alias, project_id, message_id, bot_id, task_id, request_id, config_dir, data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        print_delivery(&output["delivery"])?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_delivery_transition(
    alias: String,
    delivery_id: uuid::Uuid,
    status: DeliveryStatusArg,
    run_id: Option<uuid::Uuid>,
    expected_version: i64,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_delivery_transition_output(
        &alias,
        delivery_id,
        status,
        run_id,
        expected_version,
        request_id,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        print_delivery(&output["delivery"])?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_delivery_bind_run(
    alias: String,
    delivery_id: uuid::Uuid,
    run_id: uuid::Uuid,
    expected_version: i64,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_delivery_bind_run_output(
        &alias,
        delivery_id,
        run_id,
        expected_version,
        request_id,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        print_delivery(&output["delivery"])?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_delivery_attempt(
    alias: String,
    delivery_id: uuid::Uuid,
    expected_version: i64,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_delivery_attempt_output(
        &alias,
        delivery_id,
        expected_version,
        request_id,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        print_delivery(&output["delivery"])?;
    }
    Ok(())
}

fn sanitized_decision(
    value: &serde_json::Value,
    expected_project_id: Option<uuid::Uuid>,
    expected_decision_id: Option<uuid::Uuid>,
) -> Result<serde_json::Value> {
    let operation = "decision";
    let object = value
        .as_object()
        .ok_or_else(|| anyhow!("remote {operation} response was invalid"))?;
    let id = sanitize_uuid_field(object, "id", operation)?;
    if expected_decision_id
        .is_some_and(|expected| id.as_str() != Some(expected.to_string().as_str()))
    {
        return Err(anyhow!("remote {operation} response was invalid"));
    }
    let project_id = sanitize_uuid_field(object, "project_id", operation)?;
    if expected_project_id
        .is_some_and(|expected| project_id.as_str() != Some(expected.to_string().as_str()))
    {
        return Err(anyhow!("remote {operation} response was invalid"));
    }
    let status = sanitize_string_field(object, "status", operation)?;
    if !matches!(
        status.as_str(),
        Some("pending" | "answered" | "expired" | "cancelled")
    ) {
        return Err(anyhow!("remote {operation} response was invalid"));
    }
    let mut output = serde_json::Map::new();
    output.insert("id".to_string(), id);
    output.insert("project_id".to_string(), project_id);
    output.insert("status".to_string(), status);
    output.insert(
        "request_id".to_string(),
        sanitize_uuid_field(object, "request_id", operation)?,
    );
    output.insert(
        "version".to_string(),
        sanitize_i64_field(object, "version", operation)?,
    );
    output.insert(
        "created_at".to_string(),
        sanitize_string_field(object, "created_at", operation)?,
    );
    output.insert(
        "updated_at".to_string(),
        sanitize_string_field(object, "updated_at", operation)?,
    );
    Ok(serde_json::Value::Object(output))
}

fn sanitized_decision_response(
    response: serde_json::Value,
    expected_project_id: Option<uuid::Uuid>,
    expected_decision_id: Option<uuid::Uuid>,
) -> Result<serde_json::Value> {
    require_lifecycle_protocol(&response, "decision")?;
    let decision = response
        .get("decision")
        .ok_or_else(|| anyhow!("remote decision response was invalid"))?;
    Ok(serde_json::json!({
        "protocol": REMOTE_PROTOCOL_VERSION,
        "decision": sanitized_decision(decision, expected_project_id, expected_decision_id)?,
    }))
}

fn sanitized_decision_list_response(
    response: serde_json::Value,
    project_id: uuid::Uuid,
) -> Result<serde_json::Value> {
    require_lifecycle_protocol(&response, "decision list")?;
    let returned_project_id = response
        .get("project_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow!("remote decision list response was invalid"))?;
    if returned_project_id != project_id.to_string() {
        return Err(anyhow!("remote decision list response was invalid"));
    }
    let decisions = response
        .get("decisions")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| anyhow!("remote decision list response was invalid"))?
        .iter()
        .map(|decision| sanitized_decision(decision, Some(project_id), None))
        .collect::<Result<Vec<_>>>()?;
    Ok(serde_json::json!({
        "protocol": REMOTE_PROTOCOL_VERSION,
        "project_id": project_id,
        "decisions": decisions,
    }))
}

fn print_decision(decision: &serde_json::Value) -> Result<()> {
    println!("decision_id: {}", decision["id"]);
    println!("project_id: {}", decision["project_id"]);
    println!("status: {}", decision["status"]);
    println!("version: {}", decision["version"]);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_decision_list_output(
    alias: &str,
    project_id: uuid::Uuid,
    task_id: Option<uuid::Uuid>,
    bot_id: Option<uuid::Uuid>,
    status: Option<DecisionStatusArg>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let response = client
        .list_human_decisions(
            project_id,
            task_id,
            bot_id,
            status.map(DecisionStatusArg::as_str),
        )
        .await
        .map_err(|_| anyhow!("remote decision list request failed"))?;
    sanitized_decision_list_response(response, project_id)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_decision_create_output(
    alias: &str,
    project_id: uuid::Uuid,
    question: String,
    options: Vec<String>,
    default_option: Option<String>,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    if question.trim().is_empty() {
        return Err(anyhow!("decision question is required"));
    }
    if options.is_empty() || options.iter().any(|option| option.trim().is_empty()) {
        return Err(anyhow!("decision options are required"));
    }
    if default_option
        .as_deref()
        .is_some_and(|default| !options.iter().any(|option| option == default))
    {
        return Err(anyhow!(
            "decision default option must be one of the options"
        ));
    }
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let response = client
        .create_human_decision(
            project_id,
            &question,
            &options,
            default_option.as_deref(),
            request_id,
        )
        .await
        .map_err(|_| anyhow!("remote decision create request failed"))?;
    sanitized_decision_response(response, Some(project_id), None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_decision_answer_output(
    alias: &str,
    decision_id: uuid::Uuid,
    answer: String,
    expected_version: i64,
    actor_id: uuid::Uuid,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    if answer.trim().is_empty() {
        return Err(anyhow!("decision answer is required"));
    }
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let response = client
        .answer_human_decision(decision_id, &answer, expected_version, actor_id, request_id)
        .await
        .map_err(|_| anyhow!("remote decision answer request failed"))?;
    sanitized_decision_response(response, None, Some(decision_id))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_decision_cancel_output(
    alias: &str,
    decision_id: uuid::Uuid,
    expected_version: i64,
    actor_id: uuid::Uuid,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let response = client
        .cancel_human_decision(decision_id, expected_version, actor_id, request_id)
        .await
        .map_err(|_| anyhow!("remote decision cancel request failed"))?;
    sanitized_decision_response(response, None, Some(decision_id))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn remote_decision_expire_output(
    alias: &str,
    decision_id: uuid::Uuid,
    expected_version: i64,
    actor_id: uuid::Uuid,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
) -> Result<serde_json::Value> {
    let client = remote_client_for_alias(alias, config_dir, data_dir, false)?;
    let response = client
        .expire_human_decision(decision_id, expected_version, actor_id, request_id)
        .await
        .map_err(|_| anyhow!("remote decision expire request failed"))?;
    sanitized_decision_response(response, None, Some(decision_id))
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_decision_list(
    alias: String,
    project_id: uuid::Uuid,
    task_id: Option<uuid::Uuid>,
    bot_id: Option<uuid::Uuid>,
    status: Option<DecisionStatusArg>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_decision_list_output(
        &alias, project_id, task_id, bot_id, status, config_dir, data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        let decisions = output["decisions"]
            .as_array()
            .ok_or_else(|| anyhow!("remote decision list response was invalid"))?;
        println!("project_id: {project_id}");
        println!("decisions: {}", decisions.len());
        for decision in decisions {
            print_decision(decision)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_decision_create(
    alias: String,
    project_id: uuid::Uuid,
    question: String,
    options: Vec<String>,
    default_option: Option<String>,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_decision_create_output(
        &alias,
        project_id,
        question,
        options,
        default_option,
        request_id,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        print_decision(&output["decision"])?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_decision_answer(
    alias: String,
    decision_id: uuid::Uuid,
    answer: String,
    expected_version: i64,
    actor_id: uuid::Uuid,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_decision_answer_output(
        &alias,
        decision_id,
        answer,
        expected_version,
        actor_id,
        request_id,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        print_decision(&output["decision"])?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_decision_cancel(
    alias: String,
    decision_id: uuid::Uuid,
    expected_version: i64,
    actor_id: uuid::Uuid,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_decision_cancel_output(
        &alias,
        decision_id,
        expected_version,
        actor_id,
        request_id,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        print_decision(&output["decision"])?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_decision_expire(
    alias: String,
    decision_id: uuid::Uuid,
    expected_version: i64,
    actor_id: uuid::Uuid,
    request_id: uuid::Uuid,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let output = remote_decision_expire_output(
        &alias,
        decision_id,
        expected_version,
        actor_id,
        request_id,
        config_dir,
        data_dir,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        print_decision(&output["decision"])?;
    }
    Ok(())
}

fn format_json_list(value: &serde_json::Value) -> String {
    value
        .as_array()
        .map(|values| {
            values
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "-".to_string())
}

fn host_to_json(entry: &HostEntry) -> serde_json::Value {
    let mut output = serde_json::Map::new();
    output.insert("name".into(), serde_json::Value::String(entry.name.clone()));
    output.insert("url".into(), serde_json::Value::String(entry.url.clone()));
    if let Some(host_id) = &entry.host_id {
        output.insert("host_id".into(), serde_json::Value::String(host_id.clone()));
    }
    if !entry.default_labels.is_empty() {
        output.insert(
            "default_labels".into(),
            serde_json::Value::Array(
                entry
                    .default_labels
                    .iter()
                    .cloned()
                    .map(serde_json::Value::String)
                    .collect(),
            ),
        );
    }
    if let Some(credential_ref) = &entry.credential_ref {
        output.insert(
            "credential_ref".into(),
            serde_json::Value::String(credential_ref.clone()),
        );
    }
    serde_json::Value::Object(output)
}

pub async fn dispatch(command: crate::cli::Command) -> Result<()> {
    match command {
        crate::cli::Command::Serve { bind, data_dir } => run_serve(bind, data_dir).await,
        crate::cli::Command::Mcp {
            project_id,
            role,
            bot_id,
            scope,
            data_dir,
        } => run_mcp(project_id, role, bot_id, scope, data_dir),
        crate::cli::Command::McpConfig {
            project_id,
            role,
            bot_id,
            scope,
            format,
        } => run_mcp_config(project_id, role, bot_id, scope, format),
        crate::cli::Command::Probe { json, skip_version } => run_probe(json, skip_version),
        crate::cli::Command::Doctor {
            data_dir,
            config_dir,
            skip_version,
            json,
        } => doctor::run(data_dir, config_dir, skip_version, json),
        crate::cli::Command::Config {
            command: ConfigCommand::Validate { project_root, json },
        } => run_validate(project_root, json),
        crate::cli::Command::Config {
            command:
                ConfigCommand::Import {
                    project_root,
                    project_id,
                    data_dir,
                    overwrite,
                    json,
                },
        } => run_config_import(project_root, project_id, data_dir, overwrite, json),
        crate::cli::Command::Config {
            command:
                ConfigCommand::Export {
                    project_root,
                    project_id,
                    data_dir,
                    force,
                    json,
                },
        } => run_config_export(project_root, project_id, data_dir, force, json),
        crate::cli::Command::Status { url, json } => run_status(url, json).await,
        crate::cli::Command::RunJournal {
            data_dir,
            project,
            task,
            run,
            bot,
            limit,
            json,
        } => run_run_journal(data_dir, project, task, run, bot, limit, json),
        crate::cli::Command::Hosts {
            config_dir,
            command,
        } => match command {
            HostsCommand::List {
                json,
                config_dir: nested_config_dir,
            } => run_hosts_list(nested_config_dir.or(config_dir), json),
            HostsCommand::Add {
                name,
                url,
                host_id,
                default_labels,
                credential_ref,
                config_dir: nested_config_dir,
            } => run_hosts_add(
                nested_config_dir.or(config_dir),
                name,
                url,
                host_id,
                default_labels,
                credential_ref,
            ),
            HostsCommand::Remove {
                alias,
                config_dir: nested_config_dir,
            } => run_hosts_remove(nested_config_dir.or(config_dir), alias),
        },
        crate::cli::Command::Secrets { data_dir, command } => match command {
            SecretsCommand::List {
                json,
                data_dir: nested_data_dir,
            } => run_secrets_list(nested_data_dir.or(data_dir), json),
            SecretsCommand::Set {
                name,
                from_stdin,
                data_dir: nested_data_dir,
            } => run_secrets_set(nested_data_dir.or(data_dir), name, from_stdin),
            SecretsCommand::Delete {
                name,
                data_dir: nested_data_dir,
            } => run_secrets_delete(nested_data_dir.or(data_dir), name),
        },
        crate::cli::Command::Pair { command } => match command {
            PairCommand::Create {
                client_name,
                url,
                scope,
                json,
            } => run_pair_create(client_name, url, scope, json).await,
            PairCommand::Exchange {
                invitation_url,
                name,
                client_name,
                scope,
                credential_ref,
                config_dir,
                data_dir,
                json,
            } => {
                run_pair_exchange(
                    invitation_url,
                    name,
                    client_name,
                    scope,
                    credential_ref,
                    config_dir,
                    data_dir,
                    json,
                )
                .await
            }
        },
        crate::cli::Command::Remote { command } => match command {
            RemoteCommand::Probe {
                host_alias,
                skip_version,
                config_dir,
                data_dir,
                json,
            } => run_remote_probe(host_alias, skip_version, config_dir, data_dir, json).await,
            RemoteCommand::Connect {
                host_alias,
                after,
                config_dir,
                data_dir,
                json,
            } => run_remote_connect(host_alias, after, config_dir, data_dir, json).await,
            RemoteCommand::Projects {
                host_alias,
                config_dir,
                data_dir,
                json,
            } => run_remote_projects(host_alias, config_dir, data_dir, json).await,
            RemoteCommand::Schedule {
                host_alias,
                project_id,
                coordinator_bot_id,
                config_dir,
                data_dir,
                json,
            } => {
                run_remote_schedule(
                    host_alias,
                    project_id,
                    coordinator_bot_id,
                    config_dir,
                    data_dir,
                    json,
                )
                .await
            }
            RemoteCommand::ProjectPolicy {
                host_alias,
                project_id,
                policy,
                expected_version,
                config_dir,
                data_dir,
                json,
            } => {
                run_remote_project_policy(
                    host_alias,
                    project_id,
                    policy,
                    expected_version,
                    config_dir,
                    data_dir,
                    json,
                )
                .await
            }
            RemoteCommand::TaskPolicy {
                host_alias,
                task_id,
                expected_version,
                policy,
                clear,
                config_dir,
                data_dir,
                json,
            } => {
                run_remote_task_policy(
                    host_alias,
                    task_id,
                    expected_version,
                    policy,
                    clear,
                    config_dir,
                    data_dir,
                    json,
                )
                .await
            }
            RemoteCommand::ScheduleProvision {
                host_alias,
                project_id,
                coordinator_bot_id,
                base_branch,
                no_worktree,
                config_dir,
                data_dir,
                json,
            } => {
                run_remote_schedule_provision(
                    host_alias,
                    project_id,
                    coordinator_bot_id,
                    base_branch,
                    no_worktree,
                    config_dir,
                    data_dir,
                    json,
                )
                .await
            }
            RemoteCommand::BotSoul {
                host_alias,
                bot_id,
                set_file,
                expected_version,
                config_dir,
                data_dir,
                json,
            } => {
                run_remote_bot_soul(
                    host_alias,
                    bot_id,
                    set_file,
                    expected_version,
                    config_dir,
                    data_dir,
                    json,
                )
                .await
            }
            RemoteCommand::BotMemory {
                host_alias,
                bot_id,
                append_fact,
                expected_version,
                search,
                limit,
                config_dir,
                data_dir,
                json,
            } => {
                run_remote_bot_memory(
                    host_alias,
                    bot_id,
                    append_fact,
                    expected_version,
                    search,
                    limit,
                    config_dir,
                    data_dir,
                    json,
                )
                .await
            }
            RemoteCommand::WorktreeDiff {
                host_alias,
                worktree_id,
                config_dir,
                data_dir,
                json,
            } => {
                run_remote_worktree_diff(host_alias, worktree_id, config_dir, data_dir, json).await
            }
            RemoteCommand::McpConfig {
                host_alias,
                run_id,
                config_dir,
                data_dir,
                json,
            } => run_remote_mcp_config(host_alias, run_id, config_dir, data_dir, json).await,
            RemoteCommand::TaskRetry {
                host_alias,
                task_id,
                expected_version,
                config_dir,
                data_dir,
                json,
            } => {
                run_remote_task_retry(
                    host_alias,
                    task_id,
                    expected_version,
                    config_dir,
                    data_dir,
                    json,
                )
                .await
            }
            RemoteCommand::WorktreeRoot {
                host_alias,
                project_id,
                expected_version,
                path,
                clear,
                config_dir,
                data_dir,
                json,
            } => {
                run_remote_worktree_root(
                    host_alias,
                    project_id,
                    expected_version,
                    path,
                    clear,
                    config_dir,
                    data_dir,
                    json,
                )
                .await
            }
            RemoteCommand::Outbox {
                host_alias,
                status,
                limit,
                config_dir,
                data_dir,
                json,
            } => run_remote_outbox(host_alias, status, limit, config_dir, data_dir, json).await,
            RemoteCommand::Delivery { command } => match command {
                RemoteDeliveryCommand::List {
                    host_alias,
                    project_id,
                    message_id,
                    task_id,
                    config_dir,
                    data_dir,
                    json,
                } => {
                    run_remote_delivery_list(
                        host_alias, project_id, message_id, task_id, config_dir, data_dir, json,
                    )
                    .await
                }
                RemoteDeliveryCommand::Create {
                    host_alias,
                    project_id,
                    message_id,
                    bot_id,
                    task_id,
                    request_id,
                    config_dir,
                    data_dir,
                    json,
                } => {
                    run_remote_delivery_create(
                        host_alias, project_id, message_id, bot_id, task_id, request_id,
                        config_dir, data_dir, json,
                    )
                    .await
                }
                RemoteDeliveryCommand::Transition {
                    host_alias,
                    delivery_id,
                    status,
                    run_id,
                    expected_version,
                    request_id,
                    config_dir,
                    data_dir,
                    json,
                } => {
                    run_remote_delivery_transition(
                        host_alias,
                        delivery_id,
                        status,
                        run_id,
                        expected_version,
                        request_id,
                        config_dir,
                        data_dir,
                        json,
                    )
                    .await
                }
                RemoteDeliveryCommand::BindRun {
                    host_alias,
                    delivery_id,
                    run_id,
                    expected_version,
                    request_id,
                    config_dir,
                    data_dir,
                    json,
                } => {
                    run_remote_delivery_bind_run(
                        host_alias,
                        delivery_id,
                        run_id,
                        expected_version,
                        request_id,
                        config_dir,
                        data_dir,
                        json,
                    )
                    .await
                }
                RemoteDeliveryCommand::Attempt {
                    host_alias,
                    delivery_id,
                    expected_version,
                    request_id,
                    config_dir,
                    data_dir,
                    json,
                } => {
                    run_remote_delivery_attempt(
                        host_alias,
                        delivery_id,
                        expected_version,
                        request_id,
                        config_dir,
                        data_dir,
                        json,
                    )
                    .await
                }
            },
            RemoteCommand::Decision { command } => match command {
                RemoteDecisionCommand::List {
                    host_alias,
                    project_id,
                    task_id,
                    bot_id,
                    status,
                    config_dir,
                    data_dir,
                    json,
                } => {
                    run_remote_decision_list(
                        host_alias, project_id, task_id, bot_id, status, config_dir, data_dir, json,
                    )
                    .await
                }
                RemoteDecisionCommand::Create {
                    host_alias,
                    project_id,
                    question,
                    options,
                    default_option,
                    request_id,
                    config_dir,
                    data_dir,
                    json,
                } => {
                    run_remote_decision_create(
                        host_alias,
                        project_id,
                        question,
                        options,
                        default_option,
                        request_id,
                        config_dir,
                        data_dir,
                        json,
                    )
                    .await
                }
                RemoteDecisionCommand::Answer {
                    host_alias,
                    decision_id,
                    answer,
                    actor_id,
                    expected_version,
                    request_id,
                    config_dir,
                    data_dir,
                    json,
                } => {
                    run_remote_decision_answer(
                        host_alias,
                        decision_id,
                        answer,
                        expected_version,
                        actor_id,
                        request_id,
                        config_dir,
                        data_dir,
                        json,
                    )
                    .await
                }
                RemoteDecisionCommand::Cancel {
                    host_alias,
                    decision_id,
                    actor_id,
                    expected_version,
                    request_id,
                    config_dir,
                    data_dir,
                    json,
                } => {
                    run_remote_decision_cancel(
                        host_alias,
                        decision_id,
                        expected_version,
                        actor_id,
                        request_id,
                        config_dir,
                        data_dir,
                        json,
                    )
                    .await
                }
                RemoteDecisionCommand::Expire {
                    host_alias,
                    decision_id,
                    actor_id,
                    expected_version,
                    request_id,
                    config_dir,
                    data_dir,
                    json,
                } => {
                    run_remote_decision_expire(
                        host_alias,
                        decision_id,
                        expected_version,
                        actor_id,
                        request_id,
                        config_dir,
                        data_dir,
                        json,
                    )
                    .await
                }
            },
            RemoteCommand::MemoryProposal { command } => match command {
                RemoteMemoryProposalCommand::List {
                    host_alias,
                    project_id,
                    bot_id,
                    task_id,
                    run_id,
                    config_dir,
                    data_dir,
                    json,
                } => {
                    run_remote_memory_proposal_list(
                        host_alias, project_id, bot_id, task_id, run_id, config_dir, data_dir, json,
                    )
                    .await
                }
                RemoteMemoryProposalCommand::Create {
                    host_alias,
                    project_id,
                    bot_id,
                    task_id,
                    run_id,
                    summary,
                    content,
                    source_start,
                    source_end,
                    source_marker,
                    request_id,
                    config_dir,
                    data_dir,
                    json,
                } => {
                    run_remote_memory_proposal_create(
                        host_alias,
                        project_id,
                        bot_id,
                        task_id,
                        run_id,
                        summary,
                        content,
                        source_start,
                        source_end,
                        source_marker,
                        request_id,
                        config_dir,
                        data_dir,
                        json,
                    )
                    .await
                }
                RemoteMemoryProposalCommand::Show {
                    host_alias,
                    proposal_id,
                    project_id,
                    config_dir,
                    data_dir,
                    json,
                } => {
                    run_remote_memory_proposal_show(
                        host_alias,
                        proposal_id,
                        project_id,
                        config_dir,
                        data_dir,
                        json,
                    )
                    .await
                }
                RemoteMemoryProposalCommand::Accept {
                    host_alias,
                    proposal_id,
                    project_id,
                    expected_version,
                    request_id,
                    config_dir,
                    data_dir,
                    json,
                } => {
                    run_remote_memory_proposal_accept(
                        host_alias,
                        proposal_id,
                        project_id,
                        expected_version,
                        request_id,
                        config_dir,
                        data_dir,
                        json,
                    )
                    .await
                }
                RemoteMemoryProposalCommand::Reject {
                    host_alias,
                    proposal_id,
                    project_id,
                    expected_version,
                    request_id,
                    config_dir,
                    data_dir,
                    json,
                } => {
                    run_remote_memory_proposal_reject(
                        host_alias,
                        proposal_id,
                        project_id,
                        expected_version,
                        request_id,
                        config_dir,
                        data_dir,
                        json,
                    )
                    .await
                }
                RemoteMemoryProposalCommand::Supersede {
                    host_alias,
                    proposal_id,
                    project_id,
                    expected_version,
                    request_id,
                    config_dir,
                    data_dir,
                    json,
                } => {
                    run_remote_memory_proposal_supersede(
                        host_alias,
                        proposal_id,
                        project_id,
                        expected_version,
                        request_id,
                        config_dir,
                        data_dir,
                        json,
                    )
                    .await
                }
            },
        },
    }
}
