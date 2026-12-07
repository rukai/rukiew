//! Pull requests on GitHub, read through GitHub's GraphQL API and acted on through the GitHub CLI `gh`.
//!
//! `gh` handles authentication, so there is no login flow of our own:
//! the user only needs to have run `gh auth login`.
//! Queries are sent to the API directly with the token `gh` holds, see [`Github::graphql`]: running `gh` for
//! every query costs a process start, a token lookup and a new connection each time.
//! Every query and command names its repo explicitly as `owner/name`, so none depend on the current directory.
//! The commits of a pull request are fetched into the registered local clone with `git` when they
//! are not already there. No local refs are created and the working tree is never touched.
//!
//! Commands run as async child processes, so a page can wait on several of them at once.

use std::path::Path;
use std::process::Stdio;
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use tokio::process::Command;
use tracing::Instrument;

/// The fields of a pull request, as a GraphQL fragment named `Pr`.
/// The CI state is that of the head commit, as GitHub shows it on the pull request.
const PR_FIELDS: &str = r#"
fragment Pr on PullRequest {
  number title url isDraft state updatedAt reviewDecision headRefName baseRefName headRefOid
  author { login }
  repository { nameWithOwner }
  commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
}
"#;

/// The CI checks of a pull request, only fetched by [`Github::checks`]. Fetching every check is too
/// slow for a list of pull requests, GitHub times out, and slow enough that a review page is sent
/// without waiting for them.
const CHECK_FIELDS: &str = r#"
  checks: commits(last: 1) { nodes { commit { statusCheckRollup { contexts(first: 100) { nodes {
    __typename
    ... on CheckRun { name status conclusion detailsUrl checkSuite { workflowRun { workflow { name } } } }
    ... on StatusContext { context state targetUrl }
  } } } } } }
"#;

/// How many pull requests are fetched at a time: each list shows this many, and fetches as many
/// again when the user asks for more. Finding out the CI state of each is slow for GitHub.
const PAGE_SIZE: usize = 10;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    /// `None` for a deleted account.
    author: Option<Author>,
    pub head_ref_name: String,
    pub base_ref_name: String,
    pub head_ref_oid: String,
    pub repository: Repository,
    pub is_draft: bool,
    state: PrState,
    review_decision: Option<String>,
    pub updated_at: String,
    pub url: String,
    /// Whether CI is failing on the head commit.
    #[serde(rename = "commits", deserialize_with = "ci_failing")]
    ci_failing: bool,
    /// The description, rendered and sanitized by GitHub. Only provided by [`Github::view`].
    #[serde(rename = "bodyHTML", default)]
    pub body_html: String,
    /// The current tip of the base branch, `None` if it was deleted. Only provided by [`Github::view`].
    #[serde(rename = "baseRef", default, deserialize_with = "ref_target")]
    base_tip: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum PrState {
    Open,
    Closed,
    Merged,
}

#[derive(Debug, Deserialize)]
struct Author {
    login: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repository {
    pub name_with_owner: String,
}

/// The status of a pull request, as shown by the dot next to it in a list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Status {
    Merged,
    Draft,
    Failing,
    Approved,
    /// None of the above, such as a pull request still waiting for review.
    Other,
}

impl PullRequest {
    pub fn is_merged(&self) -> bool {
        self.state == PrState::Merged
    }

    pub fn author(&self) -> &str {
        self.author.as_ref().map_or("ghost", |a| &a.login)
    }

    /// The first that applies, in the order of [`Status`]'s variants.
    pub fn status(&self) -> Status {
        if self.state == PrState::Merged {
            Status::Merged
        } else if self.is_draft {
            Status::Draft
        } else if self.ci_failing {
            Status::Failing
        } else if self.review_decision.as_deref() == Some("APPROVED") {
            Status::Approved
        } else {
            Status::Other
        }
    }
}

/// A CI check of a pull request: a GitHub Actions job, a check run of a GitHub App, or a commit status.
#[derive(Debug, Deserialize)]
#[serde(from = "RawCheck")]
pub struct Check {
    pub name: String,
    pub url: Option<String>,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Outcome {
    Pass,
    Fail,
    /// Queued or running.
    Pending,
    /// Skipped, or finished without passing or failing.
    Skipped,
}

#[derive(Deserialize)]
#[serde(tag = "__typename")]
enum RawCheck {
    #[serde(rename_all = "camelCase")]
    CheckRun {
        name: String,
        status: String,
        conclusion: Option<String>,
        details_url: Option<String>,
        check_suite: Option<CheckSuite>,
    },
    #[serde(rename_all = "camelCase")]
    StatusContext {
        context: String,
        state: String,
        target_url: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckSuite {
    workflow_run: Option<WorkflowRun>,
}

#[derive(Deserialize)]
struct WorkflowRun {
    workflow: Workflow,
}

#[derive(Deserialize)]
struct Workflow {
    name: String,
}

impl From<RawCheck> for Check {
    fn from(raw: RawCheck) -> Check {
        match raw {
            RawCheck::CheckRun {
                name,
                status,
                conclusion,
                details_url,
                check_suite,
            } => {
                let outcome = match (status.as_str(), conclusion.as_deref()) {
                    ("COMPLETED", Some("SUCCESS")) => Outcome::Pass,
                    ("COMPLETED", Some("NEUTRAL" | "SKIPPED" | "STALE")) => Outcome::Skipped,
                    ("COMPLETED", _) => Outcome::Fail,
                    _ => Outcome::Pending,
                };
                // named as GitHub names a job: `<workflow> / <job>`
                let workflow = check_suite
                    .and_then(|s| s.workflow_run)
                    .map(|r| r.workflow.name)
                    .filter(|w| *w != name);
                Check {
                    name: match workflow {
                        Some(workflow) => format!("{workflow} / {name}"),
                        None => name,
                    },
                    url: details_url,
                    outcome,
                }
            }
            RawCheck::StatusContext {
                context,
                state,
                target_url,
            } => Check {
                name: context,
                url: target_url,
                outcome: match state.as_str() {
                    "SUCCESS" => Outcome::Pass,
                    "FAILURE" | "ERROR" => Outcome::Fail,
                    _ => Outcome::Pending,
                },
            },
        }
    }
}

#[derive(Deserialize)]
struct Nodes<T> {
    nodes: Vec<T>,
}

/// The status check rollup of the last commit in a pull request's `commits` connection.
fn head_rollup<'de, D: serde::Deserializer<'de>, R: Deserialize<'de>>(
    d: D,
) -> Result<Option<R>, D::Error> {
    #[derive(Deserialize)]
    struct CommitNode<R> {
        commit: Commit<R>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Commit<R> {
        status_check_rollup: Option<R>,
    }
    let commits = Nodes::<CommitNode<R>>::deserialize(d)?;
    Ok(commits
        .nodes
        .into_iter()
        .next_back()
        .and_then(|c| c.commit.status_check_rollup))
}

/// The commit a ref points at.
fn ref_target<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    struct Ref {
        target: Target,
    }
    #[derive(Deserialize)]
    struct Target {
        oid: String,
    }
    let r: Option<Ref> = Option::deserialize(d)?;
    Ok(r.map(|r| r.target.oid))
}

fn ci_failing<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    #[derive(Deserialize)]
    struct Rollup {
        state: String,
    }
    let rollup: Option<Rollup> = head_rollup(d)?;
    Ok(rollup.is_some_and(|r| matches!(r.state.as_str(), "FAILURE" | "ERROR")))
}

fn head_checks<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Check>, D::Error> {
    #[derive(Deserialize)]
    struct Rollup {
        contexts: Nodes<Check>,
    }
    let rollup: Option<Rollup> = head_rollup(d)?;
    Ok(rollup.map(|r| r.contexts.nodes).unwrap_or_default())
}

/// What the user can do to a pull request from its review page, see [`Github::act`].
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    /// Close without merging, leaving the feedback as a comment.
    Close,
    /// Submit a review requesting changes.
    RequestChanges,
    /// Submit a review that only comments.
    Comment,
    /// Submit a review approving it.
    Approve,
    /// Merge, leaving the feedback as a comment.
    Merge,
    /// Bring the base branch into it, as GitHub's "Update branch" button does.
    UpdateBranch,
}

/// A page of a list of pull requests, see [`PAGE_SIZE`].
pub struct PrPage {
    pub prs: Vec<PullRequest>,
    /// The cursor to fetch the next page with, `None` on the last page.
    pub next: Option<String>,
}

/// A page of a GraphQL connection of pull requests.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Connection {
    nodes: Vec<PullRequest>,
    page_info: PageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

impl From<Connection> for PrPage {
    fn from(c: Connection) -> PrPage {
        PrPage {
            prs: c.nodes,
            next: c.page_info.end_cursor.filter(|_| c.page_info.has_next_page),
        }
    }
}

/// The open pull requests on all of GitHub that concern the user, see [`Github::mine`].
#[derive(Debug, Clone, Copy)]
pub enum Mine {
    /// Created by the user.
    Authored,
    /// Requesting the user's review.
    ReviewRequested,
}

impl Mine {
    /// As named in a URL.
    pub fn name(self) -> &'static str {
        match self {
            Mine::Authored => "authored",
            Mine::ReviewRequested => "review-requested",
        }
    }
}

/// The two revisions to diff for a pull request.
pub struct Revisions {
    /// The merge base of the pull request's head and its base branch, as GitHub diffs it.
    pub base: String,
    pub head: String,
}

async fn run(program: &str, dir: Option<&Path>, args: &[&str]) -> Result<Vec<u8>> {
    let shown = args.join(" ");
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null());
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    // span names are fixed at compile time, the program is the name so gh and git calls stand apart
    let command_line = format!("{program} {shown}");
    let span = match program {
        "gh" => tracing::info_span!("gh", command = command_line),
        _ => tracing::info_span!("git", command = command_line),
    };
    let output = match command.output().instrument(span).await {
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
            "`{program} {shown}` failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

async fn git_line(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&run("git", Some(dir), args).await?)
        .trim()
        .to_owned())
}

/// The connection to GitHub's API, kept for the life of rukiew and shared by every request, so
/// connections are reused between queries and the token is only looked up once.
pub struct Github {
    client: reqwest::Client,
    /// The token `gh` is logged in with, once looked up, see [`Github::token`].
    token: Mutex<Option<String>>,
}

impl Github {
    pub fn new() -> Result<Github> {
        let client = reqwest::Client::builder()
            // GitHub refuses requests without a user agent
            .user_agent(concat!("rukiew/", env!("CARGO_PKG_VERSION")))
            .build()
            .context("failed to set up the client for GitHub's API")?;
        Ok(Github {
            client,
            token: Mutex::new(None),
        })
    }

    /// The token to call GitHub's API with, from `gh auth token`.
    /// `refresh` looks it up again, for when GitHub no longer accepts the one looked up before,
    /// such as after `gh auth refresh`.
    async fn token(&self, refresh: bool) -> Result<String> {
        if !refresh && let Some(token) = self.token.lock().unwrap().clone() {
            return Ok(token);
        }
        let out = run("gh", None, &["auth", "token"]).await?;
        let token = String::from_utf8(out)
            .context("`gh auth token` printed something other than a token")?
            .trim()
            .to_owned();
        *self.token.lock().unwrap() = Some(token.clone());
        Ok(token)
    }

    /// Run a GraphQL query, returning its `data`. The query can use the [`PR_FIELDS`] fragment.
    /// Every variable is a string.
    async fn graphql<T: for<'de> Deserialize<'de>>(
        &self,
        query: &str,
        variables: &[(&str, &str)],
    ) -> Result<T> {
        #[derive(Deserialize)]
        struct Response<T> {
            data: Option<T>,
            #[serde(default)]
            errors: Vec<Error>,
        }
        #[derive(Deserialize)]
        struct Error {
            message: String,
        }
        // GraphQL refuses a query defining a fragment it does not use
        let fragment = if query.contains("...Pr") {
            PR_FIELDS
        } else {
            ""
        };
        let body = serde_json::json!({
            "query": format!("{fragment}{query}"),
            "variables": variables
                .iter()
                .map(|(k, v)| (k.to_string(), serde_json::Value::from(*v)))
                .collect::<serde_json::Map<_, _>>(),
        });
        let send = async |token: &str| {
            self.client
                .post("https://api.github.com/graphql")
                .bearer_auth(token)
                .json(&body)
                .send()
                .await
                .context("failed to reach GitHub")
        };
        let span = tracing::info_span!("github api", status = tracing::field::Empty);
        let response = async {
            let response = send(&self.token(false).await?).await?;
            if response.status() != reqwest::StatusCode::UNAUTHORIZED {
                return Ok(response);
            }
            send(&self.token(true).await?).await
        }
        .instrument(span.clone())
        .await?;
        span.record("status", response.status().as_u16());
        let status = response.status();
        let text = response
            .text()
            .await
            .context("failed to read GitHub's response")?;
        if !status.is_success() {
            bail!("GitHub's API answered {status}: {}", text.trim());
        }
        let response: Response<T> =
            serde_json::from_str(&text).context("failed to read GitHub's response")?;
        if !response.errors.is_empty() {
            let messages: Vec<String> = response.errors.into_iter().map(|e| e.message).collect();
            bail!("GitHub's API refused the query: {}", messages.join(", "));
        }
        response.data.context("GitHub's API answered without data")
    }
}

fn split_repo(name_with_owner: &str) -> Result<(&str, &str)> {
    name_with_owner
        .split_once('/')
        .with_context(|| format!("{name_with_owner} is not of the form owner/name"))
}

/// The latest commit of a pull request and its CI checks, see [`Github::checks`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Head {
    pub head_ref_oid: String,
    state: PrState,
    #[serde(deserialize_with = "head_checks")]
    pub checks: Vec<Check>,
    merge_state_status: String,
    viewer_can_update_branch: bool,
}

impl Head {
    pub fn is_open(&self) -> bool {
        self.state == PrState::Open
    }

    /// Whether the branch is behind its base branch in a way that blocks merging, and the user
    /// can update it, see [`Action::UpdateBranch`].
    pub fn can_update_branch(&self) -> bool {
        self.merge_state_status == "BEHIND" && self.viewer_can_update_branch
    }
}

/// The last commit of a pull request and its parents, see [`Github::update_branch`].
const TIP_FIELDS: &str =
    "tip: commits(last: 1) { nodes { commit { oid parents(first: 2) { nodes { oid } } } } }";

#[derive(Deserialize)]
struct Tip {
    #[serde(deserialize_with = "last_commit")]
    tip: TipCommit,
}

#[derive(Deserialize)]
struct TipCommit {
    oid: String,
    parents: Nodes<Oid>,
}

#[derive(Deserialize)]
struct Oid {
    oid: String,
}

fn last_commit<'de, D: serde::Deserializer<'de>>(d: D) -> Result<TipCommit, D::Error> {
    #[derive(Deserialize)]
    struct CommitNode {
        commit: TipCommit,
    }
    Nodes::<CommitNode>::deserialize(d)?
        .nodes
        .pop()
        .map(|n| n.commit)
        .ok_or_else(|| serde::de::Error::custom("the pull request has no commits"))
}

impl Github {
    /// A page of the open pull requests on all of GitHub that concern the user, most recently
    /// updated first, starting after the cursor `after`.
    #[tracing::instrument(name = "github: my pull requests", skip_all)]
    pub async fn mine(&self, which: Mine, after: Option<&str>) -> Result<PrPage> {
        #[derive(Deserialize)]
        struct Data {
            search: Connection,
        }
        let search = match which {
            Mine::Authored => "is:pr is:open author:@me sort:updated-desc",
            Mine::ReviewRequested => "is:pr is:open review-requested:@me sort:updated-desc",
        };
        let mut variables = vec![("search", search)];
        variables.extend(after.map(|a| ("after", a)));
        let data: Data = self
            .graphql(
                &format!(
                    r#"
query($search: String!, $after: String) {{
  search(query: $search, type: ISSUE, first: {PAGE_SIZE}, after: $after) {{
    nodes {{ ...Pr }}
    pageInfo {{ hasNextPage endCursor }}
  }}
}}"#
                ),
                &variables,
            )
            .await?;
        Ok(data.search.into())
    }

    /// A page of the open and merged pull requests of a repo, most recently updated first,
    /// starting after the cursor `after`.
    #[tracing::instrument(name = "github: repo pull requests", skip_all)]
    pub async fn list(&self, name_with_owner: &str, after: Option<&str>) -> Result<PrPage> {
        #[derive(Deserialize)]
        struct Data {
            repository: Repo,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Repo {
            pull_requests: Connection,
        }
        let (owner, name) = split_repo(name_with_owner)?;
        let mut variables = vec![("owner", owner), ("name", name)];
        variables.extend(after.map(|a| ("after", a)));
        let data: Data = self
            .graphql(
                &format!(
                    r#"
query($owner: String!, $name: String!, $after: String) {{
  repository(owner: $owner, name: $name) {{
    pullRequests(states: [OPEN, MERGED], first: {PAGE_SIZE}, after: $after, orderBy: {{field: UPDATED_AT, direction: DESC}}) {{
      nodes {{ ...Pr }}
      pageInfo {{ hasNextPage endCursor }}
    }}
  }}
}}"#
                ),
                &variables,
            )
            .await?;
        Ok(data.repository.pull_requests.into())
    }

    /// A single pull request, with its description and the tip of its base branch, see
    /// [`Github::checks`] for its CI checks.
    #[tracing::instrument(name = "github: pull request", skip_all)]
    pub async fn view(&self, name_with_owner: &str, number: u64) -> Result<PullRequest> {
        #[derive(Deserialize)]
        struct Data {
            repository: Repo,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Repo {
            pull_request: PullRequest,
        }
        let (owner, name) = split_repo(name_with_owner)?;
        let data: Data = self
            .graphql(
                &format!(
                    r#"
query($owner: String!, $name: String!) {{
  repository(owner: $owner, name: $name) {{ pullRequest(number: {number}) {{
    ...Pr bodyHTML baseRef {{ target {{ oid }} }}
  }} }}
}}"#
                ),
                &[("owner", owner), ("name", name)],
            )
            .await?;
        Ok(data.repository.pull_request)
    }

    /// The latest commit of a pull request and its CI checks.
    #[tracing::instrument(name = "github: checks", skip_all)]
    pub async fn checks(&self, name_with_owner: &str, number: u64) -> Result<Head> {
        #[derive(Deserialize)]
        struct Data {
            repository: Repo,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Repo {
            pull_request: Head,
        }
        let (owner, name) = split_repo(name_with_owner)?;
        let data: Data = self
            .graphql(
                &format!(
                    r#"
query($owner: String!, $name: String!) {{
  repository(owner: $owner, name: $name) {{ pullRequest(number: {number}) {{
    headRefOid state mergeStateStatus viewerCanUpdateBranch {CHECK_FIELDS}
  }} }}
}}"#
                ),
                &[("owner", owner), ("name", name)],
            )
            .await?;
        Ok(data.repository.pull_request)
    }

    /// Act on a pull request, leaving `feedback` as the review's body or as a comment.
    /// Requesting changes and commenting need feedback, updating the branch ignores it, the rest do not.
    /// `head` is the commit the user reviewed: merging and updating the branch are refused when
    /// newer commits were pushed since.
    /// Returns the new head commit when the action made one.
    #[tracing::instrument(name = "github: act", skip_all)]
    pub async fn act(
        &self,
        name_with_owner: &str,
        number: u64,
        action: Action,
        feedback: &str,
        head: &str,
    ) -> Result<Option<String>> {
        let feedback = feedback.trim();
        if feedback.is_empty() && matches!(action, Action::RequestChanges | Action::Comment) {
            bail!("write some feedback first");
        }
        let number_arg = number.to_string();
        let gh = async |command: &str, extra: &[&str]| -> Result<()> {
            let mut args = vec!["pr", command, &number_arg, "--repo", name_with_owner];
            args.extend(extra);
            run("gh", None, &args).await.map(drop)
        };
        // `--flag=` so feedback starting with `-` is not taken for a flag
        let body = format!("--body={feedback}");
        let body: &[&str] = if feedback.is_empty() { &[] } else { &[&body] };
        match action {
            Action::Close => {
                let comment = format!("--comment={feedback}");
                let comment: &[&str] = if feedback.is_empty() {
                    &[]
                } else {
                    &[&comment]
                };
                gh("close", comment).await?;
            }
            Action::RequestChanges => {
                gh("review", &[&["--request-changes"], body].concat()).await?
            }
            Action::Comment => gh("review", &[&["--comment"], body].concat()).await?,
            Action::Approve => gh("review", &[&["--approve"], body].concat()).await?,
            Action::Merge => {
                let method = self.merge_method(name_with_owner).await?;
                gh("merge", &[method, "--match-head-commit", head]).await?;
                // after merging, so a failed merge leaves no comment behind
                if !feedback.is_empty() {
                    gh("comment", body)
                        .await
                        .context("merged, but failed to leave the feedback")?;
                }
            }
            Action::UpdateBranch => {
                return self
                    .update_branch(name_with_owner, number, head)
                    .await
                    .map(Some);
            }
        }
        Ok(None)
    }

    /// Merge the base branch into a pull request's branch, as GitHub's "Update branch" button does,
    /// unless commits newer than `head` were pushed. Returns the merge commit, the new head.
    /// GitHub may make the merge commit after answering, so its answer is followed by polling.
    /// The new head is only returned if it is that merge commit, a child of `head`: anything else
    /// was pushed by someone else, and the user has not reviewed it.
    #[tracing::instrument(name = "github: update branch", skip_all)]
    async fn update_branch(
        &self,
        name_with_owner: &str,
        number: u64,
        head: &str,
    ) -> Result<String> {
        #[derive(Deserialize)]
        struct Data<T> {
            repository: Repo<T>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Repo<T> {
            pull_request: T,
        }
        #[derive(Deserialize)]
        struct Id {
            id: String,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Mutation {
            update_pull_request_branch: Updated,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Updated {
            pull_request: Tip,
        }
        let (owner, name) = split_repo(name_with_owner)?;
        let pr_query = |fields: &str| {
            format!(
                r#"
query($owner: String!, $name: String!) {{
  repository(owner: $owner, name: $name) {{ pullRequest(number: {number}) {{ {fields} }} }}
}}"#
            )
        };
        let id: Data<Id> = self
            .graphql(&pr_query("id"), &[("owner", owner), ("name", name)])
            .await?;
        let updated: Mutation = self
            .graphql(
                &format!(
                    r#"
mutation($id: ID!, $head: GitObjectID!) {{
  updatePullRequestBranch(input: {{ pullRequestId: $id, expectedHeadOid: $head, updateMethod: MERGE }}) {{
    pullRequest {{ {TIP_FIELDS} }}
  }}
}}"#
                ),
                &[("id", &id.repository.pull_request.id), ("head", head)],
            )
            .await?;
        let mut tip = updated.update_pull_request_branch.pull_request.tip;
        for _ in 0..20 {
            if tip.oid != head {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let data: Data<Tip> = self
                .graphql(&pr_query(TIP_FIELDS), &[("owner", owner), ("name", name)])
                .await?;
            tip = data.repository.pull_request.tip;
        }
        if tip.oid == head {
            bail!("GitHub accepted the update, but has not updated the branch yet");
        }
        if !tip.parents.nodes.iter().any(|p| p.oid == head) {
            bail!(
                "the branch was updated, but other commits were pushed too, refresh to review them"
            );
        }
        Ok(tip.oid)
    }

    /// The `gh pr merge` flag for the merge method GitHub offers the user first on the repo.
    #[tracing::instrument(name = "github: merge method", skip_all)]
    async fn merge_method(&self, name_with_owner: &str) -> Result<&'static str> {
        #[derive(Deserialize)]
        struct Data {
            repository: Repo,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Repo {
            viewer_default_merge_method: String,
        }
        let (owner, name) = split_repo(name_with_owner)?;
        let data: Data = self
            .graphql(
                r#"
query($owner: String!, $name: String!) {
  repository(owner: $owner, name: $name) { viewerDefaultMergeMethod }
}"#,
                &[("owner", owner), ("name", name)],
            )
            .await?;
        Ok(match data.repository.viewer_default_merge_method.as_str() {
            "SQUASH" => "--squash",
            "REBASE" => "--rebase",
            _ => "--merge",
        })
    }

    /// Whether a repo is a fork of another repo on GitHub.
    #[tracing::instrument(name = "github: is fork", skip_all)]
    pub async fn is_fork(&self, name_with_owner: &str) -> Result<bool> {
        #[derive(Deserialize)]
        struct Data {
            repository: Repo,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Repo {
            is_fork: bool,
        }
        let (owner, name) = split_repo(name_with_owner)?;
        let data: Data = self
            .graphql(
                r#"
query($owner: String!, $name: String!) {
  repository(owner: $owner, name: $name) { isFork }
}"#,
                &[("owner", owner), ("name", name)],
            )
            .await?;
        Ok(data.repository.is_fork)
    }
}

/// Make the commits of a pull request, as given by [`Github::view`], available in the local clone at `dir`,
/// fetching them if needed.
#[tracing::instrument(name = "github: pull request revisions", skip_all)]
pub async fn revisions(dir: &Path, name_with_owner: &str, pr: &PullRequest) -> Result<Revisions> {
    let base_tip = pr.base_tip.as_deref().with_context(|| {
        format!(
            "the base branch {} was not found on GitHub",
            pr.base_ref_name
        )
    })?;
    let head = pr.head_ref_oid.as_str();

    let (has_base, has_head) = tokio::join!(has_commit(dir, base_tip), has_commit(dir, head));
    if !has_base || !has_head {
        let remote = remote_for(dir, name_with_owner).await?;
        let base_ref = format!("refs/heads/{}", pr.base_ref_name);
        let head_ref = format!("refs/pull/{}/head", pr.number);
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
        )
        .await?;
        for oid in [base_tip, head] {
            if !has_commit(dir, oid).await {
                bail!("commit {oid} is not available after fetching from {remote}");
            }
        }
    }
    let base = git_line(dir, &["merge-base", base_tip, head]).await?;
    Ok(Revisions {
        base,
        head: head.to_owned(),
    })
}

async fn has_commit(dir: &Path, oid: &str) -> bool {
    Command::new("git")
        .args(["cat-file", "-e", &format!("{oid}^{{commit}}")])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}

/// Each git remote of the clone at `dir` that points at a GitHub repo, as (remote, `owner/name`).
#[tracing::instrument(name = "git: remotes", skip_all)]
pub async fn remotes(dir: &Path) -> Result<Vec<(String, String)>> {
    let listing = git_line(dir, &["remote", "-v"]).await?;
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
#[tracing::instrument(name = "git: remote for repo", skip_all)]
pub async fn remote_for(dir: &Path, name_with_owner: &str) -> Result<String> {
    remotes(dir)
        .await?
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
