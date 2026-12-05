use std::io::Write;
use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;

/// Structurally diff the current branch against main/master.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// The revision to diff against. Defaults to the merge base with main, or master if there is no main.
    #[arg(long)]
    base: Option<String>,

    /// Diff against HEAD instead of the working tree, ignoring uncommitted changes.
    #[arg(long)]
    committed: bool,

    /// Path to the git repository.
    #[arg(default_value = ".")]
    repo: PathBuf,
}

fn main() -> Result<()> {
    let args = Args::parse();

    let base = match args.base {
        Some(base) => base,
        None => rukiew::git::default_base(&args.repo)?,
    };
    let old = rukiew::git::load_revision(&args.repo, &base)?;
    let new = if args.committed {
        rukiew::git::load_revision(&args.repo, "HEAD")?
    } else {
        rukiew::git::load_working_tree(&args.repo)?
    };

    let review = rukiew::diff(&rukiew::git::repo_name(&args.repo)?, &old, &new);
    let mut stdout = std::io::stdout().lock();
    match stdout.write_all(rukiew::text::render(&review).as_bytes()) {
        // the reader went away, such as `rukiew | head`
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        result => Ok(result?),
    }
}
