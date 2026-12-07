//! Formats a [`Review`] as text, either plain in the format used by the test cases,
//! or colored with ANSI escape codes for a terminal.
//!
//! See the readme's "Test cases" section for a description of the format.

use std::fmt::Write;

use crate::*;

/// How rendered text is styled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Style {
    /// Plain text, with `[-removed-]` and `{+added+}` marking changes within `~` lines.
    #[default]
    Plain,
    /// Colored with ANSI escape codes. Changes within `~` lines are marked by
    /// background color instead of `[- -]` and `{+ +}`.
    Ansi,
}

mod ansi {
    pub const RESET: &str = "\x1b[0m";
    pub const BOLD: &str = "\x1b[1m";
    pub const DIM: &str = "\x1b[2m";
    pub const RED: &str = "\x1b[31m";
    pub const GREEN: &str = "\x1b[32m";
    pub const YELLOW: &str = "\x1b[33m";
    pub const CYAN: &str = "\x1b[36m";
    pub const REMOVED_SPAN: &str = "\x1b[31;48;5;52m";
    pub const ADDED_SPAN: &str = "\x1b[32;48;5;22m";
}

/// Render a review as text, in exactly the format of a test case's `output.txt`.
pub fn render(review: &Review) -> String {
    render_styled(review, Style::Plain)
}

/// Render a review as text in the given style.
pub fn render_styled(review: &Review, style: Style) -> String {
    let mut w = Writer {
        out: String::new(),
        ansi: style == Style::Ansi,
    };
    for (i, file) in review.files.iter().enumerate() {
        if i > 0 {
            w.out.push('\n');
        }
        w.styled(ansi::BOLD, &format!("==={}", file.path));
        w.out.push('\n');
        match &file.content {
            FileContent::Rust(module) => w.module(module),
            FileContent::Text(rows) => w.rows(rows, 0),
            FileContent::Error { message, rows } => {
                w.styled(ansi::YELLOW, &format!("!!! failed to parse: {message}"));
                w.out.push('\n');
                w.rows(rows, 0);
            }
        }
    }
    w.out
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

/// Consecutive items of these kinds keep the new layout and are not separated by a blank line.
fn grouped(item: &ScopeEntry) -> bool {
    matches!(item, ScopeEntry::Item(i) if i.kind == ItemKind::ModuleDecl)
}

struct Writer {
    out: String,
    ansi: bool,
}

impl Writer {
    /// Write `text` in `color` when styled. Never contains a newline, so color never spans lines.
    fn styled(&mut self, color: &str, text: &str) {
        if self.ansi {
            write!(self.out, "{color}{text}{}", ansi::RESET).unwrap();
        } else {
            self.out.push_str(text);
        }
    }

    fn indent(&mut self, n: usize) {
        for _ in 0..n {
            self.out.push(' ');
        }
    }

    fn line(&mut self, line: &Line, base: usize) {
        let kind = line.kind();
        // an added or removed blank line is not indented
        let indent = if line.spans.iter().all(|s| s.text.is_empty()) {
            0
        } else {
            base + line.indent
        };
        let line_color = match kind {
            LineKind::Added => Some(ansi::GREEN),
            LineKind::Removed => Some(ansi::RED),
            _ => None,
        };
        if let (true, Some(color)) = (self.ansi, line_color) {
            // the whole line in one color
            let mut text = String::new();
            text.push(prefix(kind));
            text.extend(std::iter::repeat_n(' ', indent));
            for span in &line.spans {
                text.push_str(&span.text);
            }
            self.styled(color, &text);
            self.out.push('\n');
            return;
        }
        if kind == LineKind::Mixed {
            self.styled(ansi::YELLOW, "~");
        } else {
            self.out.push(prefix(kind));
        }
        self.indent(indent);
        for span in &line.spans {
            match (kind, span.kind, self.ansi) {
                (LineKind::Mixed, SpanKind::Removed, true) => {
                    self.styled(ansi::REMOVED_SPAN, &span.text)
                }
                (LineKind::Mixed, SpanKind::Added, true) => {
                    self.styled(ansi::ADDED_SPAN, &span.text)
                }
                (LineKind::Mixed, SpanKind::Removed, false) => {
                    write!(self.out, "[-{}-]", span.text).unwrap()
                }
                (LineKind::Mixed, SpanKind::Added, false) => {
                    write!(self.out, "{{+{}+}}", span.text).unwrap()
                }
                _ => self.out.push_str(&span.text),
            }
        }
        self.out.push('\n');
    }

    fn elision(&mut self, e: &Elision, base: usize) {
        self.out.push(' ');
        self.indent(base + e.indent);
        self.styled(ansi::DIM, "…");
        self.out.push('\n');
    }

    fn rows(&mut self, rows: &[Row], base: usize) {
        for row in rows {
            match row {
                Row::Line(line) | Row::Folded { line, .. } => self.line(line, base),
                Row::Blank => self.out.push('\n'),
                Row::Elided(e) => self.elision(e, base),
            }
        }
    }

    fn module(&mut self, module: &ModuleDiff) {
        self.line(&module.header, 0);
        self.scope(&module.scope);
        match module.change {
            ModuleChange::Added => self.styled(ansi::GREEN, "+}"),
            ModuleChange::Removed => self.styled(ansi::RED, "-}"),
            _ => self.out.push_str(" }"),
        }
        self.out.push('\n');
    }

    fn item(&mut self, item: &ItemDiff) {
        if let ItemChange::Moved { from } = &item.change {
            let mut text = String::from(">");
            text.extend(std::iter::repeat_n(' ', BASE + first_indent(item)));
            write!(text, "moved from {from}").unwrap();
            self.styled(ansi::CYAN, &text);
            self.out.push('\n');
        }
        match &item.body {
            ItemBody::Rows(rows) => self.rows(rows, BASE),
            ItemBody::Scope { open, scope, close } => {
                self.rows(open, BASE);
                self.scope(scope);
                self.line(close, BASE);
            }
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
                self.out.push('\n');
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
                self.out.push('\n');
            }
            self.elision(e, BASE);
        }
    }

    fn group_entries(&mut self, entries: &[GroupEntry]) {
        for entry in entries {
            match entry {
                GroupEntry::Item(item) => self.item(item),
                GroupEntry::Elided(e) => self.elision(e, BASE),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text of every line, with every `…` and joined line replaced by what it stands in for.
    fn expanded(rows: &[Row], out: &mut Vec<String>) {
        for row in rows {
            match row {
                Row::Line(l) => out.push(format!(
                    "{}{}",
                    " ".repeat(l.indent),
                    l.spans.iter().map(|s| s.text.as_str()).collect::<String>()
                )),
                Row::Blank => out.push(String::new()),
                Row::Elided(e) => match &e.hidden {
                    Hidden::Rows(rows) => expanded(rows, out),
                    Hidden::Items(items) => {
                        for item in items {
                            let ItemBody::Rows(rows) = &item.body else {
                                panic!("hidden items are compacted to rows")
                            };
                            expanded(rows, out);
                        }
                    }
                },
                Row::Folded { rows, .. } => expanded(rows, out),
            }
        }
    }

    #[test]
    fn elisions_hold_what_they_hide() {
        let body: String = (0..20).map(|i| format!("    let x{i} = {i};\n")).collect();
        let old_fn = format!("fn a() {{\n{body}    let y = 1;\n{body}}}\n");
        let new_fn = old_fn.replace("let y = 1;", "let y = 2;");
        let other = "fn b() {\n    one();\n    two();\n    three();\n}\n";
        let old: Revision = [("lib.rs", format!("{old_fn}\n{other}"))]
            .into_iter()
            .collect();
        let new: Revision = [("lib.rs", format!("{new_fn}\n{other}"))]
            .into_iter()
            .collect();
        let review = diff("example", &old, &new);
        let FileContent::Rust(module) = &review.files[0].content else {
            panic!("expected a rust file")
        };
        let ScopeEntry::Item(item) = &module.scope.entries[0] else {
            panic!("expected an item")
        };
        let ItemBody::Rows(rows) = &item.body else {
            panic!("expected rows")
        };
        assert!(rows.iter().any(|r| matches!(r, Row::Elided(_))));
        let mut lines = Vec::new();
        expanded(rows, &mut lines);
        // the changed statement is shown as a removed row followed by an added row
        let expected: Vec<String> = new_fn
            .replace("let y = 2;", "let y = 1;\n    let y = 2;")
            .lines()
            .map(String::from)
            .collect();
        assert_eq!(lines, expected);

        // the unchanged fn b is behind the `…` at the end of the module, with its body behind another
        let trailing = module.scope.trailing.as_ref().unwrap();
        let Hidden::Items(items) = &trailing.hidden else {
            panic!("expected hidden items")
        };
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name.as_deref(), Some("fn b"));
        let mut lines = Vec::new();
        expanded(&[Row::Elided(trailing.clone())], &mut lines);
        assert_eq!(lines, other.lines().collect::<Vec<_>>());
    }

    fn strip_ansi(s: &str) -> String {
        let mut out = String::new();
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                for c in chars.by_ref() {
                    if c == 'm' {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn ansi_matches_plain_without_markers() {
        let old: Revision = [("lib.rs", "fn a() -> u32 {\n    1\n}\n\nfn b() {}\n")]
            .into_iter()
            .collect();
        let new: Revision = [("lib.rs", "fn a() -> u64 {\n    1\n}\n\nfn c() {}\n")]
            .into_iter()
            .collect();
        let review = diff("example", &old, &new);
        let plain = render(&review);
        let ansi = render_styled(&review, Style::Ansi);
        assert!(plain.contains("[-u32-]{+u64+}"), "{plain}");
        assert!(ansi.contains(&format!("{}u32{}", ansi::REMOVED_SPAN, ansi::RESET)));
        assert!(ansi.contains(&format!("{}+    fn c() {{}}{}", ansi::GREEN, ansi::RESET)));
        let unmarked = ["[-", "-]", "{+", "+}"]
            .iter()
            .fold(plain, |s, m| s.replace(m, ""));
        assert_eq!(strip_ansi(&ansi), unmarked);
    }
}
