use agentd_domain::WorktreeId;
use std::{
    path::{Component, Path, PathBuf},
    process::Output,
};
use thiserror::Error;
use tokio::process::Command;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct GitWorktreeInfo {
    pub id: WorktreeId,
    pub path: PathBuf,
    pub branch: String,
    pub dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitPushResult {
    pub remote: String,
    pub branch: String,
    pub commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitMergeResult {
    pub source_branch: String,
    pub target_branch: String,
    pub commit: String,
}

#[derive(Debug, Error)]
pub enum WorktreeError {
    #[error("project root does not exist: {0}")]
    ProjectRootMissing(PathBuf),
    #[error("worktree path must not equal the project root")]
    WorktreeEqualsProjectRoot,
    #[error("worktree path must have an existing parent: {0}")]
    WorktreeParentMissing(PathBuf),
    #[error("git command failed: {0}")]
    GitCommand(String),
    #[error("git command could not start: {0}")]
    Io(#[from] std::io::Error),
    #[error("worktree has uncommitted changes: {0}")]
    DirtyWorktree(PathBuf),
    #[error("worktree is not on a named branch")]
    DetachedHead,
    #[error("merge conflict: {0}")]
    MergeConflict(String),
    #[error("git push failed: {0}")]
    PushFailed(String),
    #[error("protected branch requires explicit confirmation: {0}")]
    ProtectedBranch(String),
}

#[derive(Debug, Clone, Default)]
pub struct GitWorktreeManager;

impl GitWorktreeManager {
    pub fn candidate_path(
        &self,
        project_root: impl AsRef<Path>,
        path: impl AsRef<Path>,
    ) -> Result<PathBuf, WorktreeError> {
        let project_root = project_root.as_ref();
        let candidate = if path.as_ref().is_absolute() {
            path.as_ref().to_path_buf()
        } else {
            project_root.join(path)
        };
        let candidate = lexical_normalize(&candidate)
            .ok_or_else(|| WorktreeError::WorktreeParentMissing(candidate.clone()))?;
        if candidate == project_root {
            return Err(WorktreeError::WorktreeEqualsProjectRoot);
        }
        Ok(candidate)
    }

    /// Resolve a user-provided worktree path to the canonical parent path that
    /// will be passed to Git. The final directory itself does not need to
    /// exist yet.
    pub async fn resolve_path(
        &self,
        project_root: impl AsRef<Path>,
        path: impl AsRef<Path>,
    ) -> Result<PathBuf, WorktreeError> {
        let project_root = self.validate_repository(project_root).await?;
        normalize_worktree_path(&project_root, path.as_ref(), true).await
    }

    pub async fn validate_repository(
        &self,
        project_root: impl AsRef<Path>,
    ) -> Result<PathBuf, WorktreeError> {
        let project_root = project_root.as_ref();
        if !project_root.is_dir() {
            return Err(WorktreeError::ProjectRootMissing(
                project_root.to_path_buf(),
            ));
        }
        let output = run_git(project_root, &["rev-parse", "--show-toplevel"]).await?;
        let root = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if root.is_empty() {
            return Err(WorktreeError::GitCommand(
                "repository root is empty".to_string(),
            ));
        }
        Ok(PathBuf::from(root))
    }

    pub async fn create(
        &self,
        project_root: impl AsRef<Path>,
        path: impl AsRef<Path>,
        branch: &str,
        base_ref: Option<&str>,
    ) -> Result<GitWorktreeInfo, WorktreeError> {
        let project_root = self.validate_repository(project_root).await?;
        let path = normalize_worktree_path(&project_root, path.as_ref(), true).await?;
        if branch.trim().is_empty() {
            return Err(WorktreeError::GitCommand("branch is empty".to_string()));
        }
        let mut args = vec!["worktree", "add", "-b", branch];
        let path_string = path.to_string_lossy().to_string();
        args.push(&path_string);
        if let Some(base_ref) = base_ref {
            args.push(base_ref);
        }
        run_git(&project_root, &args).await?;
        Ok(GitWorktreeInfo {
            id: Uuid::new_v4(),
            path,
            branch: branch.to_string(),
            dirty: false,
        })
    }

    pub async fn status(
        &self,
        worktree_path: impl AsRef<Path>,
    ) -> Result<GitWorktreeInfo, WorktreeError> {
        let path = worktree_path.as_ref();
        let output = run_git(path, &["status", "--porcelain=v1", "--branch"]).await?;
        let text = String::from_utf8_lossy(&output.stdout);
        let branch = text
            .lines()
            .find_map(|line| line.strip_prefix("## "))
            .unwrap_or("unknown")
            .split("...")
            .next()
            .unwrap_or("unknown")
            .to_string();
        let dirty = text.lines().skip(1).any(|line| !line.trim().is_empty());
        Ok(GitWorktreeInfo {
            id: Uuid::new_v4(),
            path: path.to_path_buf(),
            branch,
            dirty,
        })
    }

    /// Merge a clean source worktree branch into the currently checked out
    /// branch of the project repository. A failed merge is aborted before the
    /// error is returned so the project checkout remains usable.
    pub async fn merge(
        &self,
        project_root: impl AsRef<Path>,
        worktree_path: impl AsRef<Path>,
        source_branch: &str,
    ) -> Result<GitMergeResult, WorktreeError> {
        self.merge_with_options(project_root, worktree_path, source_branch, false)
            .await
    }

    pub async fn merge_with_options(
        &self,
        project_root: impl AsRef<Path>,
        worktree_path: impl AsRef<Path>,
        source_branch: &str,
        confirm_protected: bool,
    ) -> Result<GitMergeResult, WorktreeError> {
        let project_root = self.validate_repository(project_root).await?;
        validate_branch_name(&project_root, source_branch).await?;
        let worktree_path =
            normalize_worktree_path(&project_root, worktree_path.as_ref(), false).await?;
        let project_git_dir = canonical_git_dir(&project_root).await?;
        let source_git_dir = canonical_git_dir(&worktree_path).await?;
        if source_git_dir != project_git_dir {
            return Err(WorktreeError::GitCommand(
                "source worktree belongs to another repository".to_string(),
            ));
        }
        let source_status = run_git(&worktree_path, &["status", "--porcelain"]).await?;
        if !source_status.stdout.is_empty() {
            return Err(WorktreeError::DirtyWorktree(worktree_path));
        }
        let target_status = run_git(&project_root, &["status", "--porcelain"]).await?;
        if !target_status.stdout.is_empty() {
            return Err(WorktreeError::DirtyWorktree(project_root));
        }
        let checked_out_branch = git_stdout(&worktree_path, &["branch", "--show-current"]).await?;
        if checked_out_branch != source_branch {
            return Err(WorktreeError::GitCommand(format!(
                "source worktree is on {checked_out_branch}, expected {source_branch}"
            )));
        }
        let target_branch = git_stdout(&project_root, &["branch", "--show-current"]).await?;
        if target_branch.is_empty() {
            return Err(WorktreeError::DetachedHead);
        }
        if is_protected_branch(&target_branch) && !confirm_protected {
            return Err(WorktreeError::ProtectedBranch(target_branch));
        }
        if target_branch == source_branch {
            return Err(WorktreeError::GitCommand(
                "source and target branches must differ".to_string(),
            ));
        }
        if let Err(error) = run_git(
            &project_root,
            &["merge", "--no-ff", "--no-edit", source_branch],
        )
        .await
        {
            let abort_result = run_git(&project_root, &["merge", "--abort"]).await;
            let details = match abort_result {
                Ok(_) => error.to_string(),
                Err(abort_error) => format!("{error}; merge abort failed: {abort_error}"),
            };
            return Err(WorktreeError::MergeConflict(details));
        }
        let commit = git_stdout(&project_root, &["rev-parse", "HEAD"]).await?;
        Ok(GitMergeResult {
            source_branch: source_branch.to_string(),
            target_branch,
            commit,
        })
    }

    pub async fn remove(
        &self,
        project_root: impl AsRef<Path>,
        worktree_path: impl AsRef<Path>,
        force: bool,
    ) -> Result<(), WorktreeError> {
        let project_root = self.validate_repository(project_root).await?;
        let worktree_path =
            normalize_worktree_path(&project_root, worktree_path.as_ref(), false).await?;
        if !force && self.status(&worktree_path).await?.dirty {
            return Err(WorktreeError::DirtyWorktree(worktree_path));
        }
        let path_string = worktree_path.to_string_lossy().to_string();
        let mut args = vec!["worktree", "remove"];
        if force {
            args.push("--force");
        }
        args.push(&path_string);
        run_git(&project_root, &args).await?;
        Ok(())
    }

    pub async fn push(
        &self,
        project_root: impl AsRef<Path>,
        remote: &str,
        branch: Option<&str>,
    ) -> Result<GitPushResult, WorktreeError> {
        self.push_with_options(project_root, remote, branch, false)
            .await
    }

    pub async fn push_with_options(
        &self,
        project_root: impl AsRef<Path>,
        remote: &str,
        branch: Option<&str>,
        confirm_protected: bool,
    ) -> Result<GitPushResult, WorktreeError> {
        self.push_with_retry_options(project_root, remote, branch, 0, confirm_protected)
            .await
    }

    /// Push the same commit repeatedly when a transient transport failure occurs.
    /// Git push is idempotent for a fixed branch tip, so retrying does not create
    /// duplicate commits. The retry count is capped to keep request cost bounded.
    pub async fn push_with_retry(
        &self,
        project_root: impl AsRef<Path>,
        remote: &str,
        branch: Option<&str>,
        retries: u8,
    ) -> Result<GitPushResult, WorktreeError> {
        self.push_with_retry_options(project_root, remote, branch, retries, false)
            .await
    }

    pub async fn push_with_retry_options(
        &self,
        project_root: impl AsRef<Path>,
        remote: &str,
        branch: Option<&str>,
        retries: u8,
        confirm_protected: bool,
    ) -> Result<GitPushResult, WorktreeError> {
        let retries = retries.min(5);
        let project_root = project_root.as_ref().to_path_buf();
        let mut last_error = None;
        for attempt in 0..=retries {
            match self
                .push_once(&project_root, remote, branch, confirm_protected)
                .await
            {
                Ok(result) => return Ok(result),
                Err(error @ WorktreeError::PushFailed(_)) => {
                    last_error = Some(error);
                    if attempt < retries {
                        tokio::time::sleep(std::time::Duration::from_millis(
                            100_u64.saturating_mul(1_u64 << attempt),
                        ))
                        .await;
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Err(last_error.expect("push attempts always execute"))
    }

    async fn push_once(
        &self,
        project_root: &Path,
        remote: &str,
        branch: Option<&str>,
        confirm_protected: bool,
    ) -> Result<GitPushResult, WorktreeError> {
        let project_root = self.validate_repository(project_root).await?;
        validate_remote_name(remote)?;
        let status = run_git(&project_root, &["status", "--porcelain"]).await?;
        if !status.stdout.is_empty() {
            return Err(WorktreeError::DirtyWorktree(project_root));
        }
        let branch = match branch {
            Some(branch) => {
                validate_branch_name(&project_root, branch).await?;
                branch.to_string()
            }
            None => git_stdout(&project_root, &["branch", "--show-current"]).await?,
        };
        if branch.is_empty() {
            return Err(WorktreeError::DetachedHead);
        }
        if is_protected_branch(&branch) && !confirm_protected {
            return Err(WorktreeError::ProtectedBranch(branch));
        }
        if run_git(
            &project_root,
            &["push", "--porcelain", remote, branch.as_str()],
        )
        .await
        .is_err()
        {
            return Err(WorktreeError::PushFailed("git push failed".to_string()));
        }
        let commit = git_stdout(&project_root, &["rev-parse", "HEAD"]).await?;
        Ok(GitPushResult {
            remote: remote.to_string(),
            branch,
            commit,
        })
    }

    pub async fn cleanup(
        &self,
        project_root: impl AsRef<Path>,
        worktree_path: impl AsRef<Path>,
        force: bool,
    ) -> Result<(), WorktreeError> {
        self.remove(project_root, worktree_path, force).await
    }
}

pub fn is_protected_branch(branch: &str) -> bool {
    matches!(
        branch.trim().to_ascii_lowercase().as_str(),
        "main" | "master" | "trunk"
    )
}

async fn git_stdout(directory: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let output = run_git(directory, args).await?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

async fn validate_branch_name(directory: &Path, branch: &str) -> Result<(), WorktreeError> {
    if branch.trim().is_empty() || branch.starts_with('-') {
        return Err(WorktreeError::GitCommand(
            "branch name is invalid".to_string(),
        ));
    }
    run_git(directory, &["check-ref-format", "--branch", branch])
        .await
        .map(|_| ())
}

fn validate_remote_name(remote: &str) -> Result<(), WorktreeError> {
    if remote.trim().is_empty()
        || remote.starts_with('-')
        || remote
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(WorktreeError::GitCommand(
            "remote name is invalid".to_string(),
        ));
    }
    Ok(())
}

async fn canonical_git_dir(directory: &Path) -> Result<PathBuf, WorktreeError> {
    let raw = git_stdout(directory, &["rev-parse", "--git-common-dir"]).await?;
    let path = PathBuf::from(raw);
    let path = if path.is_absolute() {
        path
    } else {
        directory.join(path)
    };
    tokio::fs::canonicalize(path)
        .await
        .map_err(WorktreeError::Io)
}

async fn normalize_worktree_path(
    project_root: &Path,
    path: &Path,
    create_parent: bool,
) -> Result<PathBuf, WorktreeError> {
    let path = lexical_normalize(
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            project_root.join(path)
        }
        .as_path(),
    )
    .ok_or_else(|| WorktreeError::WorktreeParentMissing(path.to_path_buf()))?;
    if path == project_root {
        return Err(WorktreeError::WorktreeEqualsProjectRoot);
    }
    let parent = path
        .parent()
        .ok_or_else(|| WorktreeError::WorktreeParentMissing(path.clone()))?;
    if create_parent {
        tokio::fs::create_dir_all(parent).await?;
    } else if !parent.is_dir() {
        return Err(WorktreeError::WorktreeParentMissing(parent.to_path_buf()));
    }
    let canonical_parent = tokio::fs::canonicalize(parent).await?;
    let file_name = path
        .file_name()
        .ok_or_else(|| WorktreeError::WorktreeParentMissing(path.clone()))?;
    Ok(canonical_parent.join(file_name))
}

fn lexical_normalize(path: &Path) -> Option<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Some(normalized)
}

async fn run_git(directory: &Path, args: &[&str]) -> Result<Output, WorktreeError> {
    let directory = directory.to_string_lossy().to_string();
    let output = Command::new("git")
        .args(["-C", directory.as_str()])
        .args(args)
        .output()
        .await?;
    if output.status.success() {
        Ok(output)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(WorktreeError::GitCommand(if stderr.is_empty() {
            format!("git exited with {}", output.status)
        } else {
            stderr
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as StdCommand;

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
        assert_eq!(resolved, root.join("relative-worktree"));
        assert_ne!(resolved, root);
        let _ = std::fs::remove_dir_all(root);
    }
}
