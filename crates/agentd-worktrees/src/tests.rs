use super::*;

use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::time::Duration;
use uuid::Uuid;

#[cfg(unix)]
#[tokio::test]
async fn git_timeout_is_bounded_and_classified_without_stderr() {
    let error = crate::manager::run_command_for_test(
        "sh",
        &["-c", "printf 'token=do-not-leak' >&2; sleep 30"],
        Duration::from_millis(50),
    )
    .await
    .expect_err("the command must time out");
    assert!(matches!(
        error,
        WorktreeError::GitCommandTimedOut { ref operation }
            if operation == "test Git command"
    ));
    assert!(!error.to_string().contains("do-not-leak"));
}

#[cfg(windows)]
#[tokio::test]
async fn git_timeout_is_bounded_and_classified_without_stderr() {
    let error = crate::manager::run_command_for_test(
        "cmd",
        &[
            "/C",
            "echo token=do-not-leak 1>&2 & ping -n 30 127.0.0.1 > NUL",
        ],
        Duration::from_millis(50),
    )
    .await
    .expect_err("the command must time out");
    assert!(matches!(
        error,
        WorktreeError::GitCommandTimedOut { ref operation }
            if operation == "test Git command"
    ));
    assert!(!error.to_string().contains("do-not-leak"));
}

#[cfg(unix)]
#[tokio::test]
async fn git_terminal_prompt_is_disabled() {
    crate::manager::run_command_for_test(
        "sh",
        &["-c", "test \"$GIT_TERMINAL_PROMPT\" = 0"],
        Duration::from_secs(1),
    )
    .await
    .expect("Git subprocesses must disable terminal prompts");
}

#[cfg(unix)]
#[tokio::test]
async fn git_signal_failure_is_classified_as_cancelled() {
    let error = crate::manager::run_command_for_test(
        "sh",
        &["-c", "kill -TERM $$"],
        Duration::from_secs(1),
    )
    .await
    .expect_err("the command must be terminated by SIGTERM");
    assert!(matches!(
        error,
        WorktreeError::GitCommandCancelled { ref operation }
            if operation == "test Git command"
    ));
}

#[cfg(windows)]
#[tokio::test]
async fn git_terminal_prompt_is_disabled() {
    crate::manager::run_command_for_test(
        "cmd",
        &[
            "/C",
            "if \"%GIT_TERMINAL_PROMPT%\"==\"0\" (exit /B 0) else (exit /B 1)",
        ],
        Duration::from_secs(1),
    )
    .await
    .expect("Git subprocesses must disable terminal prompts");
}

fn canonical_test_root(path: &Path) -> PathBuf {
    let path = std::fs::canonicalize(path).expect("root canonicalizes");
    #[cfg(windows)]
    {
        let value = path.to_string_lossy();
        if let Some(rest) = value.strip_prefix("\\\\?\\UNC\\") {
            return PathBuf::from(format!("\\\\{rest}"));
        }
        if let Some(rest) = value.strip_prefix("\\\\?\\") {
            return PathBuf::from(rest);
        }
    }
    path
}

fn initialize_path_identity_repository(prefix: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("agentd-{prefix}-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("root creates");
    let run = |args: &[&str]| {
        StdCommand::new("git")
            .args(["-C", root.to_str().expect("utf8 path")])
            .args(args)
            .output()
            .expect("git runs")
    };
    assert!(run(&["init", "-b", "main"]).status.success());
    assert!(run(&["config", "user.name", "Test"]).status.success());
    assert!(run(&["config", "user.email", "test@example.com"])
        .status
        .success());
    std::fs::write(root.join("README.md"), "hello\n").expect("README writes");
    assert!(run(&["add", "."]).status.success());
    assert!(run(&["commit", "-m", "initial"]).status.success());
    root
}

#[test]
fn protects_default_integration_branches() {
    assert!(is_protected_branch("main"));
    assert!(is_protected_branch("MASTER"));
    assert!(is_protected_branch(" trunk "));
    assert!(!is_protected_branch("develop"));
    assert!(!is_protected_branch("agentd/task"));
}

#[test]
fn supports_injected_operation_timeouts() {
    let timeout = Duration::from_millis(17);
    let manager = GitWorktreeManager::with_timeout(timeout);
    assert_eq!(manager.timeouts(), GitWorktreeTimeouts::all(timeout));

    let defaults = GitWorktreeManager::default_timeouts();
    assert_eq!(defaults.status, DEFAULT_GIT_STATUS_TIMEOUT);
    assert_eq!(defaults.diff, DEFAULT_GIT_DIFF_TIMEOUT);
    assert_eq!(defaults.create, DEFAULT_GIT_WORKTREE_CREATE_TIMEOUT);
    assert_eq!(defaults.remove, DEFAULT_GIT_WORKTREE_REMOVE_TIMEOUT);
    assert_eq!(defaults.merge, DEFAULT_GIT_MERGE_TIMEOUT);
    assert_eq!(defaults.push, DEFAULT_GIT_PUSH_TIMEOUT);
}

#[tokio::test]
async fn creates_reports_and_removes_worktree() {
    let root = std::env::temp_dir().join(format!("agentd-git-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("root creates");
    let run = |args: &[&str]| {
        StdCommand::new("git")
            .args(["-C", root.to_str().expect("utf8 path")])
            .args(args)
            .output()
            .expect("git runs")
    };
    assert!(run(&["init", "-b", "main"]).status.success());
    std::fs::write(root.join("README.md"), "hello").expect("file writes");
    assert!(run(&["add", "."]).status.success());
    assert!(run(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.com",
        "commit",
        "-m",
        "initial"
    ])
    .status
    .success());

    let worktree_path = root
        .parent()
        .expect("parent")
        .join(format!("agentd-wt-{}", Uuid::new_v4()));
    let manager = GitWorktreeManager;
    let info = manager
        .create(&root, &worktree_path, "agentd/test", Some("main"))
        .await
        .expect("worktree creates");
    assert_eq!(
        manager
            .status(&info.path)
            .await
            .expect("status reads")
            .branch,
        "agentd/test"
    );
    manager
        .remove(&root, &info.path, false)
        .await
        .expect("worktree removes");
    assert!(!info.path.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn resolves_relative_path_against_repository_root() {
    let root = std::env::temp_dir().join(format!("agentd-git-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("root creates");
    let run = |args: &[&str]| {
        StdCommand::new("git")
            .args(["-C", root.to_str().expect("utf8 path")])
            .args(args)
            .output()
            .expect("git runs")
    };
    assert!(run(&["init", "-b", "main"]).status.success());
    std::fs::write(root.join("README.md"), "hello").expect("file writes");
    assert!(run(&["add", "."]).status.success());
    assert!(run(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.com",
        "commit",
        "-m",
        "initial"
    ])
    .status
    .success());

    let manager = GitWorktreeManager;
    let resolved = manager
        .resolve_path(&root, Path::new("relative-worktree"))
        .await
        .expect("path resolves");
    let canonical_root = canonical_test_root(&root);
    assert_eq!(resolved, canonical_root.join("relative-worktree"));
    assert_ne!(resolved, canonical_root);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn worktree_identity_key_normalizes_case_and_dot_segments() {
    let left = Path::new("/tmp/AgentD-Identity/Foo/../Managed");
    let right = Path::new("/tmp/agentd-identity/managed");
    assert_eq!(
        crate::manager::worktree_path_identity_key(left),
        crate::manager::worktree_path_identity_key(right)
    );
}

#[tokio::test]
async fn rejects_case_alias_of_existing_managed_worktree() {
    let root = initialize_path_identity_repository("identity-case");
    let parent = root.parent().expect("repository parent");
    let managed = parent.join(format!(
        "agentd-identity-{}-ManagedWorktree",
        Uuid::new_v4()
    ));
    let alias = parent.join(
        managed
            .file_name()
            .expect("managed file name")
            .to_string_lossy()
            .to_ascii_lowercase(),
    );
    assert_ne!(managed, alias);
    assert_eq!(
        crate::manager::worktree_path_identity_key(&managed),
        crate::manager::worktree_path_identity_key(&alias)
    );

    let manager = GitWorktreeManager;
    manager
        .create(&root, &managed, "agentd/identity-case", Some("main"))
        .await
        .expect("managed worktree creates");
    let error = manager
        .create(&root, &alias, "agentd/identity-alias", Some("main"))
        .await
        .expect_err("case aliases must collide");
    assert!(matches!(error, WorktreeError::WorktreePathCollision));
    assert!(!error.to_string().contains(root.to_string_lossy().as_ref()));

    manager
        .remove(&root, &managed, true)
        .await
        .expect("managed worktree removes");
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn resolves_symlink_parent_to_canonical_display_path() {
    let root = initialize_path_identity_repository("identity-symlink");
    let parent = root.parent().expect("repository parent");
    let real_parent = parent.join(format!("agentd-identity-real-{}", Uuid::new_v4()));
    let link_parent = parent.join(format!("agentd-identity-link-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&real_parent).expect("real parent creates");
    std::os::unix::fs::symlink(&real_parent, &link_parent).expect("parent symlink creates");

    let requested = link_parent.join("managed");
    let resolved = GitWorktreeManager
        .resolve_path(&root, &requested)
        .await
        .expect("symlink parent resolves");
    assert_eq!(resolved, real_parent.join("managed"));
    assert_eq!(
        crate::manager::worktree_path_identity_key(&requested),
        crate::manager::worktree_path_identity_key(&resolved)
    );

    let _ = std::fs::remove_file(link_parent);
    let _ = std::fs::remove_dir_all(real_parent);
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_final_symlink_alias_of_managed_worktree() {
    let root = initialize_path_identity_repository("identity-final-symlink");
    let parent = root.parent().expect("repository parent");
    let managed = parent.join(format!("agentd-identity-managed-{}", Uuid::new_v4()));
    let alias = parent.join(format!("agentd-identity-alias-{}", Uuid::new_v4()));
    let manager = GitWorktreeManager;
    manager
        .create(&root, &managed, "agentd/identity-final", Some("main"))
        .await
        .expect("managed worktree creates");
    std::os::unix::fs::symlink(&managed, &alias).expect("final symlink creates");

    let error = manager
        .create(&root, &alias, "agentd/identity-final-alias", Some("main"))
        .await
        .expect_err("symlink aliases must collide");
    assert!(matches!(error, WorktreeError::WorktreePathCollision));
    assert!(!error.to_string().contains(root.to_string_lossy().as_ref()));

    let _ = std::fs::remove_file(alias);
    manager
        .remove(&root, &managed, true)
        .await
        .expect("managed worktree removes");
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(windows)]
#[test]
fn windows_verbatim_prefix_and_separator_aliases_share_identity() {
    let regular = Path::new(r"C:/AgentD/Managed/Worktree");
    let verbatim = Path::new(r"\\?\C:\agentd\managed\worktree\");
    assert_eq!(
        crate::manager::worktree_path_identity_key(regular),
        crate::manager::worktree_path_identity_key(verbatim)
    );
}

#[tokio::test]
async fn merges_clean_worktree_into_project_branch() {
    let root = std::env::temp_dir().join(format!("agentd-merge-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("root creates");
    let run = |directory: &Path, args: &[&str]| {
        StdCommand::new("git")
            .args(["-C", directory.to_str().expect("utf8 path")])
            .args(args)
            .output()
            .expect("git runs")
    };
    assert!(run(&root, &["init", "-b", "main"]).status.success());
    std::fs::write(root.join("README.md"), "hello\n").expect("file writes");
    assert!(run(&root, &["add", "."]).status.success());
    assert!(run(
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
    assert!(run(&root, &["config", "user.name", "Test"])
        .status
        .success());
    assert!(run(&root, &["config", "user.email", "test@example.com"])
        .status
        .success());

    let manager = GitWorktreeManager;
    let worktree_path = root
        .parent()
        .expect("parent")
        .join(format!("agentd-merge-wt-{}", Uuid::new_v4()));
    let info = manager
        .create(&root, &worktree_path, "agentd/merge", Some("main"))
        .await
        .expect("worktree creates");
    std::fs::write(info.path.join("feature.txt"), "feature\n").expect("feature writes");
    assert!(run(&info.path, &["add", "."]).status.success());
    assert!(run(
        &info.path,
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

    assert!(matches!(
        manager.merge(&root, &info.path, "agentd/merge").await,
        Err(WorktreeError::ProtectedBranch(_))
    ));
    let result = manager
        .merge_with_options(&root, &info.path, "agentd/merge", true)
        .await
        .expect("merge succeeds");
    assert_eq!(result.source_branch, "agentd/merge");
    assert_eq!(result.target_branch, "main");
    assert!(!result.commit.is_empty());
    let merged = std::fs::read_to_string(root.join("feature.txt")).unwrap();
    assert_eq!(merged.replace("\r\n", "\n"), "feature\n");
    manager
        .remove(&root, &info.path, false)
        .await
        .expect("worktree removes");
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn aborts_conflicting_merge_and_leaves_target_clean() {
    let root = std::env::temp_dir().join(format!("agentd-merge-conflict-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("root creates");
    let run = |directory: &Path, args: &[&str]| {
        StdCommand::new("git")
            .args(["-C", directory.to_str().expect("utf8 path")])
            .args(args)
            .output()
            .expect("git runs")
    };
    assert!(run(&root, &["init", "-b", "main"]).status.success());
    std::fs::write(root.join("value.txt"), "base\n").expect("file writes");
    assert!(run(&root, &["add", "."]).status.success());
    assert!(run(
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
    assert!(run(&root, &["config", "user.name", "Test"])
        .status
        .success());
    assert!(run(&root, &["config", "user.email", "test@example.com"])
        .status
        .success());

    let manager = GitWorktreeManager;
    let worktree_path = root
        .parent()
        .expect("parent")
        .join(format!("agentd-merge-conflict-wt-{}", Uuid::new_v4()));
    let info = manager
        .create(&root, &worktree_path, "agentd/conflict", Some("main"))
        .await
        .expect("worktree creates");
    std::fs::write(info.path.join("value.txt"), "worker\n").expect("worker writes");
    assert!(run(&info.path, &["add", "."]).status.success());
    assert!(run(
        &info.path,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-m",
            "worker change",
        ],
    )
    .status
    .success());
    std::fs::write(root.join("value.txt"), "main\n").expect("main writes");
    assert!(run(&root, &["add", "."]).status.success());
    assert!(run(
        &root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-m",
            "main change",
        ],
    )
    .status
    .success());

    let error = manager
        .merge_with_options(&root, &info.path, "agentd/conflict", true)
        .await
        .expect_err("merge conflicts");
    assert!(matches!(error, WorktreeError::MergeConflict(_)));
    assert!(run(&root, &["status", "--porcelain"]).stdout.is_empty());
    let value = std::fs::read_to_string(root.join("value.txt")).unwrap();
    assert_eq!(value.replace("\r\n", "\n"), "main\n");
    manager
        .remove(&root, &info.path, false)
        .await
        .expect("worktree removes");
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn pushes_clean_project_branch_to_named_remote() {
    let root = std::env::temp_dir().join(format!("agentd-push-{}", Uuid::new_v4()));
    let remote = std::env::temp_dir().join(format!("agentd-push-remote-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("root creates");
    let run = |directory: &Path, args: &[&str]| {
        StdCommand::new("git")
            .args(["-C", directory.to_str().expect("utf8 path")])
            .args(args)
            .output()
            .expect("git runs")
    };
    assert!(run(&root, &["init", "-b", "main"]).status.success());
    assert!(run(&root, &["config", "user.name", "Test"])
        .status
        .success());
    assert!(run(&root, &["config", "user.email", "test@example.com"])
        .status
        .success());
    std::fs::write(root.join("README.md"), "push\n").expect("file writes");
    assert!(run(&root, &["add", "."]).status.success());
    assert!(run(&root, &["commit", "-m", "initial"]).status.success());
    assert!(StdCommand::new("git")
        .args(["init", "--bare", remote.to_str().expect("utf8 path")])
        .output()
        .expect("bare git runs")
        .status
        .success());
    assert!(run(
        &root,
        &[
            "remote",
            "add",
            "origin",
            remote.to_str().expect("utf8 path")
        ],
    )
    .status
    .success());

    assert!(matches!(
        GitWorktreeManager.push(&root, "origin", None).await,
        Err(WorktreeError::ProtectedBranch(_))
    ));
    let result = GitWorktreeManager
        .push_with_options(&root, "origin", None, true)
        .await
        .expect("push succeeds");
    assert_eq!(result.remote, "origin");
    assert_eq!(result.branch, "main");
    let remote_head = StdCommand::new("git")
        .args([
            "--git-dir",
            remote.to_str().expect("utf8 path"),
            "rev-parse",
            "refs/heads/main",
        ])
        .output()
        .expect("remote head reads");
    assert!(remote_head.status.success());
    assert_eq!(
        String::from_utf8_lossy(&remote_head.stdout).trim(),
        result.commit
    );
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(remote);
}

#[cfg(unix)]
#[tokio::test]
async fn retries_transient_remote_push_failure() {
    let root = std::env::temp_dir().join(format!("agentd-push-retry-{}", Uuid::new_v4()));
    let remote = std::env::temp_dir().join(format!("agentd-push-retry-remote-{}", Uuid::new_v4()));
    let count_file = std::env::temp_dir().join(format!("agentd-push-count-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("root creates");
    let run = |directory: &Path, args: &[&str]| {
        StdCommand::new("git")
            .args(["-C", directory.to_str().expect("utf8 path")])
            .args(args)
            .output()
            .expect("git runs")
    };
    assert!(run(&root, &["init", "-b", "feature"]).status.success());
    assert!(run(&root, &["config", "user.name", "Test"])
        .status
        .success());
    assert!(run(&root, &["config", "user.email", "test@example.com"])
        .status
        .success());
    std::fs::write(root.join("README.md"), "retry\n").expect("file writes");
    assert!(run(&root, &["add", "."]).status.success());
    assert!(run(&root, &["commit", "-m", "initial"]).status.success());
    assert!(StdCommand::new("git")
        .args(["init", "--bare", remote.to_str().expect("utf8 path")])
        .output()
        .expect("bare git runs")
        .status
        .success());
    assert!(run(
        &root,
        &[
            "remote",
            "add",
            "origin",
            remote.to_str().expect("utf8 path")
        ],
    )
    .status
    .success());

    let hook_dir = remote.join("hooks");
    let hook = hook_dir.join("pre-receive");
    let count = count_file.to_string_lossy();
    let script = format!(
        "#!/bin/sh\ncount_file='{}'\ncount=0\nif [ -f \"$count_file\" ]; then count=$(cat \"$count_file\"); fi\ncount=$((count + 1))\nprintf '%s' \"$count\" > \"$count_file\"\nif [ \"$count\" -lt 2 ]; then exit 1; fi\nexit 0\n",
        count.replace('\'', "'\\''")
    );
    std::fs::write(&hook, script).expect("hook writes");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&hook)
            .expect("hook metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&hook, permissions).expect("hook permissions set");
    }

    let result = GitWorktreeManager
        .push_with_retry(&root, "origin", None, 1)
        .await
        .expect("second push attempt succeeds");
    assert_eq!(result.branch, "feature");
    assert_eq!(
        std::fs::read_to_string(&count_file).expect("count reads"),
        "2"
    );

    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(remote);
    let _ = std::fs::remove_file(count_file);
}

#[tokio::test]
async fn cleanup_rejects_dirty_worktree_without_force() {
    let root = std::env::temp_dir().join(format!("agentd-cleanup-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("root creates");
    let run = |directory: &Path, args: &[&str]| {
        StdCommand::new("git")
            .args(["-C", directory.to_str().expect("utf8 path")])
            .args(args)
            .output()
            .expect("git runs")
    };
    assert!(run(&root, &["init", "-b", "main"]).status.success());
    std::fs::write(root.join("README.md"), "hello\n").expect("file writes");
    assert!(run(&root, &["add", "."]).status.success());
    assert!(run(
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
    let manager = GitWorktreeManager;
    let worktree_path = root
        .parent()
        .expect("parent")
        .join(format!("agentd-cleanup-wt-{}", Uuid::new_v4()));
    let info = manager
        .create(&root, &worktree_path, "agentd/cleanup", Some("main"))
        .await
        .expect("worktree creates");
    std::fs::write(info.path.join("uncommitted.txt"), "dirty\n").expect("dirty file writes");
    assert!(matches!(
        manager.cleanup(&root, &info.path, false).await,
        Err(WorktreeError::DirtyWorktree(_))
    ));
    manager
        .cleanup(&root, &info.path, true)
        .await
        .expect("forced cleanup succeeds");
    assert!(!info.path.exists());
    let _ = std::fs::remove_dir_all(root);
}

fn initialize_diff_repository(prefix: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("agentd-{prefix}-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("root creates");
    let run = |args: &[&str]| {
        StdCommand::new("git")
            .args(["-C", root.to_str().expect("utf8 path")])
            .args(args)
            .output()
            .expect("git runs")
    };
    assert!(run(&["init", "-b", "main"]).status.success());
    assert!(run(&["config", "user.name", "Test"]).status.success());
    assert!(run(&["config", "user.email", "test@example.com"])
        .status
        .success());
    std::fs::write(root.join("README.md"), "hello\n").expect("file writes");
    assert!(run(&["add", "."]).status.success());
    assert!(run(&["commit", "-m", "initial"]).status.success());
    root
}

#[tokio::test]
async fn diff_reports_clean_worktree_with_branch_and_empty_patch() {
    let root = initialize_diff_repository("diff-clean");
    let result = GitWorktreeManager.diff(&root).await.expect("diff reads");
    assert_eq!(result.branch, "main");
    assert!(!result.dirty);
    assert!(result.files.is_empty());
    assert!(result.patch.is_empty());
    assert!(!result.truncated);
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn diff_reports_modified_and_new_files_with_safe_relative_paths() {
    let root = initialize_diff_repository("diff-files");
    std::fs::write(root.join("README.md"), "changed\n").expect("tracked writes");
    std::fs::write(root.join("new.txt"), "new line\n").expect("new writes");

    let result = GitWorktreeManager.diff(&root).await.expect("diff reads");
    assert!(result.dirty);
    assert_eq!(result.files.len(), 2);
    let modified = result
        .files
        .iter()
        .find(|file| file.path == "README.md")
        .expect("modified summary");
    assert_eq!(modified.status, "M");
    assert_eq!(modified.insertions, 1);
    assert_eq!(modified.deletions, 1);
    let added = result
        .files
        .iter()
        .find(|file| file.path == "new.txt")
        .expect("new summary");
    assert_eq!(added.status, "??");
    assert_eq!(added.insertions, 1);
    for file in &result.files {
        assert!(!std::path::Path::new(&file.path).is_absolute());
        assert!(!file.path.split('/').any(|part| part == ".."));
    }
    assert!(result.patch.contains("README.md"));
    assert!(result.patch.contains("new.txt"));
    assert!(!result.truncated);
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn diff_bounds_large_patch_and_sets_truncated() {
    let root = initialize_diff_repository("diff-large");
    let large = "x\n".repeat(MAX_DIFF_PATCH_BYTES / 2);
    std::fs::write(root.join("large.txt"), large).expect("large file writes");

    let result = GitWorktreeManager.diff(&root).await.expect("diff reads");
    assert!(result.dirty);
    assert!(result.truncated);
    assert!(result.patch.len() <= MAX_DIFF_PATCH_BYTES);
    assert_eq!(result.files.len(), 1);
    assert_eq!(result.files[0].path, "large.txt");
    let _ = std::fs::remove_dir_all(root);
}
