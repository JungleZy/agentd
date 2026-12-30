use super::{cli::Cli, project_config::load_project};
use clap::Parser;
use std::{fs, path::PathBuf};
fn temp() -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "agentd-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn loads_config_and_optional_bots() {
    let p = temp();
    fs::create_dir_all(p.join(".agentd/bots/dev")).unwrap();
    fs::write(
        p.join(".agentd/project.toml"),
        "description = \"fix #123\"\nactive = true\nitems = [\"a\"]\n[merge]\ndefault = \"squash\"",
    )
    .unwrap();
    fs::write(p.join(".agentd/bots/dev/role.md"), "developer").unwrap();
    fs::write(p.join(".agentd/bots/dev/memory.md"), "memory").unwrap();
    let c = load_project(&p).unwrap();
    assert_eq!(c.values.len(), 4);
    assert!(c.bots[0].memory_markdown.is_some());
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn bots_directory_is_optional() {
    let p = temp();
    fs::create_dir_all(p.join(".agentd")).unwrap();
    fs::write(p.join(".agentd/project.toml"), "name = \"x\"").unwrap();
    assert!(load_project(&p).unwrap().bots.is_empty());
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn rejects_bad_syntax_sensitive_and_missing_role() {
    let p = temp();
    fs::create_dir_all(p.join(".agentd/bots/x")).unwrap();
    fs::write(p.join(".agentd/project.toml"), "token = \"DO_NOT_LEAK\"").unwrap();
    let e = load_project(&p).unwrap_err();
    assert!(!e.contains("DO_NOT_LEAK"));
    fs::write(p.join(".agentd/project.toml"), "\" = \"x\"").unwrap();
    assert!(load_project(&p).is_err());
    fs::write(p.join(".agentd/project.toml"), "name = \"").unwrap();
    assert!(load_project(&p).is_err());
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn rejects_empty_role() {
    let p = temp();
    fs::create_dir_all(p.join(".agentd/bots/x")).unwrap();
    fs::write(p.join(".agentd/project.toml"), "name = \"x\"").unwrap();
    assert!(load_project(&p).is_err());
    fs::remove_dir_all(p).unwrap();
}
#[cfg(unix)]
#[test]
fn rejects_symlink() {
    use std::os::unix::fs::symlink;
    let p = temp();
    fs::create_dir_all(p.join(".agentd")).unwrap();
    fs::write(p.join(".agentd/project.toml"), "name = \"x\"").unwrap();
    symlink("/tmp", p.join(".agentd/bots")).unwrap();
    assert!(load_project(&p).is_err());
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn cli_parses_commands() {
    assert!(Cli::try_parse_from(["agentd", "serve"]).is_ok());
    assert!(Cli::try_parse_from(["agentd", "probe", "--json"]).is_ok());
    assert!(Cli::try_parse_from(["agentd", "config", "validate", ".", "--json"]).is_ok());
    assert!(Cli::try_parse_from(["agentd", "status", "--url", "http://127.0.0.1:1"]).is_ok());
}
