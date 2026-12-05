//! Web GUI for rukiew.
//!
//! Starts a web server on localhost and opens the browser to it.
//! The root page is a review of the current branch, recomputed on every load,
//! so refreshing the page picks up new changes.

mod highlight;
mod html;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::Parser;
use tiny_http::{Header, Response, Server};

/// Review the current branch against main/master in the browser.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// The revision to diff against. Defaults to the merge base with main, or master if there is no main.
    #[arg(long)]
    base: Option<String>,

    /// Diff against HEAD instead of the working tree, ignoring uncommitted changes.
    #[arg(long)]
    committed: bool,

    /// The port to listen on. Defaults to any free port.
    #[arg(long, default_value_t = 0)]
    port: u16,

    /// Do not open the browser.
    #[arg(long)]
    no_open: bool,

    /// Path to the git repository.
    #[arg(default_value = ".")]
    repo: PathBuf,
}

const STYLE: &str = include_str!("style.css");
const SCRIPT: &str = include_str!("app.js");

fn main() -> Result<()> {
    let args = Args::parse();
    // fail early on a bad repository rather than on the first request
    rukiew_core::git::repo_name(&args.repo)?;

    let server = Server::http(("127.0.0.1", args.port))
        .map_err(|e| anyhow::anyhow!("failed to start the web server: {e}"))?;
    let addr = server
        .server_addr()
        .to_ip()
        .context("the web server is not listening on an IP address")?;
    let url = format!("http://{addr}/");
    println!("rukiew is serving the review at {url}");
    if !args.no_open
        && let Err(e) = open::that_detached(&url)
    {
        eprintln!("failed to open the browser: {e}");
    }
    highlight::init();

    for request in server.incoming_requests() {
        let response = match request.url() {
            "/" => match review_page(&args) {
                Ok(page) => Response::from_string(page).with_header(content_type("text/html")),
                Err(e) => Response::from_string(format!("rukiew failed: {e:#}"))
                    .with_status_code(500)
                    .with_header(content_type("text/plain")),
            },
            _ => Response::from_string("not found")
                .with_status_code(404)
                .with_header(content_type("text/plain")),
        };
        if let Err(e) = request.respond(response) {
            eprintln!("failed to respond to a request: {e}");
        }
    }
    Ok(())
}

fn content_type(mime: &str) -> Header {
    Header::from_bytes("Content-Type", format!("{mime}; charset=utf-8")).unwrap()
}

fn review_page(args: &Args) -> Result<String> {
    let repo: &Path = &args.repo;
    let base = match &args.base {
        Some(base) => base.clone(),
        None => rukiew_core::git::default_base(repo)?,
    };
    let old = rukiew_core::git::load_revision(repo, &base)?;
    let new = if args.committed {
        rukiew_core::git::load_revision(repo, "HEAD")?
    } else {
        rukiew_core::git::load_working_tree(repo)?
    };
    let repo_name = rukiew_core::git::repo_name(repo)?;
    let review = rukiew_core::diff(&repo_name, &old, &new);
    let page = html::render(&review);

    let against = if args.committed {
        "HEAD"
    } else {
        "working tree"
    };
    let main = if review.files.is_empty() {
        r#"<p class="empty">No changes.</p>"#.to_owned()
    } else {
        page.main
    };
    Ok(format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>rukiew - {repo_name}</title>
<style>
{STYLE}
{css}</style>
</head>
<body>
<nav id="tree">
<div class="title"><b>{repo_name}</b> <span class="note">{base} → {against}</span></div>
<ul>{tree}</ul>
</nav>
<main id="review">{main}</main>
<script>
{SCRIPT}</script>
</body>
</html>
"#,
        repo_name = html::escape(&repo_name),
        base = html::escape(&base),
        css = page.css,
        tree = page.tree,
    ))
}
