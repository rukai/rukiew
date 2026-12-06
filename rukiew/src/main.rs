//! Web GUI for rukiew.
//!
//! `rukiew` starts a web server on localhost and opens the browser to it, see [`pages`] for what it serves.
//! `rukiew --register` records the local clone of a GitHub repo, so its pull requests and branches can be reviewed.
//! `rukiew --trace FILE` records where the time of every request goes, see [`Args::trace`].

mod github;
mod highlight;
mod html;
mod pages;
mod state;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use axum::extract::{DefaultBodyLimit, Request};
use axum::http::{HeaderMap, HeaderValue, Method, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use clap::Parser;
use tracing::Instrument;

/// Review GitHub pull requests and local branches in the browser.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Register the git repository at PATH, the current directory by default, as the local clone
    /// of the GitHub repos its remotes point at, then exit.
    #[arg(long, value_name = "PATH", num_args = 0..=1, default_missing_value = ".")]
    register: Option<PathBuf>,

    /// The port to listen on. Pass 0 to use any free port.
    #[arg(long, default_value_t = 34195)]
    port: u16,

    /// Do not open the browser.
    #[arg(long)]
    no_open: bool,

    /// Record a timeline of every request, with the `gh` and `git` commands it ran and each step of
    /// diffing and rendering, to FILE as a Chrome trace. Open FILE in https://ui.perfetto.dev.
    /// The trace is complete once rukiew is stopped, such as with Ctrl+C.
    #[arg(long, value_name = "FILE")]
    trace: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    // kept until rukiew stops, when it finishes writing the trace
    let _trace = args.trace.as_deref().map(start_trace);
    if let Some(path) = &args.register {
        return register(path).await;
    }

    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", args.port)).await {
        Ok(listener) => listener,
        // most likely rukiew is already running, such as the systemd service, so use that one
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && !args.no_open => {
            let url = format!("http://127.0.0.1:{}/", args.port);
            eprintln!(
                "port {} is already in use, not starting a new service, just opening {url} in the browser",
                args.port
            );
            open::that_detached(&url).context("failed to open the browser")?;
            return Ok(());
        }
        Err(e) => return Err(e).context("failed to start the web server"),
    };
    let addr = listener.local_addr()?;
    let url = format!("http://{addr}/");
    println!("rukiew is serving at {url}");
    if !args.no_open
        && let Err(e) = open::that_detached(&url)
    {
        eprintln!("failed to open the browser: {e}");
    }
    highlight::init();

    let app = pages::router(pages::App {
        github: github::Github::new()?,
    })
    .layer(middleware::from_fn(guard))
    // the bodies sent by rukiew's pages are small
    .layer(DefaultBodyLimit::max(1 << 20))
    .layer(middleware::from_fn(trace_request));
    axum::serve(listener, app)
        .with_graceful_shutdown(stopped())
        .await
        .context("the web server failed")
}

/// Record spans to a Chrome trace at `path` until the returned guard is dropped.
fn start_trace(path: &Path) -> tracing_chrome::FlushGuard {
    use tracing_subscriber::layer::SubscriberExt;

    let (layer, guard) = tracing_chrome::ChromeLayerBuilder::new()
        .file(path)
        .include_args(true)
        // a request's spans hop between threads as it waits, so each request gets its own track
        .trace_style(tracing_chrome::TraceStyle::Async)
        // Perfetto puts a request's spans on one track only if they share a category, which
        // otherwise is the module each span is in
        .category_fn(Box::new(|_| "rukiew".to_owned()))
        .build();
    tracing::subscriber::set_global_default(tracing_subscriber::registry().with(layer))
        .expect("no other subscriber is set");
    eprintln!("recording a trace to {}", path.display());
    guard
}

/// The span that every step of handling a request is recorded under.
async fn trace_request(request: Request, next: Next) -> Response {
    let span = tracing::info_span!(
        "request",
        method = %request.method(),
        path = request.uri().path(),
        status = tracing::field::Empty,
    );
    async move {
        let response = next.run(request).await;
        tracing::Span::current().record("status", response.status().as_u16());
        response
    }
    .instrument(span)
    .await
}

/// Resolves when rukiew is asked to stop, by Ctrl+C or by systemd, so the server shuts down
/// cleanly and the trace is finished.
async fn stopped() {
    let interrupt = tokio::signal::ctrl_c();
    let terminate = async {
        #[cfg(unix)]
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
            return;
        }
        std::future::pending::<()>().await
    };
    tokio::select! {
        _ = interrupt => {}
        _ = terminate => {}
    }
}

/// Refuse POSTs from other websites, and restrict what pages can load, see [`CONTENT_SECURITY_POLICY`].
async fn guard(request: Request, next: Next) -> Response {
    let mut response = if request.method() == Method::POST && !same_origin(request.headers()) {
        pages::Reply::plain(403, "requests from other websites are refused".to_owned())
            .into_response()
    } else {
        next.run(request).await
    };
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    );
    response
}

/// Pages show pull request descriptions written by anyone, as HTML rendered and sanitized by GitHub.
/// In case anything slips through, only scripts served by rukiew run, so nothing else can use
/// rukiew to act on GitHub as the user. Images and videos in descriptions are hosted by GitHub.
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; \
style-src 'self' 'unsafe-inline'; img-src 'self' https: data:; media-src https:; \
form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

/// Whether a request was sent by rukiew's own pages.
/// Any website can make the browser POST to localhost, but the browser always says where it came from.
fn same_origin(headers: &HeaderMap) -> bool {
    let value = |name| headers.get(name).and_then(|v| v.to_str().ok());
    match (value(header::ORIGIN), value(header::HOST)) {
        (Some(origin), Some(host)) => origin == format!("http://{host}"),
        _ => false,
    }
}

/// Record the repository at `path` as the local clone of every GitHub repo its remotes point at.
async fn register(path: &Path) -> Result<()> {
    let root = rukiew_core::git::toplevel(path)
        .with_context(|| format!("{} is not in a git repository", path.display()))?;
    // (remote, repo), one per repo: the origin remote if it is one of several pointing at the same repo
    let mut remotes = github::remotes(&root).await?;
    remotes.sort_by_key(|(remote, repo)| (repo.to_lowercase(), remote != "origin", remote.clone()));
    remotes.dedup_by(|a, b| a.1.eq_ignore_ascii_case(&b.1));
    if remotes.is_empty() {
        bail!(
            "{} has no git remote pointing at a GitHub repo, add one with `git remote add`",
            root.display()
        );
    }
    // which are forks decides which repo the clone is listed as, ask GitHub about all of them at once
    let github = std::sync::Arc::new(github::Github::new()?);
    let lookups: Vec<_> = remotes
        .iter()
        .map(|(_, repo)| {
            let (repo, github) = (repo.clone(), github.clone());
            tokio::spawn(async move { github.is_fork(&repo).await })
        })
        .collect();
    let mut forks: Vec<Option<bool>> = Vec::new();
    for (lookup, (_, repo)) in lookups.into_iter().zip(&remotes) {
        forks.push(match lookup.await? {
            Ok(fork) => Some(fork),
            Err(e) => {
                eprintln!("could not find out whether {repo} is a fork: {e:#}");
                None
            }
        });
    }

    let mut state = state::load()?;
    // repos registered to this clone whose remote has since been removed
    let stale: Vec<String> = state
        .repos
        .iter()
        .filter(|(key, r)| {
            r.path == root
                && !remotes
                    .iter()
                    .any(|(_, repo)| repo.eq_ignore_ascii_case(key))
        })
        .map(|(key, _)| key.clone())
        .collect();
    for key in stale {
        state.repos.remove(&key);
        println!(
            "unregistered {key}, {} no longer has a remote pointing at it",
            root.display()
        );
    }
    for ((remote, repo), is_fork) in remotes.into_iter().zip(forks) {
        let previous = state
            .repo(&repo)
            .map(|(key, r)| (key.to_owned(), r.path.clone()));
        if let Some((key, _)) = &previous {
            state.repos.remove(key);
        }
        let fork_note = if is_fork == Some(true) {
            ", a fork"
        } else {
            ""
        };
        match &previous {
            Some((_, old)) if *old != root => println!(
                "registered {} as the local clone of {repo} (remote {remote}{fork_note}), replacing {}",
                root.display(),
                old.display()
            ),
            _ => println!(
                "registered {} as the local clone of {repo} (remote {remote}{fork_note})",
                root.display()
            ),
        }
        state.repos.insert(
            repo,
            state::RepoState {
                path: root.clone(),
                remote: Some(remote),
                is_fork,
                other: Default::default(),
            },
        );
    }
    state::save(&state)?;
    println!("saved to {}", state::path()?.display());
    Ok(())
}
