//! Decides which rows of an item are shown, see the readme's "Elision".

use std::collections::{BTreeMap, HashSet};

use crate::lexer::Source;
use crate::model::{Elision, Hidden, Line, Row, SpanKind};
use crate::render::RowInfo;
use crate::syntax::{Atom, Elem, GDelim, Group, first_tok_elem, is_comment, last_tok_elem};

/// A statement, or any other element of a block, in new layout lines.
#[derive(Debug)]
pub struct EStmt {
    pub first: usize,
    pub last: usize,
    pub blocks: Vec<EBlock>,
    /// Runs of leading `//` comment lines, as (first, last) lines.
    pub comments: Vec<(usize, usize)>,
}

/// A multi-line group, such as a block, a match body or a vertical list.
#[derive(Debug)]
pub struct EBlock {
    pub open: usize,
    pub close: usize,
    pub stmts: Vec<EStmt>,
    pub brace: bool,
    /// Struct fields or enum variants, elided with their own rule.
    /// This includes the fields of an enum variant.
    pub fields: bool,
    /// The `[ .. ]` of an attribute.
    pub attr: bool,
}

/// `fields` is the group of the item's struct fields or enum variants, if any.
pub fn build(src: &Source, elem: &Elem, fields: Option<&Group>) -> Option<EStmt> {
    build_elem(src, elem, fields, false)
}

/// `is_field` is set for a struct field or enum variant, whose own `{ .. }` or `( .. )` are fields too.
fn build_elem(src: &Source, elem: &Elem, fields: Option<&Group>, is_field: bool) -> Option<EStmt> {
    let first = first_tok_elem(elem)?;
    let last = last_tok_elem(elem)?;
    let mut blocks = Vec::new();
    collect_blocks(src, &elem.atoms, fields, is_field, &mut blocks);
    let mut comments: Vec<(usize, usize)> = Vec::new();
    for atom in elem.atoms.iter().take_while(|a| is_comment(src, a)) {
        let Atom::Tok(t) = atom else { continue };
        let tok = &src.tokens[*t];
        if !src.text(*t).starts_with("//") || !src.starts_line(*t) {
            continue;
        }
        match comments.last_mut() {
            Some(run) if run.1 + 1 == tok.line => run.1 = tok.line,
            _ => comments.push((tok.line, tok.line)),
        }
    }
    Some(EStmt {
        first: src.tokens[first].line,
        last: src.tokens[last].end_line,
        blocks,
        comments,
    })
}

fn collect_blocks(
    src: &Source,
    atoms: &[Atom],
    fields: Option<&Group>,
    is_field: bool,
    out: &mut Vec<EBlock>,
) {
    for atom in atoms {
        let (group, attr) = match atom {
            Atom::Group(g) => (g, false),
            Atom::Attr { group, .. } => (group, true),
            Atom::Generic { group, .. } => (group, false),
            Atom::Tok(_) => continue,
        };
        let (Some(open), Some(close)) = (group.open, group.close) else {
            continue;
        };
        let open = src.tokens[open].line;
        let close = src.tokens[close].line;
        if open == close {
            continue;
        }
        let is_fields = fields.is_some_and(|f| std::ptr::eq(f, group))
            || (is_field
                && matches!(atom, Atom::Group(_))
                && matches!(group.delim, GDelim::Brace | GDelim::Paren));
        out.push(EBlock {
            open,
            close,
            stmts: group
                .elems
                .iter()
                .filter_map(|e| build_elem(src, e, None, is_fields))
                .collect(),
            brace: group.delim == GDelim::Brace,
            fields: is_fields,
            attr,
        });
    }
}

struct Ctx {
    changed: HashSet<usize>,
    removed: Vec<usize>,
    show: HashSet<usize>,
    ellipsis: BTreeMap<usize, usize>,
    indent: BTreeMap<usize, usize>,
    blank: HashSet<usize>,
    /// An opening line shown joined with its closing line, by a `…` with this separator.
    joined: BTreeMap<usize, (usize, &'static str)>,
}

impl Ctx {
    fn has_change(&self, a: usize, b: usize) -> bool {
        (a..=b).any(|l| self.changed.contains(&l)) || self.removed.iter().any(|&x| a < x && x <= b)
    }

    fn show_range(&mut self, a: usize, b: usize) {
        for l in a..=b {
            self.show.insert(l);
        }
    }

    fn own_line(s: &EStmt, l: usize) -> bool {
        !s.blocks.iter().any(|b| b.open < l && l < b.close)
    }

    fn self_changed(&self, s: &EStmt) -> bool {
        (s.first..=s.last).any(|l| Self::own_line(s, l) && self.changed.contains(&l))
            || self.removed.iter().any(|&x| {
                s.first < x && x <= s.last && !s.blocks.iter().any(|b| b.open < x && x <= b.close)
            })
    }

    fn process_stmt(&mut self, s: &EStmt) {
        for l in s.first..=s.last {
            if Self::own_line(s, l) {
                self.show.insert(l);
            }
        }
        for b in &s.blocks {
            self.process_block(b);
        }
    }

    /// Hide a run of lines behind a `…`, or show it if it is a single line.
    fn elide_lines(&mut self, lines: &[usize]) {
        let real: Vec<usize> = lines.to_vec();
        if real.len() >= 2 {
            let indent = real
                .iter()
                .find(|l| !self.blank.contains(l))
                .and_then(|l| self.indent.get(l))
                .copied()
                .unwrap_or(0);
            self.ellipsis.insert(real[0], indent);
        } else {
            for l in real {
                self.show.insert(l);
            }
        }
    }

    /// After showing context, hide the remaining runs of a range.
    fn finish_range(&mut self, a: usize, b: usize) {
        let mut run = Vec::new();
        for l in a..=b {
            if self.show.contains(&l) {
                if !run.is_empty() {
                    self.elide_lines(&std::mem::take(&mut run));
                }
            } else {
                run.push(l);
            }
        }
        if !run.is_empty() {
            self.elide_lines(&run);
        }
    }

    fn compact(&mut self, s: &EStmt) {
        for l in s.first..=s.last {
            if Self::own_line(s, l) {
                self.show.insert(l);
            }
        }
        for b in &s.blocks {
            if b.close > b.open + 1 {
                if b.brace {
                    let content: Vec<usize> = (b.open + 1..b.close).collect();
                    self.elide_lines(&content);
                } else {
                    self.show_range(b.open + 1, b.close - 1);
                }
            }
        }
    }

    fn process_block(&mut self, b: &EBlock) {
        // units: statements, removed rows and changed lines between statements, such as an
        // added blank line, in display order
        #[derive(Clone, Copy)]
        enum Unit {
            Stmt(usize),
            Removed(usize),
            Line(usize),
        }
        let mut units: Vec<Unit> = Vec::new();
        let mut removed: Vec<usize> = self
            .removed
            .iter()
            .copied()
            .filter(|&x| {
                b.open < x && x <= b.close && !b.stmts.iter().any(|s| s.first < x && x <= s.last)
            })
            .collect();
        removed.sort_unstable();
        let mut lines: Vec<usize> = (b.open + 1..b.close)
            .filter(|l| {
                self.changed.contains(l) && !b.stmts.iter().any(|s| s.first <= *l && *l <= s.last)
            })
            .collect();
        // a removed row comes before the line it is placed before
        let mut between: Vec<(usize, bool, Unit)> = removed
            .iter()
            .map(|&x| (x, false, Unit::Removed(x)))
            .chain(lines.drain(..).map(|l| (l, true, Unit::Line(l))))
            .collect();
        between.sort_by_key(|&(at, line, _)| (at, line));
        let mut bi = 0;
        for (i, s) in b.stmts.iter().enumerate() {
            while bi < between.len() && between[bi].0 <= s.first {
                units.push(between[bi].2);
                bi += 1;
            }
            units.push(Unit::Stmt(i));
        }
        units.extend(between[bi..].iter().map(|b| b.2));

        let changed: Vec<bool> = units
            .iter()
            .map(|u| match u {
                Unit::Removed(_) | Unit::Line(_) => true,
                Unit::Stmt(i) => self.has_change(b.stmts[*i].first, b.stmts[*i].last),
            })
            .collect();

        if b.fields {
            self.field_rule(
                b,
                &units
                    .iter()
                    .map(|u| match u {
                        Unit::Stmt(i) => Some(*i),
                        Unit::Removed(_) | Unit::Line(_) => None,
                    })
                    .collect::<Vec<_>>(),
                &changed,
            );
            return;
        }

        for (u, unit) in units.iter().enumerate() {
            match *unit {
                Unit::Stmt(i) if changed[u] => self.process_stmt(&b.stmts[i]),
                Unit::Line(l) => {
                    self.show.insert(l);
                }
                _ => {}
            }
        }

        let changed_idx: Vec<usize> = (0..units.len()).filter(|&u| changed[u]).collect();
        let mut bounds: Vec<Option<usize>> = vec![None];
        bounds.extend(changed_idx.iter().map(|&u| Some(u)));
        bounds.push(None);
        for w in 0..bounds.len() - 1 {
            let (p, q) = (bounds[w], bounds[w + 1]);
            let lower = match p {
                None => b.open + 1,
                Some(u) => match units[u] {
                    Unit::Stmt(i) => b.stmts[i].last + 1,
                    Unit::Removed(x) => x,
                    Unit::Line(l) => l + 1,
                },
            };
            let upper = match q {
                None => b.close as isize - 1,
                Some(u) => match units[u] {
                    Unit::Stmt(i) => b.stmts[i].first as isize - 1,
                    Unit::Removed(x) | Unit::Line(x) => x as isize - 1,
                },
            };
            if upper < lower as isize {
                continue;
            }
            let upper = upper as usize;
            let count = upper + 1 - lower;
            if count <= 6 {
                self.show_range(lower, upper);
                continue;
            }
            let gap_units: Vec<usize> = {
                let from = p.map(|u| u + 1).unwrap_or(0);
                let to = q.unwrap_or(units.len());
                (from..to)
                    .filter_map(|u| match units[u] {
                        Unit::Stmt(i) => Some(i),
                        Unit::Removed(_) | Unit::Line(_) => None,
                    })
                    .collect()
            };
            let ctx_side = |side: Option<usize>| match side {
                None => false,
                Some(u) => match units[u] {
                    Unit::Removed(_) | Unit::Line(_) => true,
                    Unit::Stmt(i) => self.self_changed(&b.stmts[i]),
                },
            };
            let lower_ctx = ctx_side(p);
            let upper_ctx = ctx_side(q);
            let mut taken: HashSet<usize> = HashSet::new();
            if upper_ctx {
                self.take_context(b, gap_units.iter().rev().copied(), &mut taken);
            }
            if lower_ctx {
                self.take_context(b, gap_units.iter().copied(), &mut taken);
            }
            self.finish_range(lower, upper);
        }
    }

    fn take_context(
        &mut self,
        b: &EBlock,
        iter: impl Iterator<Item = usize>,
        taken: &mut HashSet<usize>,
    ) {
        let mut total = 0;
        let mut first = true;
        for i in iter {
            if taken.contains(&i) {
                break;
            }
            let s = &b.stmts[i];
            let size = s.last - s.first + 1;
            if first {
                if size > 3 {
                    self.compact(s);
                } else {
                    self.show_range(s.first, s.last);
                }
                taken.insert(i);
                total = size;
                first = false;
                continue;
            }
            if total + size <= 3 {
                self.show_range(s.first, s.last);
                taken.insert(i);
                total += size;
            } else {
                break;
            }
        }
    }

    fn field_rule(&mut self, b: &EBlock, units: &[Option<usize>], changed: &[bool]) {
        let n = units.len();
        let mut shown = vec![false; n];
        // the first fields show the shape of a type that is only included as context
        let context_only = !changed.iter().any(|c| *c);
        for u in 0..n {
            if (context_only && u < 6) || changed[u] {
                shown[u] = true;
            }
            if changed[u] {
                for s in shown
                    .iter_mut()
                    .take((u + 4).min(n))
                    .skip(u.saturating_sub(3))
                {
                    *s = true;
                }
            }
        }
        // a run of 1 hidden field is shown
        let mut u = 0;
        while u < n {
            if !shown[u] {
                let start = u;
                while u < n && !shown[u] {
                    u += 1;
                }
                if u - start == 1 {
                    shown[start] = true;
                } else {
                    let first_line = (start..u).find_map(|v| units[v]).map(|i| b.stmts[i].first);
                    if let Some(l) = first_line {
                        let indent = self.indent.get(&l).copied().unwrap_or(0);
                        self.ellipsis.insert(l, indent);
                    }
                }
            } else {
                u += 1;
            }
        }
        let mut prev_last = b.open;
        for u in 0..n {
            if let Some(i) = units[u] {
                let s = &b.stmts[i];
                if shown[u] {
                    // the lines between fields, such as blank lines
                    if prev_last + 1 < s.first {
                        self.show_range(prev_last + 1, s.first - 1);
                    }
                    if changed[u] {
                        self.changed_field(s);
                    } else {
                        self.neighbour_field(s);
                    }
                }
                prev_last = s.last;
            }
        }
        if prev_last + 1 < b.close {
            self.show_range(prev_last + 1, b.close - 1);
        }
    }

    /// A changed field is shown in full, except that the fields of a changed variant use the field rule.
    fn changed_field(&mut self, s: &EStmt) {
        for l in s.first..=s.last {
            if !s
                .blocks
                .iter()
                .any(|b| b.fields && b.open < l && l < b.close)
            {
                self.show.insert(l);
            }
        }
        for b in s.blocks.iter().filter(|b| b.fields) {
            self.process_block(b);
        }
    }

    /// An unchanged field shown next to a change, or at the start of a context type,
    /// is shown with long comments, long attributes and the contents of a variant elided.
    fn neighbour_field(&mut self, s: &EStmt) {
        self.show_range(s.first, s.last);
        for b in &s.blocks {
            let long_attr = b.attr && b.close - b.open + 1 > 3;
            // a `…` must replace at least 2 lines
            if (b.fields || long_attr) && b.close > b.open + 2 {
                for l in b.open + 1..=b.close {
                    self.show.remove(&l);
                }
                let sep = if b.brace { " … " } else { "…" };
                self.joined.insert(b.open, (b.close, sep));
            }
        }
        for &(first, last) in &s.comments {
            if last >= first + 3 {
                for l in first + 3..=last {
                    self.show.remove(&l);
                }
                let rest: Vec<usize> = (first + 3..=last).collect();
                self.elide_lines(&rest);
            }
        }
    }
}

fn ctx(rows: &[RowInfo]) -> Ctx {
    let mut c = Ctx {
        changed: HashSet::new(),
        removed: Vec::new(),
        show: HashSet::new(),
        ellipsis: BTreeMap::new(),
        indent: BTreeMap::new(),
        blank: HashSet::new(),
        joined: BTreeMap::new(),
    };
    for r in rows {
        match (r.line, &r.row) {
            (Some(l), Row::Line(line)) => {
                c.indent.insert(l, line.indent);
                if r.changed() {
                    c.changed.insert(l);
                }
            }
            (Some(l), Row::Blank) => {
                c.blank.insert(l);
            }
            (None, _) => c.removed.push(r.anchor),
            _ => {}
        }
    }
    c
}

fn assemble(rows: Vec<RowInfo>, c: &Ctx) -> Vec<Row> {
    let lines: BTreeMap<usize, Row> = rows
        .iter()
        .filter_map(|r| Some((r.line?, r.row.clone())))
        .collect();
    let mut out = Vec::new();
    // set while hidden rows belong to the `…` at the end of `out`
    let mut collecting = false;
    // a joined line being built: its closing line, the joined line and the rows it stands in for
    let mut fold: Option<(usize, Line, Vec<Row>)> = None;
    for r in rows {
        let Some(l) = r.line else {
            collecting = false;
            out.push(r.row);
            continue;
        };
        if let Some((close, _, hidden)) = &mut fold
            && l <= *close
        {
            let done = l == *close;
            hidden.push(r.row);
            if done {
                let (_, line, rows) = fold.take().unwrap();
                out.push(Row::Folded { line, rows });
            }
            continue;
        }
        if let (Some((close, sep)), Row::Line(open)) = (c.joined.get(&l), &r.row)
            && let Some(Row::Line(close_line)) = lines.get(close)
        {
            collecting = false;
            fold = Some((*close, join(open, sep, close_line), vec![r.row]));
        } else if c.show.contains(&l) {
            collecting = false;
            out.push(r.row);
        } else if let Some(&indent) = c.ellipsis.get(&l) {
            collecting = true;
            out.push(Row::Elided(Elision {
                indent,
                hidden: Hidden::Rows(vec![r.row]),
            }));
        } else if collecting
            && let Some(Row::Elided(Elision {
                hidden: Hidden::Rows(hidden),
                ..
            })) = out.last_mut()
        {
            hidden.push(r.row);
        }
    }
    out
}

/// An opening line and its closing line, such as `List {` and `},` becoming `List { … },`.
fn join(open: &Line, sep: &str, close: &Line) -> Line {
    let mut spans = open.spans.clone();
    crate::words::push(&mut spans, SpanKind::Unchanged, sep);
    for span in &close.spans {
        crate::words::push(&mut spans, span.kind, &span.text);
    }
    Line {
        indent: open.indent,
        spans,
    }
}

/// Elide the rows of an item.
pub fn elide(rows: Vec<RowInfo>, root: &EStmt) -> Vec<Row> {
    let mut c = ctx(&rows);
    c.process_stmt(root);
    assemble(rows, &c)
}

/// The rows of an unchanged item with the contents of its body replaced by `…`.
pub fn compact(rows: Vec<RowInfo>, root: &EStmt) -> Vec<Row> {
    let mut c = ctx(&rows);
    // only the outermost body is compacted
    let body = root
        .blocks
        .iter()
        .filter(|b| b.brace)
        .max_by_key(|b| b.close);
    for l in root.first..=root.last {
        c.show.insert(l);
    }
    if let Some(b) = body
        && b.close > b.open + 2
    {
        for l in b.open + 1..b.close {
            c.show.remove(&l);
        }
        let content: Vec<usize> = (b.open + 1..b.close).collect();
        c.elide_lines(&content);
    }
    assemble(rows, &c)
}
