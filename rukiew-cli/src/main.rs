use std::io::{IsTerminal, Write};
use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, ValueEnum};
use rukiew_core::text::Style;

#[derive(Clone, Copy, ValueEnum)]
enum Color {
    /// Color when writing to a terminal and `NO_COLOR` is not set.
    Auto,
    Always,
    Never,
}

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

    /// When to color the output.
    #[arg(long, value_enum, default_value_t = Color::Auto)]
    color: Color,

    /// Path to the git repository.
    #[arg(default_value = ".")]
    repo: PathBuf,
}

fn main() -> Result<()> {
    let args = Args::parse();

    let base = match args.base {
        Some(base) => base,
        None => rukiew_core::git::default_base(&args.repo)?,
    };
    let old = rukiew_core::git::load_revision(&args.repo, &base)?;
    let new = if args.committed {
        rukiew_core::git::load_revision(&args.repo, "HEAD")?
    } else {
        rukiew_core::git::load_working_tree(&args.repo)?
    };

    let review = rukiew_core::diff(&rukiew_core::git::repo_name(&args.repo)?, &old, &new);
    let mut stdout = std::io::stdout().lock();
    let color = match args.color {
        Color::Always => true,
        Color::Never => false,
        Color::Auto => {
            stdout.is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
        }
    };
    let style = if color { Style::Ansi } else { Style::Plain };
    match stdout.write_all(rukiew_core::text::render_styled(&review, style).as_bytes()) {
        // the reader went away, such as `rukiew-cli | head`
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        result => Ok(result?),
    }
}
