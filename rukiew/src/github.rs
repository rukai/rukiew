//! Pull requests on GitHub, read through the GitHub CLI `gh`.
//!
//! `gh` handles authentication, so there is no login flow of our own:
//! the user only needs to have run `gh auth login`.
//! Every command names its repo explicitly as `owner/name`, so none depend on the current directory.
//! The commits of a pull request are fetched into the registered local clone with `git` when they
//! are not already there. No local refs are created and the working tree is never touched.

use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// The fields of a pull request listed for a repo.
const LIST_FIELDS: &str = "number,title,author,headRefName,baseRefName,isDraft,updatedAt,url";
/// The fields of a pull request found by searching all of GitHub.
const SEARCH_FIELDS: &str = "number,title,author,repository,isDraft,updatedAt,url";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub author: Author,
    /// Not provided by a search.
    #[serde(default)]
    pub head_ref_name: String,
    /// Not provided by a search.
    #[serde(default)]
    pub base_ref_name: String,
    /// Only provided by a search.
    pub repository: Option<Repository>,
    #[serde(default)]
    pub is_draft: bool,
    #[serde(default)]
    pub updated_at: String,
    pub url: String,
    /// Only provided by [`view`].
    #[serde(default)]
    pub head_ref_oid: String,
}

#[derive(Debug, Deserialize)]
pub struct Author {
    pub login: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repository {
    pub name_with_owner: String,
}

/// The open pull requests on all of GitHub that concern the user.
pub struct Mine {
    pub authored: Vec<PullRequest>,
    pub review_requested: Vec<PullRequest>,
}

/// The two revisions to diff for a pull request.
pub struct Revisions {
    /// The merge base of the pull request's head and its base branch, as GitHub diffs it.
    pub base: String,
    pub head: String,
}

fn run(program: &str, dir: Option<&Path>, args: &[&str]) -> Result<Vec<u8>> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null());
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    let output = match command.output() {
        Ok(output) => output,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && program == "gh" => {
            bail!(
                "the GitHub CLI `gh` was not found, install it from https://cli.github.com and run `gh auth login`"
            )
        }
        Err(e) => return Err(e).with_context(|| format!("failed to run {program}")),
    };
    if !output.status.success() {
        bail!(
            "`{program} {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

fn gh_json<T: for<'de> Deserialize<'de>>(args: &[&str]) -> Result<T> {
    let out = run("gh", None, args)?;
    serde_json::from_slice(&out).context("failed to read the output of gh")
}

fn git_line(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&run("git", Some(dir), args)?)
        .trim()
        .to_owned())
}

/// The open pull requests on all of GitHub created by the user, and those requesting the user's review.
pub fn mine() -> Result<Mine> {
    let search = |filter: &[&str]| -> Result<Vec<PullRequest>> {
        let base = [
            "search", "prs", "--state", "open", "--sort", "updated", "--limit", "100", "--json",
        ];
        gh_json(&[&base[..], &[SEARCH_FIELDS], filter].concat())
    };
    // each search is a network round trip, run them side by side
    let (authored, review_requested) = std::thread::scope(|s| {
        let authored = s.spawn(|| search(&["--author", "@me"]));
        let requested = search(&["--review-requested", "@me"]);
        (authored.join().unwrap(), requested)
    });
    Ok(Mine {
        authored: authored?,
        review_requested: review_requested?,
    })
}

/// The open pull requests of a repo.
pub fn list(name_with_owner: &str) -> Result<Vec<PullRequest>> {
    gh_json(&[
        "pr",
        "list",
        "--repo",
        name_with_owner,
        "--state",
        "open",
        "--limit",
        "100",
        "--json",
        LIST_FIELDS,
    ])
}

/// A single pull request.
pub fn view(name_with_owner: &str, number: u64) -> Result<PullRequest> {
    gh_json(&[
        "pr",
        "view",
        &number.to_string(),
        "--repo",
        name_with_owner,
        "--json",
        &format!("{LIST_FIELDS},headRefOid"),
    ])
}

/// Whether a repo is a fork of another repo on GitHub.
pub fn is_fork(name_with_owner: &str) -> Result<bool> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Repo {
        is_fork: bool,
    }
    let repo: Repo = gh_json(&["repo", "view", name_with_owner, "--json", "isFork"])?;
    Ok(repo.is_fork)
}

/// Make the commits of a pull request available in the local clone at `dir`, fetching them if needed.
pub fn revisions(dir: &Path, name_with_owner: &str, pr: &PullRequest) -> Result<Revisions> {
    let remote = remote_for(dir, name_with_owner)?;
    let base_ref = format!("refs/heads/{}", pr.base_ref_name);
    let head_ref = format!("refs/pull/{}/head", pr.number);

    // the current tip of the base branch, gh does not provide it
    let listing = git_line(dir, &["ls-remote", &remote, &base_ref])?;
    let base_tip = listing
        .lines()
        .find_map(|l| l.split_once('\t').filter(|(_, r)| *r == base_ref))
        .map(|(oid, _)| oid.to_owned())
        .with_context(|| {
            format!(
                "the base branch {} was not found on GitHub",
                pr.base_ref_name
            )
        })?;
    let head = pr.head_ref_oid.clone();

    if !has_commit(dir, &base_tip) || !has_commit(dir, &head) {
        // into FETCH_HEAD only, so no local refs are created
        run(
            "git",
            Some(dir),
            &[
                "fetch",
                "--no-tags",
                "--quiet",
                &remote,
                &head_ref,
                &base_ref,
            ],
        )?;
        for oid in [&base_tip, &head] {
            if !has_commit(dir, oid) {
                bail!("commit {oid} is not available after fetching from {remote}");
            }
        }
    }
    let base = git_line(dir, &["merge-base", &base_tip, &head])?;
    Ok(Revisions { base, head })
}

fn has_commit(dir: &Path, oid: &str) -> bool {
    Command::new("git")
        .args(["cat-file", "-e", &format!("{oid}^{{commit}}")])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Each git remote of the clone at `dir` that points at a GitHub repo, as (remote, `owner/name`).
pub fn remotes(dir: &Path) -> Result<Vec<(String, String)>> {
    let listing = git_line(dir, &["remote", "-v"])?;
    let mut out: Vec<(String, String)> = Vec::new();
    for line in listing.lines() {
        let mut parts = line.split_whitespace();
        let (Some(name), Some(url)) = (parts.next(), parts.next()) else {
            continue;
        };
        if let Some(repo) = repo_of_url(url)
            && !out.iter().any(|(n, r)| n == name && r == repo)
        {
            out.push((name.to_owned(), repo.to_owned()));
        }
    }
    Ok(out)
}

/// The git remote of the clone at `dir` that points at a GitHub repo.
pub fn remote_for(dir: &Path, name_with_owner: &str) -> Result<String> {
    remotes(dir)?
        .into_iter()
        .find(|(_, repo)| repo.eq_ignore_ascii_case(name_with_owner))
        .map(|(name, _)| name)
        .with_context(|| {
            format!(
                "{} has no git remote pointing at github.com/{name_with_owner}",
                dir.display()
            )
        })
}

/// The `owner/name` of a GitHub remote URL, such as `git@github.com:owner/repo.git`
/// or `https://github.com/owner/repo`.
fn repo_of_url(url: &str) -> Option<&str> {
    let (_, path) = url.split_once("github.com")?;
    let path = path.trim_start_matches([':', '/']);
    let path = path.strip_suffix(".git").unwrap_or(path);
    let path = path.trim_end_matches('/');
    (path.matches('/').count() == 1).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_urls() {
        for url in [
            "git@github.com:owner/repo.git",
            "ssh://git@github.com/owner/repo.git",
            "https://github.com/owner/repo",
            "https://github.com/owner/repo.git",
            "https://github.com/owner/repo/",
        ] {
            assert_eq!(repo_of_url(url), Some("owner/repo"), "{url}");
        }
        assert_eq!(repo_of_url("https://gitlab.com/owner/repo"), None);
    }
}
