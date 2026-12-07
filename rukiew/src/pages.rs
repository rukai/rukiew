//! The pages served by rukiew:
//!
//! * `/`: the user's open pull requests on all of GitHub, and the registered repos.
//! * `/repo/<owner>/<name>`: a registered repo's most recently updated open and merged pull requests, and its local branches.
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
//! A list of pull requests shows a page of them, and fetches the next page when the user asks for
//! more, from `/mine/<authored|review-requested>?after=<cursor>` on the home page and from
//! `/repo/<owner>/<name>/prs?after=<cursor>` on a repo's page, see [`more_button`].
//! A pull request's review page keeps its CI checks up to date, and finds out about new commits,
//! by polling `/repo/<owner>/<name>/pr/<number>/checks`, see [`checks_update`].
//! The pages' script is served from `/app.js`, as the pages only run scripts served by rukiew, see `main.rs`.
//! Every page is recomputed on load, so refreshing picks up new changes.
//!
//! Requests are handled concurrently. Waiting on `gh` and `git` is async, while diffing and
//! rendering, which keep a thread busy, run on tokio's blocking threads, see [`blocking`].

use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use axum::Router;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;

use crate::html::escape;
use crate::{github, html, state};

const STYLE: &str = include_str!("style.css");
const SCRIPT: &str = include_str!("app.js");

/// What every request shares, kept for the life of rukiew.
pub struct App {
    pub github: github::Github,
}

/// The routes of every page and request rukiew serves.
pub fn router(app: App) -> Router {
    Router::new()
        .route("/", get(home))
        .route("/app.js", get(script))
        .route("/reviewed", post(mark))
        .route("/mine/{which}", get(more_mine))
        .route("/repo/{owner}/{name}", get(repo))
        .route("/repo/{owner}/{name}/prs", get(more_repo))
        .route("/repo/{owner}/{name}/unregister", post(unregister))
        .route("/repo/{owner}/{name}/pr/{number}", get(pull_request))
        .route(
            "/repo/{owner}/{name}/pr/{number}/checks",
            get(checks_update),
        )
        .route("/repo/{owner}/{name}/pr/{number}/action", post(act))
        // a branch name can contain `/`, it is percent decoded by axum
        .route("/repo/{owner}/{name}/branch/{*branch}", get(branch))
        .fallback(async || Reply::not_found())
        .with_state(Arc::new(app))
}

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

/// The parts of a URL naming a repo, and within it a pull request or a branch.
#[derive(Deserialize)]
struct Params {
    owner: String,
    name: String,
    number: Option<String>,
    branch: Option<String>,
}

impl Params {
    fn repo(&self) -> Result<RepoId, Reply> {
        RepoId::parse(&self.owner, &self.name).ok_or_else(Reply::not_found)
    }

    fn pull_request(&self) -> Result<(RepoId, u64), Reply> {
        let number = self.number.as_deref().and_then(|n| n.parse().ok());
        Ok((self.repo()?, number.ok_or_else(Reply::not_found)?))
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

    /// The answer to a request made by the pages' script: nothing, or what failed.
    fn done(result: Result<()>) -> Reply {
        match result {
            Ok(()) => Reply::page(204, String::new()),
            Err(e) => Reply::plain(500, format!("{e:#}")),
        }
    }
}

impl IntoResponse for Reply {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut response = (
            status,
            [(header::CONTENT_TYPE, self.content_type)],
            self.html,
        )
            .into_response();
        if let Some(location) = self.location.and_then(|l| l.parse().ok()) {
            response.headers_mut().insert(header::LOCATION, location);
        }
        response
    }
}

/// Run work that keeps a thread busy, such as running git synchronously or diffing, on one of
/// tokio's threads for blocking work, so other requests are still handled meanwhile.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    // so the work is traced as part of the request
    let span = tracing::Span::current();
    tokio::task::spawn_blocking(move || span.in_scope(work)).await?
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

/// The body of a POST to `/reviewed`, sent by the page's script when a unit, or every unit of a
/// file, is marked.
#[derive(Deserialize)]
struct Mark {
    /// The review, see [`state::review_target`].
    target: String,
    units: Vec<MarkedUnit>,
    reviewed: bool,
}

/// A unit's key and hash, see [`html`].
#[derive(Deserialize)]
struct MarkedUnit {
    key: String,
    hash: String,
}

/// The body of a POST to `/repo/<owner>/<name>/pr/<number>/action`, sent by the page's script
/// to act on a pull request on GitHub, see [`github::Github::act`].
#[derive(Deserialize)]
struct ActionRequest {
    action: github::Action,
    feedback: String,
    /// The commit the page reviews.
    head: String,
}

/// The query of a request for the next page of a list of pull requests, see [`more_button`].
#[derive(Deserialize)]
struct More {
    /// The cursor the page starts after.
    after: String,
}

async fn script() -> Reply {
    Reply {
        content_type: "text/javascript; charset=utf-8",
        ..Reply::page(200, SCRIPT.to_owned())
    }
}

/// Unregister the broken registrations of a repo, see [`broken_registrations`].
async fn unregister(UrlPath(params): UrlPath<Params>) -> Result<Reply, Reply> {
    let repo = params.repo()?;
    let result = async {
        let broken = broken_registrations(&state::load()?, &repo).await;
        if broken.is_empty() {
            return Ok(());
        }
        blocking(move || {
            state::update(|state| {
                for key in &broken {
                    state.repos.remove(key);
                }
            })
        })
        .await
    };
    Ok(match result.await {
        Ok(()) => Reply::see_other("/"),
        Err(e) => failure(Some(&repo), e).await,
    })
}

/// Record units as reviewed or no longer reviewed. Answered without a page, the script moves the units.
async fn mark(body: String) -> Reply {
    let result = match serde_json::from_str::<Mark>(&body).context("invalid request") {
        Ok(mark) => {
            blocking(move || {
                state::update(|state| {
                    let units = state.reviews.entry(mark.target.clone()).or_default();
                    for unit in mark.units {
                        if mark.reviewed {
                            units.insert(unit.key, unit.hash);
                        } else {
                            units.remove(&unit.key);
                        }
                    }
                    if units.is_empty() {
                        state.reviews.remove(&mark.target);
                    }
                })
            })
            .await
        }
        Err(e) => Err(e),
    };
    Reply::done(result)
}

/// Act on a pull request on GitHub. Answered without a page, the script shows the outcome.
async fn act(
    State(app): State<Arc<App>>,
    UrlPath(params): UrlPath<Params>,
    body: String,
) -> Result<Reply, Reply> {
    let (repo, number) = params.pull_request()?;
    let request = match serde_json::from_str::<ActionRequest>(&body).context("invalid request") {
        Ok(request) => request,
        Err(e) => return Ok(Reply::done(Err(e))),
    };
    // a task of its own, so leaving the page does not stop a merge halfway, before its comment
    let task = tokio::spawn(async move {
        app.github
            .act(
                &repo.full(),
                number,
                request.action,
                &request.feedback,
                &request.head,
            )
            .await
    });
    Ok(Reply::done(task.await.map_err(Into::into).and_then(|r| r)))
}

/// A page, or the page saying what failed.
async fn respond(repo: Option<&RepoId>, page: Result<Page>) -> Reply {
    match page {
        Ok(page) => Reply::page(200, page.html()),
        Err(e) => failure(repo, e).await,
    }
}

/// The page saying what failed, with a button to unregister a broken clone.
async fn failure(repo: Option<&RepoId>, e: anyhow::Error) -> Reply {
    let page = Page::new("rukiew failed", repo);
    let mut main = format!(
        r#"<div class="failure">rukiew failed: {}</div>"#,
        escape(&format!("{e:#}"))
    );
    if let Some(broken) = e.downcast_ref::<BrokenClone>() {
        let repos = match state::load() {
            Ok(state) => broken_registrations(&state, &broken.repo).await,
            Err(_) => Vec::new(),
        };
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

async fn home(State(app): State<Arc<App>>) -> Reply {
    respond(None, home_page(&app.github).await).await
}

/// The next page of a list of the user's pull requests on the home page.
async fn more_mine(
    State(app): State<Arc<App>>,
    UrlPath(which): UrlPath<String>,
    Query(more): Query<More>,
) -> Reply {
    let which = match which.as_str() {
        "authored" => github::Mine::Authored,
        "review-requested" => github::Mine::ReviewRequested,
        _ => return Reply::not_found(),
    };
    let result = async {
        let state = state::load()?;
        let page = app.github.mine(which, Some(&more.after)).await?;
        Ok((mine_items(&page.prs, &state), page.next))
    };
    more_reply(&format!("/mine/{}", which.name()), result.await)
}

/// The next page of a repo's pull requests on its page.
async fn more_repo(
    State(app): State<Arc<App>>,
    UrlPath(params): UrlPath<Params>,
    Query(more): Query<More>,
) -> Result<Reply, Reply> {
    let repo = params.repo()?;
    let result = async {
        let page = app.github.list(&repo.full(), Some(&more.after)).await?;
        Ok((repo_items(&repo, &page.prs), page.next))
    };
    Ok(more_reply(&format!("{}/prs", repo.href()), result.await))
}

/// The answer to a request for the next page of a list: the page's items, and the URL of the
/// page after it, if any. `base` is the URL of the list's pages, see [`more_url`].
fn more_reply(base: &str, result: Result<(Vec<String>, Option<String>)>) -> Reply {
    match result {
        Ok((items, next)) => {
            let json = serde_json::json!({
                "html": items.concat(),
                "next": next.map(|next| more_url(base, &next)),
            });
            Reply {
                content_type: "application/json",
                ..Reply::page(200, json.to_string())
            }
        }
        Err(e) => Reply::plain(500, format!("{e:#}")),
    }
}

async fn repo(
    State(app): State<Arc<App>>,
    UrlPath(params): UrlPath<Params>,
) -> Result<Reply, Reply> {
    let repo = params.repo()?;
    Ok(respond(Some(&repo), repo_page(&app.github, &repo).await).await)
}

async fn pull_request(
    State(app): State<Arc<App>>,
    UrlPath(params): UrlPath<Params>,
) -> Result<Reply, Reply> {
    let (repo, number) = params.pull_request()?;
    let page = pull_request_page(&app.github, &repo, number).await;
    Ok(respond(Some(&repo), page).await)
}

async fn branch(UrlPath(params): UrlPath<Params>) -> Result<Reply, Reply> {
    let repo = params.repo()?;
    let name = params.branch.clone().ok_or_else(Reply::not_found)?;
    Ok(respond(Some(&repo), branch_page(&repo, name).await).await)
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

#[tracing::instrument(name = "page: pull request", skip_all)]
async fn pull_request_page(github: &github::Github, repo: &RepoId, number: u64) -> Result<Page> {
    let state = state::load()?;
    // the clone is checked while waiting on GitHub
    let full = repo.full();
    let (dir, pr) = tokio::join!(clone_of(&state, repo), github.view(&full, number));
    let Some(dir) = dir? else {
        return Ok(register_page(repo));
    };
    let pr = pr?;
    let revisions = github::revisions(&dir, &repo.full(), &pr).await?;
    let (old, new) = tokio::try_join!(
        load_revision(&dir, revisions.base),
        load_revision(&dir, revisions.head),
    )?;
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
    let review_repo = repo.clone();
    let mut page = blocking(move || {
        Ok(review_page(
            &state,
            &review_repo,
            &dir,
            target,
            title,
            heading,
            &old,
            &new,
        ))
    })
    .await?;
    page.checks = checks_box(repo, &pr);
    page.main = format!("{}{}", pr_top(repo, &pr), page.main);
    Ok(page)
}

/// Load every file tracked at a revision of the clone at `dir`, see [`rukiew_core::git::load_revision`].
async fn load_revision(dir: &Path, rev: String) -> Result<rukiew_core::Revision> {
    let dir = dir.to_owned();
    blocking(move || Ok(rukiew_core::git::load_revision(&dir, &rev)?)).await
}

#[tracing::instrument(name = "page: branch", skip_all)]
async fn branch_page(repo: &RepoId, name: String) -> Result<Page> {
    let state = state::load()?;
    let Some(dir) = clone_of(&state, repo).await? else {
        return Ok(register_page(repo));
    };
    let repo = repo.clone();
    // only git run on the local clone and diffing, there is nothing to wait on side by side
    blocking(move || {
        // only existing branches are passed to git
        let branches = rukiew_core::git::branches(&dir)?;
        let Some(branch) = branches.iter().find(|b| b.name == name) else {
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
            &repo,
            &dir,
            state::review_target(&repo.full(), "branch", &branch.name),
            branch.name.clone(),
            heading,
            &old,
            &new,
        ))
    })
    .await
}

/// The local clone of a registered repo, `None` if the repo is not registered.
/// Fails if the registered clone no longer has a remote pointing at the repo.
#[tracing::instrument(name = "page: find clone", skip_all)]
async fn clone_of(state: &state::State, repo: &RepoId) -> Result<Option<PathBuf>> {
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
    if let Err(e) = github::remote_for(&registered.path, &repo.full()).await {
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
#[tracing::instrument(name = "page: broken registrations", skip_all)]
async fn broken_registrations(state: &state::State, repo: &RepoId) -> Vec<String> {
    let Some((_, registered)) = state.repo(&repo.full()) else {
        return Vec::new();
    };
    let path = &registered.path;
    let mut broken = Vec::new();
    for (key, r) in &state.repos {
        if &r.path == path && (!path.is_dir() || github::remote_for(path, key).await.is_err()) {
            broken.push(key.clone());
        }
    }
    broken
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

#[tracing::instrument(name = "page: home", skip_all)]
async fn home_page(github: &github::Github) -> Result<Page> {
    let state = state::load()?;
    let state = &state;
    let mut page = Page::new("Home", None);
    let mut main = String::new();
    // the registered repos are still useful when GitHub can not be reached
    let (authored, requested) = tokio::join!(
        github.mine(github::Mine::Authored, None),
        github.mine(github::Mine::ReviewRequested, None),
    );
    pr_section(
        &mut main,
        "Created by you",
        github::Mine::Authored,
        authored,
        state,
    );
    pr_section(
        &mut main,
        "Review requested",
        github::Mine::ReviewRequested,
        requested,
        state,
    );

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
    Ok(page)
}

/// How many registered repos are shown on the home page before the user asks for more.
const HOME_LIMIT: usize = 10;

/// A page of pull requests found by searching all of GitHub, most recently updated first,
/// with a button to fetch more.
fn pr_section(
    out: &mut String,
    title: &str,
    which: github::Mine,
    page: Result<github::PrPage>,
    state: &state::State,
) {
    write!(out, r#"<section class="prs"><h2>{title}</h2>"#).unwrap();
    match page {
        Ok(page) if page.prs.is_empty() => out.push_str(r#"<p class="empty">None.</p>"#),
        Ok(page) => {
            list(out, &mine_items(&page.prs, state), None);
            more_button(out, &format!("/mine/{}", which.name()), page.next);
        }
        Err(e) => write!(
            out,
            r#"<div class="failure">{}</div>"#,
            escape(&format!("{e:#}"))
        )
        .unwrap(),
    }
    out.push_str("</section>");
}

/// The entries of a list of pull requests found by searching all of GitHub.
fn mine_items(prs: &[github::PullRequest], state: &state::State) -> Vec<String> {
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
    items
}

/// The entries of a list of a repo's pull requests.
fn repo_items(repo: &RepoId, prs: &[github::PullRequest]) -> Vec<String> {
    prs.iter()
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
        .collect()
}

/// After a list of pull requests, unless it is complete, a button fetching the page after it
/// and appending it to the list, see app.js. `base` is the URL of the list's pages and `next` the
/// cursor of the next page.
fn more_button(out: &mut String, base: &str, next: Option<String>) {
    if let Some(next) = next {
        write!(
            out,
            r#"<button class="load-more" data-url="{}">Show more</button>"#,
            escape(&more_url(base, &next))
        )
        .unwrap();
    }
}

/// The URL of the page of a list starting after `cursor`.
fn more_url(base: &str, cursor: &str) -> String {
    format!("{base}?after={}", percent_encode_except(cursor, b"-._~"))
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
        r#"<a class="pr" href="{}/pr/{number}"><svg class="dot {class}" viewBox="-1 -1 22 22"><title>{label}</title><circle cx="10" cy="10" r="9" pathLength="16"/></svg><div><div><span class="num">{prefix}#{number}</span> {title}{draft}</div><div class="note">{details}</div></div></a>"#,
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
#[tracing::instrument(name = "page: checks update", skip_all)]
async fn checks_update(
    State(app): State<Arc<App>>,
    UrlPath(params): UrlPath<Params>,
) -> Result<Reply, Reply> {
    let (repo, number) = params.pull_request()?;
    Ok(match app.github.checks(&repo.full(), number).await {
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
    })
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

#[tracing::instrument(name = "page: repo", skip_all)]
async fn repo_page(github: &github::Github, repo: &RepoId) -> Result<Page> {
    let state = state::load()?;
    let Some(dir) = clone_of(&state, repo).await? else {
        return Ok(register_page(repo));
    };
    let branch_dir = dir.clone();
    let full = repo.full();
    let (prs, branches) = tokio::join!(
        github.list(&full, None),
        blocking(move || Ok(rukiew_core::git::branches(&branch_dir)?)),
    );
    let mut page = Page::new(&repo.full(), Some(repo));
    page.repo_active = true;
    page.heading = format!(
        r#"<b>{}</b><div class="note">{}</div>"#,
        escape(&repo.full()),
        escape(&dir.display().to_string())
    );
    let mut main = String::new();

    main.push_str(r#"<section class="prs"><h2>Pull requests</h2>"#);
    match prs {
        Ok(page) if page.prs.is_empty() => main.push_str(r#"<p class="empty">None.</p>"#),
        Ok(page) => {
            list(&mut main, &repo_items(repo, &page.prs), None);
            more_button(&mut main, &format!("{}/prs", repo.href()), page.next);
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
    let branches = branches?;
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

#[tracing::instrument(name = "page: review", skip_all)]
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
    percent_encode_except(text, b"-._~/")
}

/// Percent encode every byte but ASCII letters, digits and `keep`.
fn percent_encode_except(text: &str, keep: &[u8]) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || keep.contains(&b) {
            out.push(b as char);
        } else {
            write!(out, "%{b:02X}").unwrap();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_names() {
        assert_eq!(RepoId::parse("a", "b.rs").unwrap().full(), "a/b.rs");
        assert!(RepoId::parse("a", "..").is_none());
        assert!(RepoId::parse("a", "").is_none());
        assert!(RepoId::parse("a", "b c").is_none());
    }

    #[test]
    fn branch_names_are_encoded() {
        assert_eq!(percent_encode("feature/foo"), "feature/foo");
        assert_eq!(percent_encode("a b#c%d"), "a%20b%23c%25d");
        assert_eq!(percent_encode("ü"), "%C3%BC");
    }

    #[test]
    fn cursors_are_encoded() {
        assert_eq!(
            more_url("/mine/authored", "Y3Vy+c29y/MQ=="),
            "/mine/authored?after=Y3Vy%2Bc29y%2FMQ%3D%3D"
        );
    }
}
