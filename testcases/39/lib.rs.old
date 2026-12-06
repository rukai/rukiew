//! Renders a [`Review`] as the HTML of the review page: the tree for the left pane and the main review area.
//!
//! The layout follows the textual format of [`rukiew_core::text`], with these differences:
//! * changes are marked by background color instead of `[- -]` and `{+ +}`
//! * code is syntax highlighted
//! * every `…` carries what it stands in for in a `<template>`, expanded by the page's script

use std::fmt::Write;

use rukiew_core::*;

use crate::highlight::{Classes, Highlighter, syntax_for};

/// Indentation of a module's contents within its `mod` block, the same as the textual format.
const BASE: usize = 4;

pub struct Page {
    /// The `<li>` nodes of the left pane's tree.
    pub tree: String,
    /// The contents of the main review area.
    pub main: String,
    /// CSS for the syntax highlighting classes used in `main`.
    pub css: String,
}

pub fn render(review: &Review) -> Page {
    let mut r = Renderer {
        main: String::new(),
        tree: String::new(),
        classes: Classes::default(),
        hl: Highlighter::new(syntax_for("")),
        next_id: 0,
        hidden: 0,
        item_depth: 0,
    };
    for file in &review.files {
        r.file(file);
    }
    Page {
        tree: r.tree,
        main: r.main,
        css: r.classes.css().to_owned(),
    }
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

struct Renderer {
    main: String,
    tree: String,
    classes: Classes,
    hl: Highlighter,
    next_id: usize,
    /// Above zero while rendering the contents of a `…`, which is not listed in the tree.
    hidden: usize,
    /// How many items the item being rendered is nested in.
    item_depth: usize,
}

impl Renderer {
    fn id(&mut self) -> String {
        self.next_id += 1;
        format!("n{}", self.next_id)
    }

    fn tree(&mut self, html: &str) {
        if self.hidden == 0 {
            self.tree.push_str(html);
        }
    }

    fn file(&mut self, file: &FileDiff) {
        let id = self.id();
        self.hl = Highlighter::new(syntax_for(&file.path));
        let change = match file.change {
            FileChange::Added => "add",
            FileChange::Removed => "del",
            FileChange::Modified => "",
        };
        let path = escape(&file.path);
        write!(
            self.main,
            r#"<section class="file" id="{id}"><h2 class="{change}">{path}</h2><div class="code"><div class="lines">"#
        )
        .unwrap();
        write!(
            self.tree,
            r##"<li class="file"><a href="#{id}" class="{change}" title="{path}">{path}</a>"##
        )
        .unwrap();
        match &file.content {
            FileContent::Rust(module) => {
                self.tree.push_str("<ul>");
                self.module(module);
                self.tree.push_str("</ul>");
            }
            FileContent::Text(rows) => self.rows(rows, 0),
            FileContent::Error { message, rows } => {
                write!(
                    self.main,
                    r#"<div class="error">failed to parse: {}</div>"#,
                    escape(message)
                )
                .unwrap();
                self.rows(rows, 0);
            }
        }
        self.main.push_str("</div></div></section>");
        self.tree.push_str("</li>");
    }

    fn module(&mut self, module: &ModuleDiff) {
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
        write!(self.main, r#"<div class="module" id="{id}">"#).unwrap();
        self.hl.reset();
        self.line(&module.header, 0);
        self.scope(&module.scope);
        self.line(
            &Line {
                indent: 0,
                spans: vec![Span {
                    kind: close,
                    text: "}".to_owned(),
                }],
            },
            0,
        );
        self.main.push_str("</div>");
        self.tree.push_str("</ul></li>");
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
            match entry {
                ScopeEntry::Item(item) => self.item(item),
                ScopeEntry::Group(group) => self.group_entries(&group.entries),
            }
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
            self.tree(&format!(
                r##"<li class="item"><a href="#{id}"><span class="mark {class}">{mark}</span>{name}{note}</a>"##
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
