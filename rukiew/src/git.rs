//! Reading revisions directly out of a git repository.

use std::path::Path;

use crate::Revision;

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("failed to run git: {0}")]
    Io(#[from] std::io::Error),
    #[error("git {command} failed: {stderr}")]
    Command { command: String, stderr: String },
    #[error("no `main` or `master` branch found to diff against")]
    NoDefaultBase,
}

/// The name of the repository's root directory, for passing to [`crate::diff`].
pub fn repo_name(repo: &Path) -> Result<String, GitError> {
    let _ = repo;
    todo!("git::repo_name")
}

/// The revision to diff the current branch against:
/// the merge base of `HEAD` with `main`, or with `master` if there is no `main`.
pub fn default_base(repo: &Path) -> Result<String, GitError> {
    let _ = repo;
    todo!("git::default_base")
}

/// Load every file tracked at `rev`, such as `HEAD`, a branch name or a commit hash.
pub fn load_revision(repo: &Path, rev: &str) -> Result<Revision, GitError> {
    let _ = (repo, rev);
    todo!("git::load_revision")
}

/// Load the working tree as it currently is on disk, including uncommitted changes.
/// Untracked files are included unless they are ignored by git.
pub fn load_working_tree(repo: &Path) -> Result<Revision, GitError> {
    let _ = repo;
    todo!("git::load_working_tree")
}
