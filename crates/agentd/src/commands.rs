use crate::{
    cli::{ConfigCommand, HostsCommand, McpRole, SecretsCommand},
    config_sync::{self, SyncSummary},
    host_config::{HostEntry, HostStore},
    paths, project_config,
    secrets::SecretStore,
};
use agentd_domain::ProjectId;
use agentd_orchestration::{ProjectToolExecutor, ToolActorContext, ToolActorRole};
use agentd_storage::Database;
use anyhow::{anyhow, Result};
use std::{io::Read, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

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
        crate::cli::Command::Probe { json, skip_version } => run_probe(json, skip_version),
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
    }
}
