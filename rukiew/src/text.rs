//! Formats a [`Review`] in the textual format used by the CLI and the test cases.
//!
//! See the readme's "Test cases" section for a description of the format.

use std::fmt::Write;

use crate::*;

/// Render a review as text, in exactly the format of a test case's `output.txt`.
pub fn render(review: &Review) -> String {
    let mut out = String::new();
    for (i, file) in review.files.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        writeln!(out, "==={}", file.path).unwrap();
        match &file.content {
            FileContent::Rust(module) => render_module(&mut out, module),
            FileContent::Text(rows) => render_rows(&mut out, rows, 0),
            FileContent::Error { message, rows } => {
                writeln!(out, "!!! failed to parse: {message}").unwrap();
                render_rows(&mut out, rows, 0);
            }
        }
    }
    out
}

/// Indentation of a module's contents within its `mod` block.
const BASE: usize = 4;

fn prefix(kind: LineKind) -> char {
    match kind {
        LineKind::Unchanged => ' ',
        LineKind::Added => '+',
        LineKind::Removed => '-',
        LineKind::Mixed => '~',
    }
}

fn render_line(out: &mut String, line: &Line, base: usize) {
    let kind = line.kind();
    out.push(prefix(kind));
    for _ in 0..base + line.indent {
        out.push(' ');
    }
    for span in &line.spans {
        match (kind, span.kind) {
            (LineKind::Mixed, SpanKind::Removed) => write!(out, "[-{}-]", span.text).unwrap(),
            (LineKind::Mixed, SpanKind::Added) => write!(out, "{{+{}+}}", span.text).unwrap(),
            _ => out.push_str(&span.text),
        }
    }
    out.push('\n');
}

fn render_elision(out: &mut String, e: &Elision, base: usize) {
    out.push(' ');
    for _ in 0..base + e.indent {
        out.push(' ');
    }
    out.push_str("…\n");
}

fn render_rows(out: &mut String, rows: &[Row], base: usize) {
    for row in rows {
        match row {
            Row::Line(line) => render_line(out, line, base),
            Row::Blank => out.push('\n'),
            Row::Elided(e) => render_elision(out, e, base),
        }
    }
}

fn render_module(out: &mut String, module: &ModuleDiff) {
    render_line(out, &module.header, 0);
    render_scope(out, &module.scope);
    let close = match module.change {
        ModuleChange::Added => '+',
        ModuleChange::Removed => '-',
        _ => ' ',
    };
    out.push(close);
    out.push_str("}\n");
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

fn render_item(out: &mut String, item: &ItemDiff) {
    if let ItemChange::Moved { from } = &item.change {
        out.push('>');
        for _ in 0..BASE + first_indent(item) {
            out.push(' ');
        }
        writeln!(out, "moved from {from}").unwrap();
    }
    match &item.body {
        ItemBody::Rows(rows) => render_rows(out, rows, BASE),
        ItemBody::Scope { open, scope, close } => {
            render_rows(out, open, BASE);
            render_scope(out, scope);
            render_line(out, close, BASE);
        }
    }
}

/// Consecutive items of these kinds keep the new layout and are not separated by a blank line.
fn grouped(item: &ScopeEntry) -> bool {
    matches!(item, ScopeEntry::Item(i) if i.kind == ItemKind::ModuleDecl)
}

fn render_scope(out: &mut String, scope: &ScopeDiff) {
    let mut first = true;
    if !scope.inner_attributes.is_empty() {
        render_group_entries(out, &scope.inner_attributes);
        first = false;
    }
    let mut prev: Option<&ScopeEntry> = None;
    for entry in &scope.entries {
        if !first && !(prev.is_some_and(grouped) && grouped(entry)) {
            out.push('\n');
        }
        first = false;
        match entry {
            ScopeEntry::Item(item) => render_item(out, item),
            ScopeEntry::Group(group) => render_group_entries(out, &group.entries),
        }
        prev = Some(entry);
    }
    if let Some(e) = &scope.trailing {
        if !first {
            out.push('\n');
        }
        render_elision(out, e, BASE);
    }
}

fn render_group_entries(out: &mut String, entries: &[GroupEntry]) {
    for entry in entries {
        match entry {
            GroupEntry::Item(item) => render_item(out, item),
            GroupEntry::Elided(e) => render_elision(out, e, BASE),
        }
    }
}
