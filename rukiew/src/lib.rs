//! rukiew - structural diffing of Rust code for code review.
//!
//! The library takes two [`Revision`]s of a repository and produces a [`Review`]:
//! a structured diff organized by file, then by module, then by module item.
//! The caller decides how to display it, [`text::render`] formats it in the
//! textual format used by the CLI and the test cases.
//!
//! ```no_run
//! let repo = std::path::Path::new(".");
//! let base = rukiew::git::default_base(repo)?;
//! let old = rukiew::git::load_revision(repo, &base)?;
//! let new = rukiew::git::load_revision(repo, "HEAD")?;
//! let review = rukiew::diff(&rukiew::git::repo_name(repo)?, &old, &new);
//! print!("{}", rukiew::text::render(&review));
//! # Ok::<(), rukiew::git::GitError>(())
//! ```

pub mod git;
mod input;
mod model;
pub mod text;

pub use input::Revision;
pub use model::*;

/// Diff two revisions of a repository.
///
/// `repo_name` is the name of the repository's root directory.
/// It is used to name crate roots that have no better name, see the readme's
/// "Crate names" section.
///
/// Diffing never fails as a whole: a file that cannot be processed is
/// reported as [`FileContent::Error`] alongside a plain text diff.
pub fn diff(repo_name: &str, old: &Revision, new: &Revision) -> Review {
    let _ = (repo_name, old, new);
    todo!("diff")
}
