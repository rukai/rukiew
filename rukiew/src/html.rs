//! Renders a [`Review`] as the HTML of the review page: the tree for the left pane and the main review area.
//!
//! The layout follows the textual format of [`rukiew_core::text`], with these differences:
//! * changes are marked by background color instead of `[- -]` and `{+ +}`
//! * code is syntax highlighted
//! * every `…` carries what it stands in for in a `<template>`, expanded by the page's script
//! * the review is split into units that can be marked as reviewed, see [`Unit`]
//!
//! Reviewed units are shown below a `--- reviewed ---` separator.
//! Every file is rendered twice, once above the separator and once below it, each copy holding
//! the file's units in that part of the page. A copy without units is hidden, so marking a unit
//! only moves its element from one copy to the other, which the page's script does without a reload.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

use rukiew_core::*;

use rayon::prelude::*;

use crate::highlight::{self, Classes, Highlighter, syntax_for};

/// Indentation of a module's contents within its `mod` block, the same as the textual format.
const BASE: usize = 4;

pub struct Page {
    /// The `<li>` nodes of the left pane's tree.
    pub tree: String,
    /// The contents of the main review area.
    pub main: String,
    /// CSS for the syntax highlighting classes used in `main`.
    pub css: String,
    /// The lines added and removed by every file of the review.
    pub lines: LineCounts,
}

/// Render a review. `reviewed` maps the key of each unit marked as reviewed to the hash it had
/// when it was marked. A unit whose hash has since changed is no longer reviewed.
#[tracing::instrument(name = "render: html", skip_all)]
///
/// Files are rendered side by side on every core, most of the time goes to syntax highlighting.
pub fn render(review: &Review, reviewed: &BTreeMap<String, String>) -> Page {
    let parent = tracing::Span::current();
    let files: Vec<(FileParts, String)> = review
        .files
        .par_iter()
        .enumerate()
        .map(|(index, file)| {
            let _span =
                tracing::info_span!(parent: &parent, "render: file", file = file.path).entered();
            let mut r = Renderer {
                main: String::new(),
                tree: String::new(),
                classes: Classes::default(),
                hl: Highlighter::new(syntax_for(&file.path)),
                file: index,
                next_id: 0,
                hidden: 0,
                item_depth: 0,
                reviewed,
                unit: None,
                next_unit: 0,
            };
            let parts = r.file(file, index);
            (parts, r.tree)
        })
        .collect();
    let mut main = String::new();
    let mut below = String::new();
    let mut tree = String::new();
    let mut any_reviewed = false;
    let mut lines = LineCounts::default();
    for file in &review.files {
        lines += file.lines;
    }
    for (parts, file_tree) in files {
        any_reviewed |= parts.units.iter().any(|u| u.reviewed);
        main.push_str(&parts.html(false));
        below.push_str(&parts.html(true));
        tree.push_str(&file_tree);
    }
    let hidden = if any_reviewed { "" } else { " hidden" };
    write!(
        main,
        r#"<div id="reviewed"{hidden}><div class="sep">--- reviewed ---</div>{below}</div>"#
    )
    .unwrap();
    Page {
        tree,
        main,
        // after every file is highlighted, so every class they use is defined
        css: highlight::css(),
        lines,
    }
}

/// The lines added and removed, as `+12 -3` in green and red.
pub fn line_counts(lines: LineCounts) -> String {
    format!(
        r#"<span class="lines"><span class="add">+{}</span> <span class="del">-{}</span></span>"#,
        lines.added, lines.removed
    )
}

/// A part of the review that is marked as reviewed as a whole:
/// a module item, a list of grouped items such as `use` statements, the module's inner attributes,
/// or a whole non-Rust file.
/// Unchanged items shown as context belong to the unit after them.
struct Unit {
    /// Identifies the unit across revisions of the review, `None` for context items that have no
    /// unit after them, which can not be marked.
    key: Option<String>,
    reviewed: bool,
    html: String,
}

/// A rendered file, put together by [`FileParts::html`].
struct FileParts {
    index: usize,
    id: String,
    /// The class of the file's heading.
    change: &'static str,
    /// The escaped path.
    path: String,
    /// The lines the file adds and removes, see [`line_counts`].
    lines: String,
    /// The id of a Rust file's `mod` block.
    module_id: Option<String>,
    /// Above the units: the `mod` line, or the error of a file that failed to parse.
    header: String,
    units: Vec<Unit>,
    /// After the units, only above the separator: the trailing `…` of the module.
    trailing: String,
    /// The closing `}` of the `mod` block.
    close: String,
}

impl FileParts {
    /// The copy of the file above the separator, or below it with the `reviewed` units.
    /// Element ids of the copy below the separator are suffixed with `-r`.
    fn html(&self, reviewed: bool) -> String {
        let markable = self.units.iter().filter(|u| u.key.is_some()).count();
        let mut units = String::new();
        let mut shown = 0;
        for unit in &self.units {
            if unit.key.is_some() && unit.reviewed == reviewed {
                shown += 1;
                units.push_str(&unit.html);
            } else if unit.key.is_none() && !reviewed {
                units.push_str(&unit.html);
            }
        }
        // a file without markable units is always shown above the separator
        let hidden = if shown == 0 && (reviewed || markable > 0) {
            " hidden"
        } else {
            ""
        };
        let suffix = if reviewed { "-r" } else { "" };
        // marks every unit of the file above the separator, see app.js
        let mark_file = if !reviewed && markable > 0 {
            r#"<button class="rv-file">Mark file reviewed</button>"#
        } else {
            ""
        };
        let mut inner = format!(r#"{}<div class="units">{units}</div>"#, self.header);
        if !reviewed {
            inner.push_str(&self.trailing);
        }
        if let Some(module_id) = &self.module_id {
            inner = format!(
                r#"<div class="module" id="{module_id}{suffix}">{inner}{}</div>"#,
                self.close
            );
        }
        format!(
            r#"<section class="file" id="{id}{suffix}" data-file="{index}" data-units="{markable}"{hidden}><h2 class="{change}">{path}{lines}{mark_file}</h2><div class="code"><div class="lines">{inner}</div></div></section>"#,
            id = self.id,
            index = self.index,
            change = self.change,
            path = self.path,
            lines = self.lines,
        )
    }
}

/// A hash of a unit's contents, which changes when the unit's diff changes.
/// FNV-1a, as it must stay the same across runs and Rust versions, unlike std's hasher.
fn hash(contents: &impl std::fmt::Debug) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in format!("{contents:?}").bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// The key of the unit made of `entry` and the context items before it, before disambiguation.
fn entry_key(file: &str, entry: &ScopeEntry) -> String {
    match entry {
        ScopeEntry::Item(item) => format!("{file}\t{:?}\t{}", item.kind, tree_name(item)),
        ScopeEntry::Group(group) => format!("{file}\t{:?} group", group.kind),
    }
}

fn is_context(entry: &ScopeEntry) -> bool {
    matches!(entry, ScopeEntry::Item(i) if i.change == ItemChange::Context)
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

fn spaces(n: usize) -> String {
    " ".repeat(n)
}

/// Consecutive items of these kinds are not separated by a blank line, the same as the textual format.
fn grouped(entry: &ScopeEntry) -> bool {
    matches!(entry, ScopeEntry::Item(i) if i.kind == ItemKind::ModuleDecl)
}

/// Whether expanding `hidden` reveals another `…`, so "expand all" differs from "expand".
fn has_nested(hidden: &Hidden) -> bool {
    fn rows(rows: &[Row]) -> bool {
        rows.iter()
            .any(|r| matches!(r, Row::Elided(_) | Row::Folded { .. }))
    }
    fn item(it: &ItemDiff) -> bool {
        match &it.body {
            ItemBody::Rows(r) => rows(r),
            ItemBody::Scope { open, scope, .. } => {
                rows(open)
                    || scope.trailing.is_some()
                    || scope.entries.iter().any(|e| match e {
                        ScopeEntry::Item(i) => item(i),
                        ScopeEntry::Group(_) => true,
                    })
            }
        }
    }
    match hidden {
        Hidden::Rows(r) => rows(r),
        Hidden::Items(items) => items.iter().any(item),
    }
}

fn change_class(kind: SpanKind) -> &'static str {
    match kind {
        SpanKind::Unchanged => "",
        SpanKind::Added => "add",
        SpanKind::Removed => "del",
    }
}

/// Renders one file.
struct Renderer<'a> {
    main: String,
    tree: String,
    classes: Classes,
    hl: Highlighter,
    /// The index of the file, part of every element id so ids are unique across files.
    file: usize,
    next_id: usize,
    /// Above zero while rendering the contents of a `…`, which is not listed in the tree.
    hidden: usize,
    /// How many items the item being rendered is nested in.
    item_depth: usize,
    reviewed: &'a BTreeMap<String, String>,
    /// The escaped key of the unit being rendered and whether it is reviewed, for its tree entries.
    unit: Option<(String, bool)>,
    /// Numbers the units of the file in order, so the script can put a moved unit back in its place.
    next_unit: usize,
}

impl Renderer<'_> {
    fn id(&mut self) -> String {
        self.next_id += 1;
        format!("n{}-{}", self.file, self.next_id)
    }

    fn tree(&mut self, html: &str) {
        if self.hidden == 0 {
            self.tree.push_str(html);
        }
    }

    /// The html `render` writes to `main`, without writing it there.
    fn capture(&mut self, render: impl FnOnce(&mut Self)) -> String {
        let outer = std::mem::take(&mut self.main);
        render(self);
        std::mem::replace(&mut self.main, outer)
    }

    fn file(&mut self, file: &FileDiff, index: usize) -> FileParts {
        let id = self.id();
        let change = match file.change {
            FileChange::Added => "add",
            FileChange::Removed => "del",
            FileChange::Modified => "",
        };
        let path = escape(&file.path);
        let lines = line_counts(file.lines);
        let mut parts = FileParts {
            index,
            id: id.clone(),
            change,
            path: path.clone(),
            lines: lines.clone(),
            module_id: None,
            header: String::new(),
            units: Vec::new(),
            trailing: String::new(),
            close: String::new(),
        };
        match &file.content {
            FileContent::Rust(module) => {
                write!(
                    self.tree,
                    r##"<li class="file"><a href="#{id}" class="{change}" title="{path}"><span class="path">{path}</span>{lines}</a><ul>"##
                )
                .unwrap();
                self.module(module, &file.path, &mut parts);
                self.tree.push_str("</ul></li>");
            }
            FileContent::Text(rows) | FileContent::Error { rows, .. } => {
                if let FileContent::Error { message, .. } = &file.content {
                    parts.header = format!(
                        r#"<div class="error">failed to parse: {}</div>"#,
                        escape(message)
                    );
                }
                // the whole file is one unit
                let key = (file.path.clone(), hash(&file.content));
                let reviewed = self.is_reviewed(&key);
                let class = if reviewed { "file reviewed" } else { "file" };
                write!(
                    self.tree,
                    r##"<li class="{class}" data-key="{path}"><a href="#{id}" class="{change}" title="{path}"><span class="path">{path}</span>{lines}</a></li>"##
                )
                .unwrap();
                parts
                    .units
                    .push(self.unit(Some(key), "", |r| r.rows(rows, 0)));
            }
        }
        parts
    }

    fn module(&mut self, module: &ModuleDiff, file: &str, parts: &mut FileParts) {
        let id = self.id();
        let (change, close) = match &module.change {
            ModuleChange::Added => ("add", SpanKind::Added),
            ModuleChange::Removed => ("del", SpanKind::Removed),
            ModuleChange::Renamed { .. } | ModuleChange::Modified => ("", SpanKind::Unchanged),
        };
        let mut label = escape(&module.path.to_string());
        if let ModuleChange::Renamed { old } = &module.change {
            write!(
                label,
                r#" <span class="note">(renamed from {})</span>"#,
                escape(&old.to_string())
            )
            .unwrap();
        }
        write!(
            self.tree,
            r##"<li class="module"><a href="#{id}" class="{change}">{label}</a><ul>"##
        )
        .unwrap();
        parts.module_id = Some(id);
        self.hl.reset();
        parts.header = self.capture(|r| r.line(&module.header, 0));
        self.module_units(&module.scope, file, parts);
        let close = Line {
            indent: 0,
            spans: vec![Span {
                kind: close,
                text: "}".to_owned(),
            }],
        };
        parts.close = self.capture(|r| r.line(&close, 0));
        self.tree.push_str("</ul></li>");
    }

    /// Split a file's module into units, see [`Unit`].
    fn module_units(&mut self, scope: &ScopeDiff, file: &str, parts: &mut FileParts) {
        // items of the same kind and name are told apart by their order
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut key = |base: String| {
            let n = seen.entry(base.clone()).or_insert(0);
            *n += 1;
            if *n == 1 {
                base
            } else {
                format!("{base}\t{n}")
            }
        };
        if !scope.inner_attributes.is_empty() {
            let k = (
                key(format!("{file}\tinner attributes")),
                hash(&scope.inner_attributes),
            );
            let unit = self.unit(Some(k), "", |r| r.group_entries(&scope.inner_attributes));
            parts.units.push(unit);
        }
        let mut pending: Vec<&ScopeEntry> = Vec::new();
        for entry in &scope.entries {
            pending.push(entry);
            if is_context(entry) {
                continue;
            }
            let k = (key(entry_key(file, entry)), hash(&pending));
            let class = if grouped(entry) { " decl" } else { "" };
            let entries = std::mem::take(&mut pending);
            let unit = self.unit(Some(k), class, |r| r.entries(&entries));
            parts.units.push(unit);
        }
        if !pending.is_empty() {
            let unit = self.unit(None, "", |r| r.entries(&pending));
            parts.units.push(unit);
        }
        if let Some(e) = &scope.trailing {
            let gap = !scope.inner_attributes.is_empty() || !scope.entries.is_empty();
            parts.trailing = self.capture(|r| {
                if gap {
                    r.blank();
                }
                r.elision(e, BASE, true);
            });
        }
    }

    fn is_reviewed(&self, (key, hash): &(String, String)) -> bool {
        self.reviewed.get(key) == Some(hash)
    }

    /// A unit, with the button that marks it as reviewed.
    /// `key` is the unit's key and hash, `class` extra classes of its element.
    ///
    /// A unit starts with the blank row separating it from the unit before it,
    /// hidden by CSS when there is no unit before it or when both are grouped module declarations.
    fn unit(
        &mut self,
        key: Option<(String, String)>,
        class: &str,
        body: impl FnOnce(&mut Self),
    ) -> Unit {
        let reviewed = key.as_ref().is_some_and(|k| self.is_reviewed(k));
        self.unit = key.as_ref().map(|(k, _)| (escape(k), reviewed));
        self.next_unit += 1;
        let i = self.next_unit;
        let html = self.capture(|r| {
            match &key {
                Some((k, h)) => {
                    let label = if reviewed {
                        "Reviewed ✓"
                    } else {
                        "Mark reviewed"
                    };
                    write!(
                        r.main,
                        r#"<div class="unit{class}" data-key="{}" data-hash="{h}" data-i="{i}"><div class="r gap"> </div><div class="rvw"><button class="rv">{label}</button></div>"#,
                        escape(k)
                    )
                    .unwrap();
                }
                None => write!(
                    r.main,
                    r#"<div class="loose" data-i="{i}"><div class="r gap"> </div>"#
                )
                .unwrap(),
            }
            body(r);
            r.main.push_str("</div>");
        });
        self.unit = None;
        Unit {
            key: key.map(|(k, _)| k),
            reviewed,
            html,
        }
    }

    /// Entries of a scope, separated by blank rows except between grouped ones.
    fn entries(&mut self, entries: &[&ScopeEntry]) {
        let mut prev: Option<&ScopeEntry> = None;
        for &entry in entries {
            if prev.is_some_and(|p| !(grouped(p) && grouped(entry))) {
                self.blank();
            }
            self.entry(entry);
            prev = Some(entry);
        }
    }

    fn entry(&mut self, entry: &ScopeEntry) {
        match entry {
            ScopeEntry::Item(item) => self.item(item),
            ScopeEntry::Group(group) => self.group_entries(&group.entries),
        }
    }

    fn scope(&mut self, scope: &ScopeDiff) {
        let mut first = true;
        if !scope.inner_attributes.is_empty() {
            self.group_entries(&scope.inner_attributes);
            first = false;
        }
        let mut prev: Option<&ScopeEntry> = None;
        for entry in &scope.entries {
            if !first && !(prev.is_some_and(grouped) && grouped(entry)) {
                self.blank();
            }
            first = false;
            self.entry(entry);
            prev = Some(entry);
        }
        if let Some(e) = &scope.trailing {
            if !first {
                self.blank();
            }
            self.elision(e, BASE, true);
        }
    }

    fn group_entries(&mut self, entries: &[GroupEntry]) {
        for entry in entries {
            match entry {
                GroupEntry::Item(item) => self.item(item),
                GroupEntry::Elided(e) => self.elision(e, BASE, false),
            }
        }
    }

    fn item(&mut self, item: &ItemDiff) {
        if self.item_depth == 0 {
            // items are unrelated, a broken parse state must not leak into the next one
            self.hl.reset();
        }
        let id = self.id();
        let listed = item.change != ItemChange::Context;
        if listed {
            let (class, mark) = match &item.change {
                ItemChange::Added => ("add", "➕"),
                ItemChange::Removed => ("del", "➖"),
                ItemChange::Modified => ("mod", "~"),
                ItemChange::Moved { .. } => ("mv", "↪"),
                ItemChange::Context => unreachable!(),
            };
            let name = escape(&tree_name(item));
            let note = match &item.change {
                ItemChange::Moved { from } => {
                    format!(
                        r#" <span class="note">(from {})</span>"#,
                        escape(&from.to_string())
                    )
                }
                _ => String::new(),
            };
            let mut li = r#"class="item""#.to_owned();
            if self.item_depth == 0
                && let Some((key, reviewed)) = &self.unit
            {
                let reviewed = if *reviewed { " reviewed" } else { "" };
                li = format!(r#"class="item{reviewed}" data-key="{key}""#);
            }
            self.tree(&format!(
                r##"<li {li}><a href="#{id}"><span class="mark {class}">{mark}</span>{name}{note}</a>"##
            ));
        }
        write!(self.main, r#"<div class="item" id="{id}">"#).unwrap();
        if let ItemChange::Moved { from } = &item.change {
            let indent = first_indent(item);
            write!(
                self.main,
                r#"<div class="r mv"><span class="p">&gt;</span>{}moved from {}</div>"#,
                spaces(BASE + indent),
                escape(&from.to_string())
            )
            .unwrap();
        }
        self.item_depth += 1;
        match &item.body {
            ItemBody::Rows(rows) => self.rows(rows, BASE),
            ItemBody::Scope { open, scope, close } => {
                self.rows(open, BASE);
                if listed {
                    self.tree("<ul>");
                }
                self.scope(scope);
                if listed {
                    self.tree("</ul>");
                }
                self.line(close, BASE);
            }
        }
        self.item_depth -= 1;
        self.main.push_str("</div>");
        if listed {
            self.tree("</li>");
        }
    }

    fn rows(&mut self, rows: &[Row], base: usize) {
        for row in rows {
            match row {
                Row::Line(line) => self.line(line, base),
                Row::Blank => self.blank(),
                Row::Elided(e) => self.elision(e, base, false),
                Row::Folded { line, rows } => {
                    self.main.push_str(r#"<div class="el">"#);
                    self.line_with(line, base, r#"<button class="x">expand</button>"#);
                    self.main.push_str("<template>");
                    self.hidden += 1;
                    self.rows(rows, base);
                    self.hidden -= 1;
                    self.main.push_str("</template></div>");
                }
            }
        }
    }

    fn blank(&mut self) {
        self.main.push_str(r#"<div class="r"> </div>"#);
    }

    /// A `…` row, with the rows it stands in for in a `<template>`.
    /// `separate` puts a blank row between hidden items, as in an unordered scope.
    fn elision(&mut self, e: &Elision, base: usize, separate: bool) {
        write!(
            self.main,
            r#"<div class="el"><div class="r e"><span class="p"> </span>{}<span class="dots">…</span><button class="x">expand</button>"#,
            spaces(base + e.indent)
        )
        .unwrap();
        if has_nested(&e.hidden) {
            self.main
                .push_str(r#"<button class="x" data-all="1">expand all</button>"#);
        }
        self.main.push_str("</div><template>");
        self.hidden += 1;
        match &e.hidden {
            Hidden::Rows(rows) => self.rows(rows, base),
            Hidden::Items(items) => {
                for (i, item) in items.iter().enumerate() {
                    if separate && i > 0 {
                        self.blank();
                    }
                    self.item(item);
                }
            }
        }
        self.hidden -= 1;
        self.main.push_str("</template></div>");
    }

    fn line(&mut self, line: &Line, base: usize) {
        self.line_with(line, base, "");
    }

    /// A line of code, highlighted, with `extra` html at its end.
    fn line_with(&mut self, line: &Line, base: usize, extra: &str) {
        let kind = line.kind();
        let (class, prefix) = match kind {
            LineKind::Unchanged => ("", ' '),
            LineKind::Added => ("add", '+'),
            LineKind::Removed => ("del", '-'),
            LineKind::Mixed => ("mix", '~'),
        };
        let indent = base + line.indent;
        let mut text = spaces(indent);
        // (start, end, marked change) of each piece of the line
        let mut pieces = vec![(0, indent, "")];
        for span in &line.spans {
            let start = text.len();
            text.push_str(&span.text);
            let mark = if kind == LineKind::Mixed {
                change_class(span.kind)
            } else {
                ""
            };
            pieces.push((start, text.len(), mark));
        }
        let regions = self.hl.line(&text, &mut self.classes);

        write!(
            self.main,
            r#"<div class="r {class}"><span class="p">{prefix}</span>"#
        )
        .unwrap();
        let mut ri = 0;
        let mut region_start = 0;
        for (start, end, mark) in pieces {
            if start == end {
                continue;
            }
            if !mark.is_empty() {
                write!(self.main, r#"<span class="{mark}">"#).unwrap();
            }
            let mut pos = start;
            while pos < end {
                while ri < regions.len() && region_start + regions[ri].1 <= pos {
                    region_start += regions[ri].1;
                    ri += 1;
                }
                let Some(&(highlight, len)) = regions.get(ri) else {
                    self.main.push_str(&escape(&text[pos..end]));
                    break;
                };
                let until = (region_start + len).min(end);
                let segment = &text[pos..until];
                if segment.trim().is_empty() {
                    self.main.push_str(segment);
                } else {
                    write!(
                        self.main,
                        r#"<span class="c{highlight}">{}</span>"#,
                        escape(segment)
                    )
                    .unwrap();
                }
                pos = until;
            }
            if !mark.is_empty() {
                self.main.push_str("</span>");
            }
        }
        self.main.push_str(extra);
        self.main.push_str("</div>");
    }
}

/// The item's name, or for an item without one, such as an inner doc comment, its first line.
fn tree_name(item: &ItemDiff) -> String {
    if let Some(name) = &item.name {
        return name.clone();
    }
    let rows = match &item.body {
        ItemBody::Rows(rows) => rows,
        ItemBody::Scope { open, .. } => open,
    };
    let first = rows.iter().find_map(|r| match r {
        Row::Line(l) | Row::Folded { line: l, .. } => Some(l),
        _ => None,
    });
    match first {
        Some(line) => line.spans.iter().map(|s| s.text.as_str()).collect(),
        None => format!("{:?}", item.kind).to_lowercase(),
    }
}

fn first_indent(item: &ItemDiff) -> usize {
    let rows = match &item.body {
        ItemBody::Rows(rows) => rows,
        ItemBody::Scope { open, .. } => open,
    };
    rows.iter()
        .find_map(|r| match r {
            Row::Line(l) => Some(l.indent),
            _ => None,
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn review(old: &[(&str, &str)], new: &[(&str, &str)]) -> Review {
        let old: Revision = old.iter().copied().collect();
        let new: Revision = new.iter().copied().collect();
        diff("example", &old, &new)
    }

    /// The (key, hash) of every unit in the main area, in page order, unescaped.
    fn units(main: &str) -> Vec<(String, String)> {
        main.split(r#" data-key=""#)
            .skip(1)
            .map(|unit| {
                let (key, rest) = unit.split_once('"').unwrap();
                let hash = &rest[r#" data-hash=""#.len()..][..16];
                (
                    key.replace("&quot;", "\"")
                        .replace("&lt;", "<")
                        .replace("&gt;", ">")
                        .replace("&amp;", "&"),
                    hash.to_owned(),
                )
            })
            .collect()
    }

    /// The html of the `n`th unit in the main area.
    fn unit_html(main: &str, n: usize) -> &str {
        main.split(r#" data-key=""#).nth(n + 1).unwrap()
    }

    const OLD: &str = "struct S;\n\nfn a() {\n    one();\n}\n\nfn b() {\n    two();\n}\n";

    #[test]
    fn units_keep_their_key_and_change_their_hash() {
        let first = review(
            &[("lib.rs", OLD)],
            &[("lib.rs", &OLD.replace("one", "uno"))],
        );
        let second = review(
            &[("lib.rs", OLD)],
            &[("lib.rs", &OLD.replace("one", "uno").replace("two", "dos"))],
        );
        let first = units(&render(&first, &BTreeMap::new()).main);
        let second = units(&render(&second, &BTreeMap::new()).main);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].0, "lib.rs\tFunction\tfn a");
        // fn a is unchanged by the second revision, fn b is new to it
        assert_eq!(second[0], first[0]);
        assert_eq!(second.len(), 2);

        let third = review(
            &[("lib.rs", OLD)],
            &[("lib.rs", &OLD.replace("one", "eins"))],
        );
        let third = units(&render(&third, &BTreeMap::new()).main);
        assert_eq!(third[0].0, first[0].0);
        assert_ne!(third[0].1, first[0].1);
    }

    #[test]
    fn reviewed_units_are_below_the_separator() {
        let new = OLD.replace("one", "uno").replace("two", "dos");
        let review = review(
            &[("lib.rs", OLD), ("notes.txt", "a\n")],
            &[("lib.rs", &new), ("notes.txt", "b\n")],
        );
        let all = units(&render(&review, &BTreeMap::new()).main);
        assert_eq!(all.len(), 3);
        let a = all.iter().find(|(k, _)| k.ends_with("fn a")).unwrap();
        let notes = all.iter().find(|(k, _)| k == "notes.txt").unwrap();
        let marks: BTreeMap<String, String> = [a.clone(), notes.clone()].into_iter().collect();
        let page = render(&review, &marks);

        let (above, below) = page.main.split_once(r#"<div id="reviewed">"#).unwrap();
        let keys = |html: &str| units(html).into_iter().map(|(k, _)| k).collect::<Vec<_>>();
        assert_eq!(
            keys(above),
            [all.iter()
                .find(|(k, _)| k.ends_with("fn b"))
                .unwrap()
                .0
                .clone()]
        );
        assert_eq!(keys(below), [a.0.clone(), notes.0.clone()]);
        // notes.txt is all reviewed, so only its copy below the separator is shown
        assert!(above.contains(r#"data-file="1" data-units="1" hidden>"#));
        assert!(below.contains(r#"id="n0-1-r" data-file="0" data-units="2">"#));
        assert!(
            page.tree
                .contains(r#"class="file reviewed" data-key="notes.txt""#)
        );

        // a mark of an older version of a unit does not count
        let stale: BTreeMap<String, String> = [(a.0.clone(), "0".repeat(16))].into_iter().collect();
        let page = render(&review, &stale);
        assert!(page.main.contains(r#"<div id="reviewed" hidden>"#));
    }

    #[test]
    fn context_belongs_to_the_unit_after_it() {
        let old = "struct S;\n\nimpl S {\n    fn a() {}\n}\n";
        let new = "struct S;\n\nimpl S {\n    fn a() {}\n    fn b() {}\n}\n";
        let page = render(
            &review(&[("lib.rs", old)], &[("lib.rs", new)]),
            &BTreeMap::new(),
        );
        let all = units(&page.main);
        assert_eq!(all.len(), 1);
        let unit = unit_html(&page.main, 0);
        assert!(unit.contains("struct") && unit.contains("impl"));
    }
}
