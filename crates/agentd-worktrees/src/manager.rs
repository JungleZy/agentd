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

/// Maximum number of bytes returned in a worktree patch. The file summary is
/// still returned in full when a patch exceeds this limit.
pub const MAX_DIFF_PATCH_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitDiffFile {
    /// A repository-relative path. Absolute paths and parent traversal are
    /// rejected before a result is returned.
    pub path: String,
    /// The two-column porcelain status (for example `M`, `A`, `D`, or `??`).
    pub status: String,
    pub insertions: u64,
    pub deletions: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitDiffResult {
    pub branch: String,
    pub dirty: bool,
    pub files: Vec<GitDiffFile>,
    pub patch: String,
    pub truncated: bool,
}

pub type GitWorktreeDiff = GitDiffResult;
pub type GitWorktreeDiffFile = GitDiffFile;
pub type WorktreeDiff = GitDiffResult;
pub type WorktreeDiffFile = GitDiffFile;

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
        let project_root = strip_windows_verbatim_prefix(project_root.as_ref().to_path_buf());
        let candidate = if path.as_ref().is_absolute() {
            path.as_ref().to_path_buf()
        } else {
            project_root.join(path)
        };
        let candidate = lexical_normalize(&candidate)
            .ok_or_else(|| WorktreeError::WorktreeParentMissing(candidate.clone()))?;
        let candidate = strip_windows_verbatim_prefix(candidate);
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
        let project_root = strip_windows_verbatim_prefix(project_root.as_ref().to_path_buf());
        if !project_root.is_dir() {
            return Err(WorktreeError::ProjectRootMissing(project_root));
        }
        let output = run_git(&project_root, &["rev-parse", "--show-toplevel"]).await?;
        let root = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if root.is_empty() {
            return Err(WorktreeError::GitCommand(
                "repository root is empty".to_string(),
            ));
        }
        Ok(strip_windows_verbatim_prefix(PathBuf::from(root)))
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

    /// Return a bounded patch and a per-file summary for the worktree.
    ///
    /// Git does not include untracked files in `git diff`, so those files are
    /// represented by a small synthetic unified diff. This keeps the method
    /// useful for a newly created worktree while leaving the index untouched.
    pub async fn diff(
        &self,
        worktree_path: impl AsRef<Path>,
    ) -> Result<GitDiffResult, WorktreeError> {
        let repository = self.validate_repository(worktree_path).await?;
        let branch = git_stdout(&repository, &["branch", "--show-current"]).await?;
        let statuses = git_status_entries(&repository).await?;
        if statuses.is_empty() {
            return Ok(GitDiffResult {
                branch,
                dirty: false,
                files: Vec::new(),
                patch: String::new(),
                truncated: false,
            });
        }

        let stats = git_numstat(&repository).await?;
        let mut files = Vec::with_capacity(statuses.len());
        let mut untracked = Vec::new();
        for (path, status) in statuses {
            let (insertions, deletions) = stats.get(&path).copied().unwrap_or_default();
            let is_untracked = status == "??" || status.ends_with('?');
            let (insertions, deletions) = if is_untracked {
                let absolute = repository.join(&path);
                let metadata = tokio::fs::symlink_metadata(&absolute)
                    .await
                    .map_err(|error| {
                        WorktreeError::GitCommand(format!(
                            "unable to inspect untracked file {path}: {error}"
                        ))
                    })?;
                // Never follow an untracked symlink while building a patch. Its
                // target may be outside the managed worktree and could contain
                // host secrets.
                let content = if metadata.file_type().is_symlink() {
                    Vec::new()
                } else {
                    tokio::fs::read(&absolute).await.map_err(|error| {
                        WorktreeError::GitCommand(format!(
                            "unable to read untracked file {path}: {error}"
                        ))
                    })?
                };
                let insertions = count_text_lines(&content);
                untracked.push((path.clone(), content));
                (insertions, 0)
            } else {
                (insertions, deletions)
            };
            files.push(GitDiffFile {
                path,
                status,
                insertions,
                deletions,
            });
        }
        files.sort_by(|left, right| left.path.cmp(&right.path));

        let tracked_patch = run_git(
            &repository,
            &[
                "diff",
                "--no-ext-diff",
                "--binary",
                "--unified=3",
                "HEAD",
                "--",
            ],
        )
        .await?;
        let mut patch = String::from_utf8_lossy(&tracked_patch.stdout).into_owned();
        for (path, content) in untracked {
            append_untracked_patch(&mut patch, &path, &content);
        }
        let (patch, truncated) = bound_patch(patch);
        Ok(GitDiffResult {
            branch,
            dirty: true,
            files,
            patch,
            truncated,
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

async fn git_status_entries(directory: &Path) -> Result<Vec<(String, String)>, WorktreeError> {
    let output = run_git(
        directory,
        &["status", "--porcelain=v1", "--untracked-files=all", "-z"],
    )
    .await?;
    let entries = output.stdout.split(|byte| *byte == 0).collect::<Vec<_>>();
    let mut result = Vec::new();
    let mut index = 0;
    while index < entries.len() {
        let entry = entries[index];
        index += 1;
        if entry.is_empty() {
            continue;
        }
        if entry.len() < 4 || entry[2] != b' ' {
            return Err(WorktreeError::GitCommand(
                "git returned malformed status output".to_string(),
            ));
        }
        let status = String::from_utf8_lossy(&entry[..2]).trim().to_string();
        let path = safe_relative_git_path(&entry[3..])?;
        if matches!(entry[0], b'R' | b'C') && index < entries.len() {
            // With `-z`, Git emits the destination path followed by the old
            // path as adjacent NUL-delimited fields. Validate both paths while
            // keeping the destination path in the summary.
            let _old_path = safe_relative_git_path(entries[index])?;
            index += 1;
        }
        result.push((path, status));
    }
    Ok(result)
}

async fn git_numstat(
    directory: &Path,
) -> Result<std::collections::HashMap<String, (u64, u64)>, WorktreeError> {
    let output = run_git(
        directory,
        &[
            "diff",
            "--numstat",
            "--find-renames",
            "--find-copies",
            "HEAD",
            "--",
        ],
    )
    .await?;
    let mut stats = std::collections::HashMap::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let mut fields = line.splitn(3, '\t');
        let insertions = parse_numstat_value(fields.next().unwrap_or_default());
        let deletions = parse_numstat_value(fields.next().unwrap_or_default());
        let path = fields.next().unwrap_or_default();
        if path.is_empty() {
            continue;
        }
        // Rename entries can be rendered as `{old => new}` by Git. The status
        // parser still validates the actual paths, while this summary keeps
        // the unambiguous destination when braces are present.
        let path = if path.starts_with('{') && path.ends_with('}') {
            let inner = &path[1..path.len() - 1];
            inner.rsplit(" => ").next().unwrap_or(path)
        } else {
            path
        };
        let path = safe_relative_git_path(path.as_bytes())?;
        stats.insert(path, (insertions, deletions));
    }
    Ok(stats)
}

fn parse_numstat_value(value: &str) -> u64 {
    value.parse::<u64>().unwrap_or(0)
}

fn safe_relative_git_path(raw: &[u8]) -> Result<String, WorktreeError> {
    let path = std::str::from_utf8(raw)
        .map_err(|_| WorktreeError::GitCommand("git returned a non-UTF-8 path".to_string()))?;
    let path_ref = Path::new(path);
    if path.is_empty()
        || path_ref.is_absolute()
        || path.chars().any(char::is_control)
        || path_ref.components().any(|component| {
            matches!(
                component,
                Component::Prefix(_) | Component::RootDir | Component::ParentDir
            )
        })
    {
        return Err(WorktreeError::GitCommand(
            "git returned an unsafe relative path".to_string(),
        ));
    }
    Ok(path.to_string())
}

fn count_text_lines(content: &[u8]) -> u64 {
    if content.is_empty() || std::str::from_utf8(content).is_err() {
        0
    } else {
        std::str::from_utf8(content)
            .expect("UTF-8 checked above")
            .lines()
            .count() as u64
    }
}

fn append_untracked_patch(patch: &mut String, path: &str, content: &[u8]) {
    if !patch.is_empty() && !patch.ends_with('\n') {
        patch.push('\n');
    }
    patch.push_str("diff --git a/");
    patch.push_str(path);
    patch.push_str(" b/");
    patch.push_str(path);
    patch.push('\n');
    patch.push_str("new file mode 100644\n");
    if std::str::from_utf8(content).is_err() {
        patch.push_str("Binary files /dev/null and b/");
        patch.push_str(path);
        patch.push_str(" differ\n");
        return;
    }
    patch.push_str("--- /dev/null\n+++ b/");
    patch.push_str(path);
    patch.push_str("\n@@ -0,0 +1,");
    patch.push_str(&count_text_lines(content).to_string());
    patch.push_str(" @@\n");
    let text = std::str::from_utf8(content).expect("UTF-8 checked above");
    for line in text.split_inclusive('\n') {
        patch.push('+');
        patch.push_str(line);
    }
    if !text.is_empty() && !text.ends_with('\n') {
        patch.push('\n');
    }
}

fn bound_patch(patch: String) -> (String, bool) {
    if patch.len() <= MAX_DIFF_PATCH_BYTES {
        return (patch, false);
    }
    let mut end = MAX_DIFF_PATCH_BYTES;
    while end > 0 && !patch.is_char_boundary(end) {
        end -= 1;
    }
    (patch[..end].to_string(), true)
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
        .map(strip_windows_verbatim_prefix)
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
    let path = strip_windows_verbatim_prefix(path);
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
    let canonical_parent = strip_windows_verbatim_prefix(tokio::fs::canonicalize(parent).await?);
    let file_name = path
        .file_name()
        .ok_or_else(|| WorktreeError::WorktreeParentMissing(path.clone()))?;
    Ok(strip_windows_verbatim_prefix(
        canonical_parent.join(file_name),
    ))
}

#[cfg(windows)]
fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    let value = path.to_string_lossy();
    if let Some(rest) = value.strip_prefix("\\\\?\\UNC\\") {
        PathBuf::from(format!("\\\\{rest}"))
    } else if let Some(rest) = value.strip_prefix("\\\\?\\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

#[cfg(not(windows))]
fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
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
    let directory = strip_windows_verbatim_prefix(directory.to_path_buf())
        .to_string_lossy()
        .to_string();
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
        let canonical_root = strip_windows_verbatim_prefix(
            std::fs::canonicalize(&root).expect("root canonicalizes"),
        );
        assert_eq!(resolved, canonical_root.join("relative-worktree"));
        assert_ne!(resolved, canonical_root);
        let _ = std::fs::remove_dir_all(root);
    }
}
