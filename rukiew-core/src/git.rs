//! Reading revisions directly out of a git repository, by running the `git` command.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

fn git(repo: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo).args(args);
    cmd
}

/// Run git and return its stdout.
fn run(repo: &Path, args: &[&str]) -> Result<Vec<u8>, GitError> {
    let _span = tracing::info_span!("git", command = format!("git {}", args.join(" "))).entered();
    let output = git(repo, args).stdin(Stdio::null()).output()?;
    if !output.status.success() {
        return Err(GitError::Command {
            command: args.join(" "),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    Ok(output.stdout)
}

/// Run git and return its stdout as a single trimmed line.
fn run_line(repo: &Path, args: &[&str]) -> Result<String, GitError> {
    let out = run(repo, args)?;
    Ok(String::from_utf8_lossy(&out).trim().to_owned())
}

/// The root directory of the repository containing `repo`.
#[tracing::instrument(name = "git: toplevel", skip_all)]
pub fn toplevel(repo: &Path) -> Result<PathBuf, GitError> {
    Ok(PathBuf::from(run_line(
        repo,
        &["rev-parse", "--show-toplevel"],
    )?))
}

/// Split NUL terminated output into its entries.
fn nul_split(out: &[u8]) -> impl Iterator<Item = &[u8]> {
    out.split(|b| *b == 0).filter(|s| !s.is_empty())
}

/// The name of the repository's root directory, for passing to [`crate::diff`].
pub fn repo_name(repo: &Path) -> Result<String, GitError> {
    let top = toplevel(repo)?;
    Ok(top
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default())
}

/// The revision to diff the current branch against:
/// the merge base of `HEAD` with `main`, or with `master` if there is no `main`.
pub fn default_base(repo: &Path) -> Result<String, GitError> {
    default_base_of(repo, "HEAD")
}

/// The revision to diff `rev` against:
/// the merge base of `rev` with `main`, or with `master` if there is no `main`.
#[tracing::instrument(name = "git: default base", skip(repo))]
pub fn default_base_of(repo: &Path, rev: &str) -> Result<String, GitError> {
    // fails with git's own error when `repo` is not a repository
    toplevel(repo)?;
    for branch in ["main", "master"] {
        let refname = format!("refs/heads/{branch}");
        let exists = git(repo, &["rev-parse", "--verify", "--quiet", &refname])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?
            .success();
        if exists {
            return run_line(repo, &["merge-base", rev, &refname]);
        }
    }
    Err(GitError::NoDefaultBase)
}

/// A local branch, see [`branches`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    /// The name without `refs/heads/`, such as `main` or `feature/foo`.
    pub name: String,
    /// Checked out in the repository's working tree.
    pub checked_out: bool,
    /// The date of the last commit, such as `2024-05-01`.
    pub date: String,
    /// The subject of the last commit.
    pub subject: String,
}

/// The local branches, most recently committed to first.
#[tracing::instrument(name = "git: branches", skip_all)]
pub fn branches(repo: &Path) -> Result<Vec<Branch>, GitError> {
    let out = run(
        repo,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(HEAD)%00%(refname)%00%(committerdate:short)%00%(subject)",
            "refs/heads",
        ],
    )?;
    Ok(String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\0');
            let head = fields.next()?;
            let name = fields.next()?.strip_prefix("refs/heads/")?;
            Some(Branch {
                name: name.to_owned(),
                checked_out: head == "*",
                date: fields.next().unwrap_or_default().to_owned(),
                subject: fields.next().unwrap_or_default().to_owned(),
            })
        })
        .collect())
}

/// Load every file tracked at `rev`, such as `HEAD`, a branch name or a commit hash.
#[tracing::instrument(name = "git: load revision", skip(repo))]
pub fn load_revision(repo: &Path, rev: &str) -> Result<Revision, GitError> {
    // resolve first so a bad revision gives a clear error
    let tree = run_line(repo, &["rev-parse", "--verify", &format!("{rev}^{{tree}}")])?;
    let listing = run(repo, &["ls-tree", "-r", "-z", "--full-tree", &tree])?;

    // `<mode> <type> <object>\t<path>`, only regular files are loaded:
    // submodules have no contents here and symlinks are not code
    let mut entries: Vec<(String, String)> = Vec::new();
    for entry in nul_split(&listing) {
        let entry = String::from_utf8_lossy(entry);
        let Some((meta, path)) = entry.split_once('\t') else {
            continue;
        };
        let mut meta = meta.split(' ');
        let (Some(mode), Some(kind), Some(object)) = (meta.next(), meta.next(), meta.next()) else {
            continue;
        };
        if kind == "blob" && mode != "120000" {
            entries.push((object.to_owned(), path.to_owned()));
        }
    }

    let contents = read_blobs(repo, entries.iter().map(|(o, _)| o.as_str()))?;
    Ok(entries
        .into_iter()
        .map(|(_, path)| path)
        .zip(contents)
        .collect())
}

/// Read many blobs through a single `git cat-file --batch`, in order.
#[tracing::instrument(name = "git: read blobs", skip_all)]
fn read_blobs<'a>(
    repo: &Path,
    objects: impl Iterator<Item = &'a str>,
) -> Result<Vec<Vec<u8>>, GitError> {
    let request: String = objects.map(|o| format!("{o}\n")).collect();
    let count = request.lines().count();
    let mut child = git(repo, &["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    // write from another thread, git may block on a full stdout before reading all of stdin
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let writer = std::thread::spawn(move || stdin.write_all(request.as_bytes()));

    let mut stdout = BufReader::new(child.stdout.take().expect("stdout is piped"));
    let mut out = Vec::with_capacity(count);
    let mut header = String::new();
    let mut failure = None;
    for _ in 0..count {
        header.clear();
        if stdout.read_line(&mut header)? == 0 {
            failure = Some("unexpected end of output".to_owned());
            break;
        }
        // `<object> <type> <size>`, or `<object> missing`
        let size = header
            .split_whitespace()
            .nth(2)
            .and_then(|s| s.parse::<usize>().ok());
        let Some(size) = size else {
            failure = Some(format!("unexpected output: {}", header.trim()));
            break;
        };
        let mut contents = vec![0; size];
        stdout.read_exact(&mut contents)?;
        let mut newline = [0];
        stdout.read_exact(&mut newline)?;
        out.push(contents);
    }
    drop(stdout);

    let write_result = writer.join().expect("writer thread panicked");
    let output = child.wait_with_output()?;
    if failure.is_some() || !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(GitError::Command {
            command: "cat-file --batch".to_owned(),
            stderr: failure.map_or(stderr.clone(), |f| {
                format!("{f} {stderr}").trim().to_owned()
            }),
        });
    }
    write_result?;
    Ok(out)
}

/// Load the working tree as it currently is on disk, including uncommitted changes.
/// Untracked files are included unless they are ignored by git.
#[tracing::instrument(name = "git: load working tree", skip_all)]
pub fn load_working_tree(repo: &Path) -> Result<Revision, GitError> {
    let top = toplevel(repo)?;
    let listing = run(
        &top,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )?;
    let mut revision = Revision::new();
    for path in nul_split(&listing) {
        let path = String::from_utf8_lossy(path).into_owned();
        let full = top.join(&path);
        // deleted files, submodules and symlinks are skipped, as in `load_revision`
        match std::fs::symlink_metadata(&full) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
        // a file tracked and also listed as modified appears once per stage when conflicted
        if revision.get(&path).is_none() {
            revision.insert(path, std::fs::read(&full)?);
        }
    }
    Ok(revision)
}
