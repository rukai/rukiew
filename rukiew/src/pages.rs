//! The pages served by rukiew:
//!
//! * `/`: the user's open pull requests on all of GitHub, and the registered repos.
//! * `/repo/<owner>/<name>`: a registered repo's open and recently merged pull requests, and its local branches.
//! * `/repo/<owner>/<name>/pr/<number>`: the review of a pull request.
//! * `/repo/<owner>/<name>/branch/<branch>`: the review of a local branch against main/master.
//!
//! A page about a repo that is not registered asks the user to run `rukiew --register` in its clone.
//! A page about a repo whose registered clone is gone offers to unregister it, by a POST to
//! `/repo/<owner>/<name>/unregister`.
//! A review page marks a unit as reviewed, or no longer reviewed, by a POST to `/reviewed`,
//! see [`Mark`].
//! A pull request's review page reviews, closes or merges it on GitHub by a POST to
//! `/repo/<owner>/<name>/pr/<number>/action`, see [`ActionRequest`].
//! A pull request's review page keeps its CI checks up to date, and finds out about new commits,
//! by polling `/repo/<owner>/<name>/pr/<number>/checks`, see [`checks_update`].
//! The pages' script is served from `/app.js`, as the pages only run scripts served by rukiew, see `main.rs`.
//! Every page is recomputed on load, so refreshing picks up new changes.

use std::fmt::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::html::escape;
use crate::{github, html, state};

const STYLE: &str = include_str!("style.css");
const SCRIPT: &str = include_str!("app.js");

/// A GitHub repo, as `owner/name`.
#[derive(Debug, Clone)]
struct RepoId {
    owner: String,
    name: String,
}

impl RepoId {
    fn parse(owner: &str, name: &str) -> Option<RepoId> {
        // also keeps the names safe to pass to gh
        let valid = |s: &str| {
            !s.is_empty()
                && !s.starts_with('.')
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        (valid(owner) && valid(name)).then(|| RepoId {
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }

    fn full(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    fn href(&self) -> String {
        format!("/repo/{}/{}", self.owner, self.name)
    }
}

enum View {
    Home,
    Repo(RepoId),
    PullRequest(RepoId, u64),
    Branch(RepoId, String),
}

fn route(url: &str) -> Option<View> {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let path = path.trim_matches('/');
    if path.is_empty() {
        return Some(View::Home);
    }
    let mut parts = path.splitn(5, '/');
    if parts.next()? != "repo" {
        return None;
    }
    let repo = RepoId::parse(parts.next()?, parts.next()?)?;
    match (parts.next(), parts.next()) {
        (None, _) => Some(View::Repo(repo)),
        (Some("pr"), Some(number)) => Some(View::PullRequest(repo, number.parse().ok()?)),
        (Some("branch"), Some(branch)) => Some(View::Branch(repo, percent_decode(branch)?)),
        _ => None,
    }
}

/// The response to a request.
pub struct Reply {
    pub status: u16,
    pub html: String,
    /// Where to redirect to.
    pub location: Option<String>,
    pub content_type: &'static str,
}

impl Reply {
    fn page(status: u16, html: String) -> Reply {
        Reply {
            status,
            html,
            location: None,
            content_type: "text/html; charset=utf-8",
        }
    }

    /// A reply of plain text, such as an error answering a request made by the pages' script.
    pub fn plain(status: u16, text: String) -> Reply {
        Reply {
            content_type: "text/plain; charset=utf-8",
            ..Reply::page(status, text)
        }
    }

    fn not_found() -> Reply {
        let page = Page::new("not found", None);
        Reply::page(
            404,
            page.with_main(r#"<p class="empty">Page not found.</p>"#),
        )
    }

    /// Redirect after a POST, so refreshing does not repeat it.
    fn see_other(location: &str) -> Reply {
        Reply {
            location: Some(location.to_owned()),
            ..Reply::page(303, String::new())
        }
    }
}

/// The registered clone of a repo can no longer be used, such as when it was deleted.
/// Shown with a button to unregister the repo.
#[derive(Debug)]
struct BrokenClone {
    repo: RepoId,
    message: String,
}

impl std::fmt::Display for BrokenClone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BrokenClone {}

/// The body of a POST to `/reviewed`, sent by the page's script when a unit is marked.
#[derive(Deserialize)]
struct Mark {
    /// The review, see [`state::review_target`].
    target: String,
    /// The unit's key and hash, see [`html`].
    key: String,
    hash: String,
    reviewed: bool,
}

/// The body of a POST to `/repo/<owner>/<name>/pr/<number>/action`, sent by the page's script
/// to act on a pull request on GitHub, see [`github::act`].
#[derive(Deserialize)]
struct ActionRequest {
    action: github::Action,
    feedback: String,
    /// The commit the page reviews.
    head: String,
}

/// The response to a POST request: `/repo/<owner>/<name>/unregister`,
/// `/repo/<owner>/<name>/pr/<number>/action` or `/reviewed`.
pub fn respond_post(url: &str, body: &str) -> Reply {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    if path == "/reviewed" {
        return mark(body);
    }
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    if let ["repo", owner, name, "pr", number, "action"] = parts[..] {
        let (Some(repo), Ok(number)) = (RepoId::parse(owner, name), number.parse()) else {
            return Reply::not_found();
        };
        return act(&repo, number, body);
    }
    let ["repo", owner, name, "unregister"] = parts[..] else {
        return Reply::not_found();
    };
    let Some(repo) = RepoId::parse(owner, name) else {
        return Reply::not_found();
    };
    let result = state::load().and_then(|mut state| {
        let broken = broken_registrations(&state, &repo);
        if !broken.is_empty() {
            for key in broken {
                state.repos.remove(&key);
            }
            state::save(&state)?;
        }
        Ok(())
    });
    match result {
        Ok(()) => Reply::see_other("/"),
        Err(e) => {
            let page = Page::new("rukiew failed", Some(&repo));
            let main = format!(
                r#"<div class="failure">rukiew failed: {}</div>"#,
                escape(&format!("{e:#}"))
            );
            Reply::page(500, page.with_main(&main))
        }
    }
}

/// Record a unit as reviewed or no longer reviewed. Answered without a page, the script moves the unit.
fn mark(body: &str) -> Reply {
    let result = serde_json::from_str::<Mark>(body)
        .context("invalid request")
        .and_then(|mark| {
            let mut state = state::load()?;
            let units = state.reviews.entry(mark.target.clone()).or_default();
            if mark.reviewed {
                units.insert(mark.key, mark.hash);
            } else {
                units.remove(&mark.key);
                if units.is_empty() {
                    state.reviews.remove(&mark.target);
                }
            }
            state::save(&state)
        });
    match result {
        Ok(()) => Reply::page(204, String::new()),
        Err(e) => Reply::plain(500, format!("{e:#}")),
    }
}

/// Act on a pull request on GitHub. Answered without a page, the script shows the outcome.
fn act(repo: &RepoId, number: u64, body: &str) -> Reply {
    let result = serde_json::from_str::<ActionRequest>(body)
        .context("invalid request")
        .and_then(|r| github::act(&repo.full(), number, r.action, &r.feedback, &r.head));
    match result {
        Ok(()) => Reply::page(204, String::new()),
        Err(e) => Reply::plain(500, format!("{e:#}")),
    }
}

/// The response to a GET request.
pub fn respond(url: &str) -> Reply {
    if url.split(['?', '#']).next() == Some("/app.js") {
        return Reply {
            content_type: "text/javascript; charset=utf-8",
            ..Reply::page(200, SCRIPT.to_owned())
        };
    }
    let path = url.split(['?', '#']).next().unwrap_or(url);
    if let ["repo", owner, name, "pr", number, "checks"] =
        path.trim_matches('/').split('/').collect::<Vec<_>>()[..]
    {
        let (Some(repo), Ok(number)) = (RepoId::parse(owner, name), number.parse()) else {
            return Reply::not_found();
        };
        return checks_update(&repo, number);
    }
    let Some(view) = route(url) else {
        return Reply::not_found();
    };
    let repo = match &view {
        View::Home => None,
        View::Repo(r) | View::PullRequest(r, _) | View::Branch(r, _) => Some(r.clone()),
    };
    match render(&view) {
        Ok(page) => Reply::page(200, page.html()),
        Err(e) => {
            let page = Page::new("rukiew failed", repo.as_ref());
            let mut main = format!(
                r#"<div class="failure">rukiew failed: {}</div>"#,
                escape(&format!("{e:#}"))
            );
            if let Some(broken) = e.downcast_ref::<BrokenClone>() {
                let repos = state::load()
                    .map(|state| broken_registrations(&state, &broken.repo))
                    .unwrap_or_default();
                if !repos.is_empty() {
                    write!(
                        main,
                        r#"<form method="post" action="{}/unregister"><button class="danger">Unregister {}</button></form>"#,
                        broken.repo.href(),
                        escape(&repos.join(", ")),
                    )
                    .unwrap();
                }
            }
            Reply::page(500, page.with_main(&main))
        }
    }
}

/// The parts of a page, put together by [`Page::html`].
struct Page {
    /// Plain text for the browser tab.
    title: String,
    /// The repo the page is about, linked next to Home.
    repo: Option<RepoId>,
    /// Whether the page is the repo's own page, rather than a review within it.
    repo_active: bool,
    /// What is being shown, at the top of the left pane.
    heading: String,
    /// Below the heading in the left pane: the CI checks of a pull request.
    checks: String,
    /// `<li>` nodes of the left pane's tree.
    tree: String,
    main: String,
    css: String,
    /// The review shown, sent back when a unit is marked as reviewed, see [`state::review_target`].
    target: Option<String>,
}

impl Page {
    fn new(title: &str, repo: Option<&RepoId>) -> Page {
        Page {
            title: title.to_owned(),
            repo: repo.cloned(),
            repo_active: false,
            heading: String::new(),
            checks: String::new(),
            tree: String::new(),
            main: String::new(),
            css: String::new(),
            target: None,
        }
    }

    fn with_main(mut self, main: &str) -> String {
        self.main = main.to_owned();
        self.html()
    }

    fn html(&self) -> String {
        let home_class = if self.repo.is_none() { "active" } else { "" };
        let mut tabs = format!(r#"<a href="/" class="{home_class}">Home</a>"#);
        if let Some(repo) = &self.repo {
            let class = if self.repo_active { "active" } else { "" };
            write!(
                tabs,
                r#"<a href="{}" class="{class}" title="{}">{}</a>"#,
                repo.href(),
                escape(&repo.full()),
                escape(&repo.name),
            )
            .unwrap();
        }
        let target = match &self.target {
            Some(t) => format!(r#" data-target="{}""#, escape(t)),
            None => String::new(),
        };
        let heading = if self.heading.is_empty() {
            String::new()
        } else {
            format!(r#"<div class="title">{}</div>"#, self.heading)
        };
        format!(
            r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>{title} - rukiew</title>
<style>
{STYLE}
{css}</style>
</head>
<body>
<nav id="tree">
<div class="tabs">{tabs}</div>
{heading}
{checks}
<ul>{tree}</ul>
</nav>
<main id="review"{target}>{main}</main>
<script src="/app.js"></script>
</body>
</html>
"#,
            title = escape(&self.title),
            css = self.css,
            checks = self.checks,
            tree = self.tree,
            main = self.main,
        )
    }
}

fn render(view: &View) -> Result<Page> {
    let state = state::load()?;
    match view {
        View::Home => Ok(home(&state)),
        View::Repo(repo) => {
            let Some(dir) = clone_of(&state, repo)? else {
                return Ok(register_page(repo));
            };
            repo_page(repo, &dir)
        }
        View::PullRequest(repo, number) => {
            let Some(dir) = clone_of(&state, repo)? else {
                return Ok(register_page(repo));
            };
            let pr = github::view(&repo.full(), *number)?;
            let revisions = github::revisions(&dir, &repo.full(), &pr)?;
            let old = rukiew_core::git::load_revision(&dir, &revisions.base)?;
            let new = rukiew_core::git::load_revision(&dir, &revisions.head)?;
            let heading = format!(
                r#"<b>#{}</b> {} <a class="gh" href="{}" target="_blank" rel="noopener">GitHub ↗</a><div class="note">{} → {} by {}</div>"#,
                pr.number,
                escape(&pr.title),
                escape(&pr.url),
                escape(&pr.base_ref_name),
                escape(&pr.head_ref_name),
                escape(pr.author()),
            );
            let title = format!("#{} {}", pr.number, pr.title);
            let target = state::review_target(&repo.full(), "pr", &number.to_string());
            let mut page = review_page(&state, repo, &dir, target, title, heading, &old, &new);
            page.checks = checks_box(repo, &pr);
            page.main = format!("{}{}", pr_top(repo, &pr), page.main);
            Ok(page)
        }
        View::Branch(repo, name) => {
            let Some(dir) = clone_of(&state, repo)? else {
                return Ok(register_page(repo));
            };
            // only existing branches are passed to git
            let branches = rukiew_core::git::branches(&dir)?;
            let Some(branch) = branches.iter().find(|b| &b.name == name) else {
                bail!("there is no local branch named {name} in {}", dir.display());
            };
            let refname = format!("refs/heads/{}", branch.name);
            let base = rukiew_core::git::default_base_of(&dir, &refname)?;
            let old = rukiew_core::git::load_revision(&dir, &base)?;
            // the checked out branch includes uncommitted changes
            let (new, against) = if branch.checked_out {
                (
                    rukiew_core::git::load_working_tree(&dir)?,
                    " (working tree)",
                )
            } else {
                (rukiew_core::git::load_revision(&dir, &refname)?, "")
            };
            let heading = format!(
                r#"<b>{}</b><div class="note">merge base {} → {}{against}</div>"#,
                escape(&branch.name),
                escape(base.get(..10).unwrap_or(&base)),
                escape(&branch.name),
            );
            Ok(review_page(
                &state,
                repo,
                &dir,
                state::review_target(&repo.full(), "branch", &branch.name),
                branch.name.clone(),
                heading,
                &old,
                &new,
            ))
        }
    }
}

/// The local clone of a registered repo, `None` if the repo is not registered.
/// Fails if the registered clone no longer has a remote pointing at the repo.
fn clone_of(state: &state::State, repo: &RepoId) -> Result<Option<PathBuf>> {
    let Some((_, registered)) = state.repo(&repo.full()) else {
        return Ok(None);
    };
    let broken = |message: String| BrokenClone {
        repo: repo.clone(),
        message,
    };
    if !registered.path.is_dir() {
        return Err(broken(format!(
            "the registered clone of {} at {} no longer exists, run `rukiew --register` in its new location",
            repo.full(),
            registered.path.display()
        ))
        .into());
    }
    if let Err(e) = github::remote_for(&registered.path, &repo.full()) {
        return Err(broken(format!(
            "{e:#}, run `rukiew --register` in the clone of {} to register it again",
            repo.full()
        ))
        .into());
    }
    Ok(Some(registered.path.clone()))
}

/// The registrations to remove when unregistering `repo`: those of its clone that are broken.
/// A clone often has a repo and the user's fork of it registered, and when the clone is deleted
/// both are broken, while a removed remote only breaks its own repo.
fn broken_registrations(state: &state::State, repo: &RepoId) -> Vec<String> {
    let Some((_, registered)) = state.repo(&repo.full()) else {
        return Vec::new();
    };
    let path = &registered.path;
    state
        .repos
        .iter()
        .filter(|(key, r)| {
            &r.path == path && (!path.is_dir() || github::remote_for(path, key).is_err())
        })
        .map(|(key, _)| key.clone())
        .collect()
}

fn register_page(repo: &RepoId) -> Page {
    let mut page = Page::new(&repo.full(), Some(repo));
    page.repo_active = true;
    page.main = format!(
        r#"<section class="prs"><h2>{full} is not registered</h2><p>rukiew does not know where your local clone of <a href="https://github.com/{full}">{full}</a> is.
Run this in the clone, then refresh this page:</p><pre class="command">rukiew --register</pre>
<p class="note">If you have no clone yet: <code>git clone https://github.com/{full}.git</code></p></section>"#,
        full = escape(&repo.full()),
    );
    page
}

fn home(state: &state::State) -> Page {
    let mut page = Page::new("Home", None);
    let mut main = String::new();
    // the registered repos are still useful when GitHub can not be reached
    match github::mine() {
        Ok(mine) => {
            pr_section(&mut main, "Created by you", &mine.authored, state);
            pr_section(&mut main, "Review requested", &mine.review_requested, state);
        }
        Err(e) => write!(
            main,
            r#"<section class="prs"><h2>Pull requests</h2><div class="failure">{}</div></section>"#,
            escape(&format!("{e:#}"))
        )
        .unwrap(),
    }

    main.push_str(r#"<section class="prs"><h2>Repos</h2>"#);
    if state.repos.is_empty() {
        main.push_str(
            r#"<p class="empty">No repos are registered yet. Run <code>rukiew --register</code> in a local clone of a GitHub repo.</p>"#,
        );
    }
    let mut items = Vec::new();
    for clone in state.clones() {
        let Some(repo) = clone
            .primary
            .split_once('/')
            .and_then(|(o, n)| RepoId::parse(o, n))
        else {
            continue;
        };
        items.push(format!(
            r#"<a class="pr" href="{}"><div>{}</div><div class="note">{}</div></a>"#,
            repo.href(),
            escape(clone.primary),
            escape(&clone.path.display().to_string()),
        ));
    }
    list(&mut main, &items, Some(HOME_LIMIT));
    main.push_str("</section>");
    page.main = main;
    page
}

/// How many entries of each list on the home page are shown before the user asks for more.
/// There can be many PRs, most of them old, and many registered repos.
const HOME_LIMIT: usize = 10;

/// A list of pull requests found by searching all of GitHub, most recently updated first.
fn pr_section(out: &mut String, title: &str, prs: &[github::PullRequest], state: &state::State) {
    write!(out, r#"<section class="prs"><h2>{title}</h2>"#).unwrap();
    if prs.is_empty() {
        out.push_str(r#"<p class="empty">None.</p>"#);
    }
    let mut items = Vec::new();
    for pr in prs {
        let full = &pr.repository.name_with_owner;
        let Some(repo) = full.split_once('/').and_then(|(o, n)| RepoId::parse(o, n)) else {
            continue;
        };
        let registered = if state.repo(full).is_some() {
            ""
        } else {
            " · not registered"
        };
        let details = format!("{} · {}{registered}", escape(pr.author()), updated(pr));
        items.push(pr_link(&repo, pr, &escape(full), &details));
    }
    list(out, &items, Some(HOME_LIMIT));
    out.push_str("</section>");
}

/// A bordered list of links. Past `limit`, the rest are hidden behind a button that shows them.
fn list(out: &mut String, items: &[String], limit: Option<usize>) {
    if items.is_empty() {
        return;
    }
    let limit = limit.unwrap_or(usize::MAX);
    out.push_str(r#"<div class="list">"#);
    for (i, item) in items.iter().enumerate() {
        if i == limit {
            // hidden until shown by the button, see app.js
            out.push_str(r#"<div class="more" hidden>"#);
        }
        out.push_str(item);
    }
    if items.len() > limit {
        out.push_str("</div>");
    }
    out.push_str("</div>");
    if items.len() > limit {
        write!(
            out,
            r#"<button class="show-more">Show {} more</button>"#,
            items.len() - limit
        )
        .unwrap();
    }
}

fn pr_link(repo: &RepoId, pr: &github::PullRequest, prefix: &str, details: &str) -> String {
    let draft = if pr.is_draft {
        r#" <span class="draft">draft</span>"#
    } else {
        ""
    };
    let (class, label) = match pr.status() {
        github::Status::Merged => ("s-merged", "Merged"),
        github::Status::Draft => ("s-draft", "Draft"),
        github::Status::Failing => ("s-failing", "CI failing"),
        github::Status::Approved => ("s-approved", "Approved"),
        github::Status::Other => ("s-other", "Open"),
    };
    format!(
        r#"<a class="pr" href="{}/pr/{number}"><span class="dot {class}" title="{label}"></span><div><div><span class="num">{prefix}#{number}</span> {title}{draft}</div><div class="note">{details}</div></div></a>"#,
        repo.href(),
        number = pr.number,
        title = escape(&pr.title),
    )
}

/// The CI checks of a pull request in the left pane, kept up to date by the page's script from
/// [`checks_update`]. `data-head` is the commit the page reviews, so the script can tell when newer
/// commits are pushed.
fn checks_box(repo: &RepoId, pr: &github::PullRequest) -> String {
    format!(
        r#"<div id="checks" data-url="{}/pr/{}/checks" data-head="{}" data-open="{}" data-pending="{}">{}</div>"#,
        repo.href(),
        pr.number,
        escape(&pr.head_ref_oid),
        pr.is_open(),
        any_pending(&pr.checks),
        checks(&pr.checks),
    )
}

fn any_pending(checks: &[github::Check]) -> bool {
    checks.iter().any(|c| c.outcome == github::Outcome::Pending)
}

/// The answer to the page's script polling for a pull request's latest commit and its CI checks.
fn checks_update(repo: &RepoId, number: u64) -> Reply {
    match github::checks(&repo.full(), number) {
        Ok(head) => {
            let json = serde_json::json!({
                "head": head.head_ref_oid,
                "open": head.is_open(),
                "pending": any_pending(&head.checks),
                "html": checks(&head.checks),
            });
            Reply {
                content_type: "application/json",
                ..Reply::page(200, json.to_string())
            }
        }
        Err(e) => Reply::plain(500, format!("{e:#}")),
    }
}

/// The CI checks of a pull request, each linking to its details.
fn checks(checks: &[github::Check]) -> String {
    if checks.is_empty() {
        return String::new();
    }
    let mut out = String::from(r#"<ul class="checks">"#);
    for check in checks {
        let (class, mark, label) = match check.outcome {
            github::Outcome::Pass => ("pass", "✓", "passed"),
            github::Outcome::Fail => ("fail", "✗", "failed"),
            github::Outcome::Pending => ("pending", "●", "running"),
            github::Outcome::Skipped => ("skipped", "–", "skipped"),
        };
        let name = escape(&check.name);
        let link = match &check.url {
            Some(url) => format!(
                r#"<a href="{}" target="_blank" rel="noopener" title="{name}">{name}</a>"#,
                escape(url)
            ),
            None => format!(r#"<span title="{name}">{name}</span>"#),
        };
        write!(
            out,
            r#"<li>{link}<span class="ck {class}" title="{label}">{mark}</span></li>"#
        )
        .unwrap();
    }
    out.push_str("</ul>");
    out
}

/// The top of a pull request's review page: its description, and unless it is merged,
/// a feedback box with buttons to act on it.
fn pr_top(repo: &RepoId, pr: &github::PullRequest) -> String {
    let description = if pr.body_html.trim().is_empty() {
        r#"<p class="empty">No description provided.</p>"#
    } else {
        // rendered and sanitized by GitHub, and the page runs no scripts but rukiew's own
        &pr.body_html
    };
    let feedback = if pr.is_merged() {
        String::new()
    } else {
        format!(
            r#"<form class="feedback" data-url="{}/pr/{}/action" data-head="{}"><textarea name="feedback" rows="3" placeholder="Feedback"></textarea><div class="buttons"><button type="button" class="close" data-action="close">Close</button><button type="button" class="reject" data-action="request-changes">Reject</button><button type="button" data-action="comment">Feedback</button><button type="button" class="approve" data-action="approve">Approve</button><button type="button" class="merge" data-action="merge">Merge</button><span class="outcome"></span></div></form>"#,
            repo.href(),
            pr.number,
            escape(&pr.head_ref_oid),
        )
    };
    format!(
        r#"<section class="pr-top"><div id="new-commits" class="new-commits" hidden>New commits were pushed since this page loaded. <a href="">Refresh</a> to review them.</div><div class="description">{description}</div>{feedback}</section>"#,
    )
}

/// When a pull request was last updated, `2024-05-01T12:00:00Z` shown as `updated 2024-05-01`.
fn updated(pr: &github::PullRequest) -> String {
    format!(
        "updated {}",
        escape(pr.updated_at.get(..10).unwrap_or(&pr.updated_at))
    )
}

fn repo_page(repo: &RepoId, dir: &Path) -> Result<Page> {
    let mut page = Page::new(&repo.full(), Some(repo));
    page.repo_active = true;
    page.heading = format!(
        r#"<b>{}</b><div class="note">{}</div>"#,
        escape(&repo.full()),
        escape(&dir.display().to_string())
    );
    let mut main = String::new();

    main.push_str(r#"<section class="prs"><h2>Pull requests</h2>"#);
    match github::list(&repo.full()) {
        Ok(prs) if prs.is_empty() => main.push_str(r#"<p class="empty">None.</p>"#),
        Ok(prs) => {
            let items: Vec<String> = prs
                .iter()
                .map(|pr| {
                    let details = format!(
                        "{} · {} → {} · {}",
                        escape(pr.author()),
                        escape(&pr.head_ref_name),
                        escape(&pr.base_ref_name),
                        updated(pr),
                    );
                    pr_link(repo, pr, "", &details)
                })
                .collect();
            list(&mut main, &items, None);
        }
        // the local branches are still useful when GitHub can not be reached
        Err(e) => write!(
            main,
            r#"<div class="failure">{}</div>"#,
            escape(&format!("{e:#}"))
        )
        .unwrap(),
    }
    main.push_str("</section>");

    main.push_str(r#"<section class="prs"><h2>Branches</h2>"#);
    let branches = rukiew_core::git::branches(dir)?;
    if branches.is_empty() {
        main.push_str(r#"<p class="empty">No local branches.</p>"#);
    }
    let mut items = Vec::new();
    for branch in &branches {
        let checked_out = if branch.checked_out {
            r#" <span class="draft">checked out</span>"#
        } else {
            ""
        };
        items.push(format!(
            r#"<a class="pr" href="{}/branch/{}"><div>{}{checked_out}</div><div class="note">{} · {}</div></a>"#,
            repo.href(),
            percent_encode(&branch.name),
            escape(&branch.name),
            escape(&branch.date),
            escape(&branch.subject),
        ));
    }
    list(&mut main, &items, None);
    main.push_str("</section>");
    page.main = main;
    Ok(page)
}

#[allow(clippy::too_many_arguments)]
fn review_page(
    state: &state::State,
    repo: &RepoId,
    dir: &Path,
    target: String,
    title: String,
    heading: String,
    old: &rukiew_core::Revision,
    new: &rukiew_core::Revision,
) -> Page {
    // crate roots without a better name are named after the clone's directory, as in the CLI
    let dir_name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| repo.name.clone());
    let review = rukiew_core::diff(&dir_name, old, new);
    let reviewed = state.reviews.get(&target).cloned().unwrap_or_default();
    let rendered = html::render(&review, &reviewed);
    let mut page = Page::new(&title, Some(repo));
    page.target = Some(target);
    page.heading = heading;
    page.tree = rendered.tree;
    page.css = rendered.css;
    page.main = if review.files.is_empty() {
        r#"<p class="empty">No changes.</p>"#.to_owned()
    } else {
        rendered.main
    };
    page
}

/// Encode a branch name for a URL path, keeping its `/`s.
fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b as char);
        } else {
            write!(out, "%{b:02X}").unwrap();
        }
    }
    out
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes() {
        assert!(matches!(route("/"), Some(View::Home)));
        assert!(matches!(route("/repo/a/b"), Some(View::Repo(r)) if r.full() == "a/b"));
        assert!(matches!(
            route("/repo/a/b/pr/12"),
            Some(View::PullRequest(_, 12))
        ));
        assert!(
            matches!(route("/repo/a/b/branch/feature/x%20y"), Some(View::Branch(_, b)) if b == "feature/x y")
        );
        assert!(route("/repo/a/b/pr/x").is_none());
        assert!(route("/repo/a/..").is_none());
        assert!(route("/other").is_none());
    }

    #[test]
    fn branch_names_round_trip() {
        for name in ["main", "feature/foo", "a b#c%d", "ü"] {
            assert_eq!(percent_decode(&percent_encode(name)).as_deref(), Some(name));
        }
    }
}
