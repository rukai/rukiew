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
    let mut repos: Vec<String> = github::remotes(&root)?
        .into_iter()
        .map(|(_, repo)| repo)
        .collect();
    repos.sort_by_key(|r| r.to_lowercase());
    repos.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    if repos.is_empty() {
        bail!(
            "{} has no git remote pointing at a GitHub repo, add one with `git remote add`",
            root.display()
        );
    }

    let mut state = state::load()?;
    for repo in repos {
        let previous = state
            .repo(&repo)
            .map(|(key, r)| (key.to_owned(), r.path.clone()));
        if let Some((key, _)) = &previous {
            state.repos.remove(key);
        }
        state
            .repos
            .insert(repo.clone(), state::RepoState { path: root.clone() });
        match previous {
            Some((_, old)) if old != root => println!(
                "registered {} as the local clone of {repo}, replacing {}",
                root.display(),
                old.display()
            ),
            _ => println!("registered {} as the local clone of {repo}", root.display()),
        }
    }
    state::save(&state)?;
    println!("saved to {}", state::path()?.display());
    Ok(())
}
