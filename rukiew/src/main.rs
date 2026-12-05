//! Web GUI for rukiew.
//!
//! `rukiew` starts a web server on localhost and opens the browser to it, see [`pages`] for what it serves.
//! `rukiew --register` records the local clone of a GitHub repo, so its pull requests and branches can be reviewed.

mod github;
mod highlight;
mod html;
mod pages;
mod state;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Parser;
use tiny_http::{Header, Response, Server};

/// Review GitHub pull requests and local branches in the browser.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Register the git repository at PATH, the current directory by default, as the local clone
    /// of the GitHub repos its remotes point at, then exit.
    #[arg(long, value_name = "PATH", num_args = 0..=1, default_missing_value = ".")]
    register: Option<PathBuf>,

    /// The port to listen on. Defaults to any free port.
    #[arg(long, default_value_t = 0)]
    port: u16,

    /// Do not open the browser.
    #[arg(long)]
    no_open: bool,
}

fn main() -> Result<()> {
    let args = Args::parse();
    if let Some(path) = &args.register {
        return register(path);
    }

    let server = Server::http(("127.0.0.1", args.port))
        .map_err(|e| anyhow::anyhow!("failed to start the web server: {e}"))?;
    let addr = server
        .server_addr()
        .to_ip()
        .context("the web server is not listening on an IP address")?;
    let url = format!("http://{addr}/");
    println!("rukiew is serving at {url}");
    if !args.no_open
        && let Err(e) = open::that_detached(&url)
    {
        eprintln!("failed to open the browser: {e}");
    }
    highlight::init();

    for request in server.incoming_requests() {
        let (status, html) = pages::respond(request.url());
        let header = Header::from_bytes("Content-Type", "text/html; charset=utf-8").unwrap();
        let response = Response::from_string(html)
            .with_status_code(status)
            .with_header(header);
        if let Err(e) = request.respond(response) {
            eprintln!("failed to respond to a request: {e}");
        }
    }
    Ok(())
}

/// Record the repository at `path` as the local clone of every GitHub repo its remotes point at.
fn register(path: &Path) -> Result<()> {
    let root = rukiew_core::git::toplevel(path)
        .with_context(|| format!("{} is not in a git repository", path.display()))?;
    // (remote, repo), one per repo: the origin remote if it is one of several pointing at the same repo
    let mut remotes = github::remotes(&root)?;
    remotes.sort_by_key(|(remote, repo)| (repo.to_lowercase(), remote != "origin", remote.clone()));
    remotes.dedup_by(|a, b| a.1.eq_ignore_ascii_case(&b.1));
    if remotes.is_empty() {
        bail!(
            "{} has no git remote pointing at a GitHub repo, add one with `git remote add`",
            root.display()
        );
    }
    // which are forks decides which repo the clone is listed as, ask GitHub about all of them at once
    let forks: Vec<Option<bool>> = std::thread::scope(|s| {
        let lookups: Vec<_> = remotes
            .iter()
            .map(|(_, repo)| s.spawn(move || github::is_fork(repo)))
            .collect();
        lookups
            .into_iter()
            .zip(&remotes)
            .map(|(lookup, (_, repo))| match lookup.join().unwrap() {
                Ok(fork) => Some(fork),
                Err(e) => {
                    eprintln!("could not find out whether {repo} is a fork: {e:#}");
                    None
                }
            })
            .collect()
    });

    let mut state = state::load()?;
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
