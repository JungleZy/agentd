use super::{
    cli::Cli,
    host_config::{HostEntry, HostStore},
    project_config::load_project,
    secrets::SecretStore,
};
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
    assert!(Cli::try_parse_from(["agentd", "hosts", "list", "--json"]).is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "hosts",
        "list",
        "--config-dir",
        "/tmp/agentd-config"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "hosts",
        "add",
        "--name",
        "local",
        "--url",
        "https://localhost:8732",
        "--host-id",
        "host-1",
        "--label",
        "dev",
        "--credential-ref",
        "local-token",
        "--config-dir",
        "/tmp/agentd-config"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "hosts",
        "remove",
        "local",
        "--config-dir",
        "/tmp/agentd-config"
    ])
    .is_ok());
    assert!(Cli::try_parse_from(["agentd", "secrets", "list", "--json"]).is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "secrets",
        "set",
        "local-token",
        "--from-stdin",
        "--data-dir",
        "/tmp/agentd-state"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "agentd",
        "secrets",
        "delete",
        "local-token",
        "--data-dir",
        "/tmp/agentd-state"
    ])
    .is_ok());
}

#[test]
fn hosts_store_add_list_remove_and_rejects_duplicates() {
    let p = temp();
    let store = HostStore::new(&p);
    let entry = HostEntry {
        name: "local".into(),
        url: "https://127.0.0.1:8732".into(),
        host_id: Some("host-1".into()),
        default_labels: vec!["dev".into(), "local".into()],
        credential_ref: Some("local-token".into()),
    };
    store.add(entry.clone()).unwrap();
    assert_eq!(store.list().unwrap(), vec![entry.clone()]);
    let duplicate = store.add(entry);
    assert!(duplicate.is_err());
    assert!(store.remove("local").is_ok());
    assert!(store.list().unwrap().is_empty());
    assert!(store.remove("local").is_err());
    fs::remove_dir_all(p).unwrap();
}

#[test]
fn hosts_store_rejects_invalid_values_and_sensitive_fields() {
    let p = temp();
    let store = HostStore::new(&p);
    assert!(store
        .add(HostEntry {
            name: "../escape".into(),
            url: "https://example.test".into(),
            host_id: None,
            default_labels: Vec::new(),
            credential_ref: None,
        })
        .is_err());
    assert!(store
        .add(HostEntry {
            name: "ftp".into(),
            url: "ftp://example.test".into(),
            host_id: None,
            default_labels: Vec::new(),
            credential_ref: None,
        })
        .is_err());
    fs::create_dir_all(&p).unwrap();
    fs::write(
        p.join("hosts.toml"),
        "[[hosts]]\nname = \"local\"\nurl = \"https://example.test\"\ntoken = \"DO_NOT_LEAK\"\n",
    )
    .unwrap();
    let error = store.list().unwrap_err().to_string();
    assert!(!error.contains("DO_NOT_LEAK"));
    fs::remove_dir_all(p).unwrap();
}

#[test]
fn secret_store_round_trip_and_safe_listing() {
    let p = temp();
    let store = SecretStore::new(&p);
    store.set("api_key", "TOPSECRET").unwrap();
    assert_eq!(store.read("api_key").unwrap(), "TOPSECRET");
    assert_eq!(store.list().unwrap(), vec!["api_key".to_string()]);
    assert!(!format!("{store:?}").contains("TOPSECRET"));
    assert!(store.delete("api_key").is_ok());
    assert!(store.list().unwrap().is_empty());
    fs::remove_dir_all(p).unwrap();
}

#[test]
fn secret_store_rejects_traversal_and_symlinks_without_leaking_values() {
    let p = temp();
    let store = SecretStore::new(&p);
    for invalid in ["", ".", "..", "a/../b", "a\\b", "a..b", "bad name"] {
        assert!(store.set(invalid, "TOPSECRET").is_err());
    }
    store.set("safe", "TOPSECRET").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(p.join("secrets/safe"), p.join("secrets/link")).unwrap();
        let error = store.list().unwrap_err().to_string();
        assert!(!error.contains("TOPSECRET"));
    }
    fs::remove_dir_all(p).unwrap();
}

#[cfg(unix)]
#[test]
fn secret_store_rejects_overly_broad_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let p = temp();
    let store = SecretStore::new(&p);
    store.set("safe", "TOPSECRET").unwrap();
    fs::set_permissions(p.join("secrets/safe"), fs::Permissions::from_mode(0o644)).unwrap();
    let error = store.list().unwrap_err().to_string();
    assert!(error.contains("permissions"));
    assert!(!error.contains("TOPSECRET"));
    fs::set_permissions(p.join("secrets/safe"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(p.join("secrets"), fs::Permissions::from_mode(0o755)).unwrap();
    let error = store.list().unwrap_err().to_string();
    assert!(error.contains("permissions"));
    assert!(!error.contains("TOPSECRET"));
    fs::remove_dir_all(p).unwrap();
}
