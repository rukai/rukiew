//! rukiew - structural diffing of Rust code for code review.
//!
//! The library takes two [`Revision`]s of a repository and produces a [`Review`]:
//! a structured diff organized by file, then by module, then by module item.
//! The caller decides how to display it, [`text::render`] formats it in the
//! textual format used by the CLI and the test cases.
//!
//! ```no_run
//! let repo = std::path::Path::new(".");
//! let base = rukiew_core::git::default_base(repo)?;
//! let old = rukiew_core::git::load_revision(repo, &base)?;
//! let new = rukiew_core::git::load_revision(repo, "HEAD")?;
//! let review = rukiew_core::diff(&rukiew_core::git::repo_name(repo)?, &old, &new);
//! print!("{}", rukiew_core::text::render(&review));
//! # Ok::<(), rukiew_core::git::GitError>(())
//! ```

mod elide;
pub mod git;
mod input;
mod items;
mod lcs;
mod lexer;
mod model;
mod modules;
mod render;
mod scope;
mod syntax;
pub mod text;
mod textdiff;
mod tokendiff;
mod words;

use std::collections::{BTreeMap, BTreeSet, HashMap};

pub use input::Revision;
pub use model::*;

use items::{Class, classify_all};
use modules::{ModSrc, ParsedFile};
use scope::{Plan, Status, World, match_items};

struct Parsed {
    files: BTreeMap<String, ParsedFile>,
    errors: BTreeMap<String, String>,
}

#[tracing::instrument(name = "diff: parse revision", skip_all)]
fn parse_revision(rev: &Revision) -> Parsed {
    let mut files = BTreeMap::new();
    let mut errors = BTreeMap::new();
    for (path, contents) in rev.files() {
        if !path.ends_with(".rs") {
            continue;
        }
        let result = std::str::from_utf8(contents)
            .map_err(|e| e.to_string())
            .and_then(modules::parse_rust);
        match result {
            Ok(f) => {
                files.insert(path.to_owned(), f);
            }
            Err(e) => {
                errors.insert(path.to_owned(), e);
            }
        }
    }
    Parsed { files, errors }
}

fn items_of<'a>(m: Option<&ModSrc<'a>>) -> Vec<items::Item<'a>> {
    m.map(|m| classify_all(m.src, m.elems, true))
        .unwrap_or_default()
}

fn parent_path(p: &ModulePath) -> Option<ModulePath> {
    if p.segments.is_empty() {
        return None;
    }
    let mut parent = p.clone();
    parent.segments.pop();
    Some(parent)
}

/// Diff two revisions of a repository.
///
/// `repo_name` is the name of the repository's root directory.
/// It is used to name crate roots that have no better name, see the readme's
/// "Crate names" section.
///
/// Diffing never fails as a whole: a file that cannot be processed is
/// reported as [`FileContent::Error`] alongside a plain text diff.
#[tracing::instrument(name = "diff", skip_all)]
pub fn diff(repo_name: &str, old: &Revision, new: &Revision) -> Review {
    let old_parsed = parse_revision(old);
    let new_parsed = parse_revision(new);
    let old_mods = modules::build(old, &old_parsed.files, repo_name);
    let new_mods = modules::build(new, &new_parsed.files, repo_name);

    let all_paths: BTreeSet<ModulePath> = old_mods.keys().chain(new_mods.keys()).cloned().collect();
    let mut plans: BTreeMap<ModulePath, Plan> = BTreeMap::new();
    for path in &all_paths {
        let plan = match_items(
            items_of(old_mods.get(path)),
            items_of(new_mods.get(path)),
            true,
        );
        plans.insert(path.clone(), plan);
    }

    // renamed modules: a path only in the old revision with identical contents to a path only in the new one
    let old_only: Vec<&ModulePath> = old_mods
        .keys()
        .filter(|p| !new_mods.contains_key(*p))
        .collect();
    let new_only: Vec<&ModulePath> = new_mods
        .keys()
        .filter(|p| !old_mods.contains_key(*p))
        .collect();
    let mut renamed_from: BTreeMap<ModulePath, ModulePath> = BTreeMap::new();
    let mut used_new = BTreeSet::new();
    for o in &old_only {
        for n in &new_only {
            if used_new.contains(*n) {
                continue;
            }
            let plan = match_items(items_of(old_mods.get(*o)), items_of(new_mods.get(*n)), true);
            let identical = !plan.has_changes() && !(plan.old.is_empty() && plan.new.is_empty());
            if identical {
                used_new.insert((*n).clone());
                renamed_from.insert((*n).clone(), (*o).clone());
                plans.remove(*o);
                plans.insert((*n).clone(), plan);
                break;
            }
        }
    }
    for (n, o) in &renamed_from {
        if let Some(parent) = parent_path(o)
            && let Some(plan) = plans.get_mut(&parent)
        {
            let name = o.segments.last().unwrap();
            for e in &mut plan.entries {
                if e.status == Status::Removed
                    && let Some(i) = e.old
                    && matches!(plan.old[i].kind, ItemKind::Module | ItemKind::ModuleDecl)
                    && plan.old[i].ident.as_deref() == Some(name)
                {
                    e.status = Status::Hidden;
                }
            }
        }
        if let Some(parent) = parent_path(n)
            && let Some(plan) = plans.get_mut(&parent)
        {
            let name = n.segments.last().unwrap();
            for e in &mut plan.entries {
                if e.status == Status::Added
                    && let Some(i) = e.new
                    && matches!(plan.new[i].kind, ItemKind::Module | ItemKind::ModuleDecl)
                    && plan.new[i].ident.as_deref() == Some(name)
                {
                    e.status = Status::Hidden;
                }
            }
        }
    }

    // moved items: removed from one module and added to another with an identical definition
    let movable = |it: &items::Item| {
        it.class == Class::Unordered
            && it.ident.is_some()
            && !matches!(
                it.kind,
                ItemKind::Impl | ItemKind::Module | ItemKind::ModuleDecl | ItemKind::Other
            )
    };
    let mut removed_by_key: HashMap<String, Vec<(ModulePath, usize)>> = HashMap::new();
    for (path, plan) in &plans {
        for (i, e) in plan.entries.iter().enumerate() {
            if e.status == Status::Removed && movable(&plan.old[e.old.unwrap()]) {
                removed_by_key
                    .entry(plan.old[e.old.unwrap()].key.clone())
                    .or_default()
                    .push((path.clone(), i));
            }
        }
    }
    let mut moves: Vec<(ModulePath, usize, ModulePath, usize)> = Vec::new();
    for (path, plan) in &plans {
        for (i, e) in plan.entries.iter().enumerate() {
            if e.status != Status::Added || !movable(&plan.new[e.new.unwrap()]) {
                continue;
            }
            let key = &plan.new[e.new.unwrap()].key;
            if let Some(list) = removed_by_key.get_mut(key)
                && let Some(pos) = list.iter().position(|(p, _)| p != path)
            {
                let (from, ri) = list.remove(pos);
                moves.push((from, ri, path.clone(), i));
            }
        }
    }
    for (from, ri, to, ai) in moves {
        let old_path = renamed_from.get(&from).cloned().unwrap_or(from.clone());
        plans.get_mut(&from).unwrap().entries[ri].status = Status::MovedAway;
        plans.get_mut(&to).unwrap().entries[ai].status = Status::MovedIn(old_path);
    }

    // an inline module changed if anything within it changed
    let mut paths: Vec<ModulePath> = plans.keys().cloned().collect();
    paths.sort_by_key(|p| std::cmp::Reverse(p.segments.len()));
    let mut changed: BTreeMap<ModulePath, bool> = BTreeMap::new();
    for path in &paths {
        let mut upgrades = Vec::new();
        let plan = &plans[path];
        for (i, e) in plan.entries.iter().enumerate() {
            if e.status == Status::Unchanged
                && let Some(n) = e.new
                && plan.new[n].kind == ItemKind::Module
                && let Some(name) = &plan.new[n].ident
            {
                let mut child = path.clone();
                child.segments.push(name.clone());
                if changed.get(&child).copied().unwrap_or(false) {
                    upgrades.push(i);
                }
            }
        }
        let plan = plans.get_mut(path).unwrap();
        for i in upgrades {
            plan.entries[i].status = Status::Modified;
        }
        changed.insert(path.clone(), plan.has_changes());
    }

    let error_files: BTreeSet<&String> = old_parsed
        .errors
        .keys()
        .chain(new_parsed.errors.keys())
        .collect();
    let world = World { plans };

    let mut files: Vec<FileDiff> = Vec::new();
    for (path, plan) in &world.plans {
        let (src, change) = match (new_mods.get(path), old_mods.get(path)) {
            (Some(n), Some(_)) => (n, ModuleChange::Modified),
            (Some(n), None) => match renamed_from.get(path) {
                Some(o) => (n, ModuleChange::Renamed { old: o.clone() }),
                None => (n, ModuleChange::Added),
            },
            (None, Some(o)) => (o, ModuleChange::Removed),
            (None, None) => continue,
        };
        if src.inline || error_files.contains(&src.file.to_owned()) {
            continue;
        }
        if change == ModuleChange::Modified && !plan.has_changes() {
            continue;
        }
        let scope = tracing::info_span!("diff: module", file = src.file)
            .in_scope(|| world.render_module_scope(path));
        let header = module_header(path, &change);
        let file_change = match (old.get(src.file).is_some(), new.get(src.file).is_some()) {
            (false, true) => FileChange::Added,
            (true, false) => FileChange::Removed,
            _ => FileChange::Modified,
        };
        files.push(FileDiff {
            path: src.file.to_owned(),
            change: file_change,
            content: FileContent::Rust(ModuleDiff {
                path: path.clone(),
                change,
                header,
                scope,
            }),
            lines: LineCounts::default(),
        });
    }

    for path in error_files {
        let message = new_parsed
            .errors
            .get(path)
            .or_else(|| old_parsed.errors.get(path))
            .cloned()
            .unwrap_or_default();
        let o = old
            .get(path)
            .map(String::from_utf8_lossy)
            .unwrap_or_default();
        let n = new
            .get(path)
            .map(String::from_utf8_lossy)
            .unwrap_or_default();
        files.push(FileDiff {
            path: path.clone(),
            change: file_change(old, new, path),
            content: FileContent::Error {
                message,
                rows: textdiff::diff(&o, &n),
            },
            lines: LineCounts::default(),
        });
    }

    let all_files: BTreeSet<&str> = old
        .files()
        .map(|(p, _)| p)
        .chain(new.files().map(|(p, _)| p))
        .collect();
    for path in all_files {
        if path.ends_with(".rs") || old.get(path) == new.get(path) {
            continue;
        }
        let o = old
            .get(path)
            .map(String::from_utf8_lossy)
            .unwrap_or_default();
        let n = new
            .get(path)
            .map(String::from_utf8_lossy)
            .unwrap_or_default();
        let rows =
            tracing::info_span!("diff: text file", file = path).in_scope(|| textdiff::diff(&o, &n));
        files.push(FileDiff {
            path: path.to_owned(),
            change: file_change(old, new, path),
            content: FileContent::Text(rows),
            lines: LineCounts::default(),
        });
    }

    files.sort_by(|a, b| a.path.cmp(&b.path));
    for file in &mut files {
        let _span = tracing::info_span!("diff: count lines", file = file.path).entered();
        file.lines = textdiff::line_counts(
            old.get(&file.path).unwrap_or_default(),
            new.get(&file.path).unwrap_or_default(),
        );
    }
    Review { files }
}

fn file_change(old: &Revision, new: &Revision, path: &str) -> FileChange {
    match (old.get(path).is_some(), new.get(path).is_some()) {
        (false, true) => FileChange::Added,
        (true, false) => FileChange::Removed,
        _ => FileChange::Modified,
    }
}

fn module_header(path: &ModulePath, change: &ModuleChange) -> Line {
    let span = |kind, text: String| Span { kind, text };
    let spans = match change {
        ModuleChange::Added => vec![span(SpanKind::Added, format!("mod {path} {{"))],
        ModuleChange::Removed => vec![span(SpanKind::Removed, format!("mod {path} {{"))],
        ModuleChange::Modified => vec![span(SpanKind::Unchanged, format!("mod {path} {{"))],
        ModuleChange::Renamed { old } => {
            let o: Vec<&str> = std::iter::once(old.crate_name.as_str())
                .chain(old.segments.iter().map(String::as_str))
                .collect();
            let n: Vec<&str> = std::iter::once(path.crate_name.as_str())
                .chain(path.segments.iter().map(String::as_str))
                .collect();
            let mut prefix = 0;
            while prefix < o.len() && prefix < n.len() && o[prefix] == n[prefix] {
                prefix += 1;
            }
            let mut suffix = 0;
            while suffix < o.len() - prefix
                && suffix < n.len() - prefix
                && o[o.len() - 1 - suffix] == n[n.len() - 1 - suffix]
            {
                suffix += 1;
            }
            let mut spans = Vec::new();
            let mut head = String::from("mod ");
            head.push_str(&n[..prefix].join("::"));
            if prefix > 0 {
                head.push_str("::");
            }
            spans.push(span(SpanKind::Unchanged, head));
            let om = o[prefix..o.len() - suffix].join("::");
            let nm = n[prefix..n.len() - suffix].join("::");
            if !om.is_empty() {
                spans.push(span(SpanKind::Removed, om));
            }
            if !nm.is_empty() {
                spans.push(span(SpanKind::Added, nm));
            }
            let mut tail = String::new();
            if suffix > 0 {
                tail.push_str("::");
                tail.push_str(&n[n.len() - suffix..].join("::"));
            }
            tail.push_str(" {");
            spans.push(span(SpanKind::Unchanged, tail));
            spans
        }
    };
    Line { indent: 0, spans }
}
