use crate::{cli::ConfigCommand, project_config};
use anyhow::{anyhow, Result};
use std::{net::SocketAddr, path::PathBuf, time::Duration};

pub async fn run_serve(bind: SocketAddr, data_dir: Option<PathBuf>) -> Result<()> {
    crate::runtime::serve_command(bind, data_dir).await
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
    let bots:Vec<_>=c.bots.iter().map(|b|serde_json::json!({"role":b.role,"has_memory":b.memory_markdown.is_some(),"role_length":b.role_markdown.len()})).collect();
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
            println!("  {} (memory: {})", b.role, b.memory_markdown.is_some());
        }
    }
    Ok(())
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
pub async fn dispatch(command: crate::cli::Command) -> Result<()> {
    match command {
        crate::cli::Command::Serve { bind, data_dir } => run_serve(bind, data_dir).await,
        crate::cli::Command::Probe { json, skip_version } => run_probe(json, skip_version),
        crate::cli::Command::Config {
            command: ConfigCommand::Validate { project_root, json },
        } => run_validate(project_root, json),
        crate::cli::Command::Status { url, json } => run_status(url, json).await,
    }
}
