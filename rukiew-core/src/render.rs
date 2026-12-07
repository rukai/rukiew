//! Lays out a token matching as rows of code, in the new layout.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

use crate::lexer::{Source, TokKind};
use crate::model::{Line, Row, Span, SpanKind};
use crate::tokendiff::{St, TokMatch};
use crate::words::{LineDiff, NewLine, diff, diff_comment, diff_lines, diff_literal, push};

/// A row together with where it sits in the new layout.
#[derive(Debug, Clone)]
pub struct RowInfo {
    pub row: Row,
    /// The new line this row displays, `None` for rows of removed code.
    pub line: Option<usize>,
    /// For rows of removed code, the new line they are placed before.
    pub anchor: usize,
}

impl RowInfo {
    pub fn changed(&self) -> bool {
        match &self.row {
            Row::Line(l) => l.kind() != crate::LineKind::Unchanged,
            _ => false,
        }
    }
}

#[derive(Default)]
struct BlankChanges {
    /// New lines that are added blank lines.
    added: HashSet<usize>,
    /// Removed blank lines shown before the rows of a removed run.
    before_run: BTreeMap<usize, usize>,
    /// Removed blank lines shown before a new line, after any removed code placed before it.
    before_line: BTreeMap<usize, usize>,
}

struct Run {
    toks: Vec<usize>,
    /// Inserted before this new token.
    k: usize,
    own_row: bool,
    /// For own rows split off after an inline head, such as the statements after the `{` of a
    /// removed block: the old line of the head. The rows follow the new line that the head is
    /// shown on, indented relative to it as they were to the head's line.
    after_head: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
enum Piece {
    Tok(usize),
    /// Part of a token spanning lines.
    TokPart(usize, usize),
    Removed(usize),
}

/// An added or removed blank line, marked like any other changed line.
pub fn changed_blank(kind: SpanKind) -> Row {
    Row::Line(Line {
        indent: 0,
        spans: vec![Span {
            kind,
            text: String::new(),
        }],
    })
}

/// Normalize the whitespace between two old tokens for inline display.
fn norm_ws(o: &Source, prev: usize, next: usize) -> String {
    let between = &o.text[o.tokens[prev].end..o.tokens[next].start];
    if !between.contains('\n') {
        return between.to_owned();
    }
    let next_text = o.text(next);
    let prev_text = o.text(prev);
    if matches!(next_text, "." | "?" | ")" | "]" | "," | ";")
        || matches!(prev_text, "(" | "[")
        || next_text.starts_with('.')
    {
        String::new()
    } else {
        " ".to_owned()
    }
}

/// The text of each line of a token spanning lines.
fn tok_lines(src: &Source, t: usize) -> Vec<&str> {
    let tok = &src.tokens[t];
    (tok.line..=tok.end_line)
        .map(|line| {
            let ls = src.line_start(line);
            let start = if line == tok.line { tok.start } else { ls };
            let end = if line == tok.end_line {
                tok.end
            } else {
                ls + src.line_text(line).len()
            };
            &src.text[start..end]
        })
        .collect()
}

pub struct Renderer<'a> {
    pub o: &'a Source,
    pub n: &'a Source,
    pub m: &'a TokMatch,
    pub o_range: Range<usize>,
    pub n_range: Range<usize>,
}

impl Renderer<'_> {
    fn counterpart(&self, nt: usize) -> Option<usize> {
        match self.m.new_st(nt) {
            St::Same(o) | St::Modified(o) => Some(o),
            _ => None,
        }
    }

    fn counterpart_old(&self, ot: usize) -> Option<usize> {
        match self.m.old_st(ot) {
            St::Same(n) | St::Modified(n) => Some(n),
            _ => None,
        }
    }

    /// The new counterpart of the first kept old token after `t` on its line, if only removed
    /// tokens are between them.
    fn next_kept_on_line(&self, t: usize) -> Option<usize> {
        let line = self.o.tokens[t].line;
        for x in t + 1..self.o_range.end {
            if self.o.tokens[x].line != line {
                return None;
            }
            match self.m.old_st(x) {
                St::Changed if !self.o.is_sep[x] && !self.o.is(x, ";") => {}
                St::Same(n) | St::Modified(n) => return Some(n),
                _ => return None,
            }
        }
        None
    }

    fn runs(&self) -> Vec<Run> {
        let n_start = self.n_range.start;
        let n_end = self.n_range.end;
        let mut runs: Vec<Run> = Vec::new();
        let mut last_new: Option<usize> = None;
        let mut open = false;
        for t in self.o_range.clone() {
            match self.m.old_st(t) {
                St::Same(nt) | St::Modified(nt) => {
                    last_new = Some(nt);
                    open = false;
                }
                St::Sep => {}
                St::Changed => {
                    let mut k = last_new.map(|x| x + 1).unwrap_or(n_start).min(n_end);
                    if k < n_end
                        && self.n.is_sep[k]
                        && self.m.new_st(k) == St::Sep
                        && (k + 1 == n_end || self.n.starts_line(k + 1))
                    {
                        k += 1;
                    }
                    if open
                        && let Some(run) = runs.last_mut()
                        && run.k == k
                    {
                        run.toks.push(t);
                    } else {
                        runs.push(Run {
                            toks: vec![t],
                            k,
                            own_row: false,
                            after_head: None,
                        });
                        open = true;
                    }
                }
            }
        }
        for run in &mut runs {
            // removed code starting a line, such as a removed `pub`, goes directly before the
            // kept code that followed it on its line, past any code added before that
            let last = *run.toks.last().unwrap();
            if self.o.starts_line(run.toks[0])
                && !run
                    .toks
                    .iter()
                    .any(|&t| self.o.is_sep[t] || self.o.is(t, ";"))
                && let Some(c) = self.next_kept_on_line(last)
                && c >= run.k
                && (run.k..c).all(|x| self.m.new_st(x) == St::Changed)
            {
                run.k = c;
            }
        }
        for run in &mut runs {
            run.own_row = if run.k >= n_end {
                true
            } else if run.k == n_start {
                // only if the removed code took whole lines in the old layout
                let last = *run.toks.last().unwrap();
                let end_line = self.o.tokens[last].end_line;
                let next_line = (last + 1 < self.o_range.end).then(|| self.o.tokens[last + 1].line);
                next_line.is_none_or(|l| l > end_line)
            } else {
                // a removal at the start of a line gets its own row, unless it is
                // replaced by code that shares its line with unchanged code
                let k_line = self.n.tokens[run.k].line;
                let line_added = self
                    .n_range
                    .clone()
                    .filter(|&t| self.n.tokens[t].line == k_line)
                    .all(|t| self.m.new_st(t) == St::Changed);
                // removed code starting a line and followed on it by kept code, such as a removed
                // `pub`, stays inline before that code
                let last = *run.toks.last().unwrap();
                let line_prefix = self.o.starts_line(run.toks[0])
                    && last + 1 < self.o_range.end
                    && self.o.tokens[last + 1].line == self.o.tokens[last].end_line
                    && self.counterpart_old(last + 1) == Some(run.k);
                (self.n.starts_line(run.k)
                    && !line_prefix
                    && (self.m.new_st(run.k) != St::Changed || line_added))
                    || run
                        .toks
                        .iter()
                        .any(|t| self.o.tokens[*t].line != self.o.tokens[*t].end_line)
            };
        }
        // a run covering whole old lines along with part of a line is split: the whole lines
        // get their own rows, a partial first or last line is shown inline
        let mut split = Vec::with_capacity(runs.len());
        for run in runs {
            let starts: Vec<usize> = (0..run.toks.len())
                .filter(|&i| self.o.starts_line(run.toks[i]))
                .collect();
            let last = *run.toks.last().unwrap();
            let tail_partial = last + 1 < self.o_range.end
                && self.o.tokens[last + 1].line == self.o.tokens[last].end_line;
            let (Some(&head_end), Some(&last_start)) = (starts.first(), starts.last()) else {
                split.push(run);
                continue;
            };
            let tail_start = if tail_partial {
                last_start
            } else {
                run.toks.len()
            };
            if head_end >= tail_start || (head_end == 0 && tail_start == run.toks.len()) {
                split.push(run);
                continue;
            }
            // the head is shown inline before a token in the middle of a line, the whole lines follow that line
            let mid_line = head_end > 0 && run.k < self.n_range.end && !self.n.starts_line(run.k);
            let after_head = mid_line.then(|| self.o.tokens[run.toks[0]].line);
            for (range, own_row, after_head) in [
                (0..head_end, false, None),
                (head_end..tail_start, true, after_head),
                (tail_start..run.toks.len(), false, None),
            ] {
                if !range.is_empty() {
                    split.push(Run {
                        toks: run.toks[range].to_vec(),
                        k: run.k,
                        own_row,
                        after_head,
                    });
                }
            }
        }
        split
    }

    fn target_indent(&self, k: usize) -> usize {
        let n_start = self.n_range.start;
        if self.n_range.is_empty() {
            return 0;
        }
        let at_end = k >= self.n_range.end;
        let is_close = !at_end && matches!(self.n.tokens[k].kind, TokKind::Close(_));
        if k == n_start || (!at_end && !is_close && self.n.starts_line(k)) {
            let k = k.min(self.n_range.end - 1);
            return self.n.line_indent(self.n.tokens[k].line);
        }
        if is_close && let Some(open) = self.matching_open(k) {
            return self.n.line_indent(self.n.tokens[open].line) + 4;
        }
        let a = k - 1;
        let indent = self.n.line_indent(self.n.tokens[a].line);
        if matches!(self.n.tokens[a].kind, TokKind::Open(_)) {
            indent + 4
        } else {
            indent
        }
    }

    fn matching_open(&self, close: usize) -> Option<usize> {
        let mut depth = 0;
        for t in (self.n_range.start..=close).rev() {
            match self.n.tokens[t].kind {
                TokKind::Close(_) => depth += 1,
                TokKind::Open(_) => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(t);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn own_rows(&self, run: &Run, out: &mut Vec<RowInfo>, anchor: usize) {
        let mut toks: &[usize] = &run.toks;
        while let Some((&first, rest)) = toks.split_first() {
            if self.o.is_sep[first] {
                toks = rest;
            } else {
                break;
            }
        }
        let (Some(&t0), Some(&t1)) = (toks.first(), toks.last()) else {
            return;
        };
        let start_line = self.o.tokens[t0].line;
        let target = match run.after_head {
            Some(head_line) => {
                let k_line = self.n.tokens[run.k].line;
                self.n.line_indent(k_line)
                    + self
                        .o
                        .line_indent(start_line)
                        .saturating_sub(self.o.line_indent(head_line))
            }
            None => self.target_indent(run.k),
        };
        // a removed element of a list matches its siblings, a lone closing bracket is not an
        // element, nor are a removed comment or attribute of a kept element
        let ends_elem = t1 + 1 >= self.o_range.end
            || self.o.is(t1 + 1, ",")
            || matches!(self.o.tokens[t1 + 1].kind, TokKind::Close(_));
        let append_sep = !self.o.is(t1, ",")
            && ends_elem
            && self.o.tokens[t1].kind != TokKind::Comment
            && !matches!(self.o.tokens[t0].kind, TokKind::Close(_))
            && run.k > self.n_range.start
            && self.n.is(run.k - 1, ",");
        let end_line = self.o.tokens[t1].end_line;
        let first_col = self.o.tokens[t0].col;
        // indentation is kept relative to the first line
        let base = self.o.line_indent(start_line);
        for line in start_line..=end_line {
            let text = self.o.line_text(line);
            let line_start = self.o.line_start(line);
            let from = if line == start_line { first_col } else { 0 };
            let to = if line == end_line {
                (self.o.tokens[t1].end - line_start).min(text.len())
            } else {
                text.len()
            };
            let slice = &text[from.min(to)..to];
            if slice.trim().is_empty() {
                out.push(RowInfo {
                    row: changed_blank(SpanKind::Removed),
                    line: None,
                    anchor,
                });
                continue;
            }
            let old_indent = if line == start_line {
                base
            } else {
                slice.len() - slice.trim_start().len()
            };
            let mut content = slice.trim().to_owned();
            if line == end_line && append_sep {
                content.push(',');
            }
            out.push(RowInfo {
                row: Row::Line(Line {
                    indent: target + old_indent.saturating_sub(base),
                    spans: vec![Span {
                        kind: SpanKind::Removed,
                        text: content,
                    }],
                }),
                line: None,
                anchor,
            });
        }
    }

    pub fn rows(&self) -> Vec<RowInfo> {
        let runs = self.runs();
        let mut out = Vec::new();
        if self.n_range.is_empty() {
            return out;
        }
        let n_start = self.n_range.start;
        let n_end = self.n_range.end;
        let first_line = self.n.tokens[n_start].line;
        let last_line = self.n.tokens[n_end - 1].end_line;

        let mut inline_at: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut own_at: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (i, run) in runs.iter().enumerate() {
            if run.own_row {
                own_at.entry(run.k).or_default().push(i);
            } else {
                inline_at.entry(run.k).or_default().push(i);
            }
        }

        // inline removed code that followed code on its old line stays at the end of the line
        // before, rather than moving to the start of the next line
        let trails = |r: usize| {
            let run = &runs[r];
            run.k > n_start
                && (run.k >= n_end || self.n.starts_line(run.k))
                && !self.o.starts_line(run.toks[0])
        };
        let mut lines: BTreeMap<usize, Vec<Piece>> = BTreeMap::new();
        let mut trailing: Vec<(usize, usize)> = Vec::new();
        for t in self.n_range.clone() {
            let tok = &self.n.tokens[t];
            if let Some(rs) = inline_at.get(&t) {
                for &r in rs {
                    if trails(r) {
                        trailing.push((self.n.tokens[t - 1].end_line, r));
                    } else {
                        lines.entry(tok.line).or_default().push(Piece::Removed(r));
                    }
                }
            }
            if tok.line == tok.end_line {
                lines.entry(tok.line).or_default().push(Piece::Tok(t));
            } else {
                for (i, line) in (tok.line..=tok.end_line).enumerate() {
                    lines.entry(line).or_default().push(Piece::TokPart(t, i));
                }
            }
        }

        if let Some(rs) = inline_at.get(&n_end) {
            for &r in rs {
                trailing.push((self.n.tokens[n_end - 1].end_line, r));
            }
        }
        for (line, r) in trailing {
            lines.entry(line).or_default().push(Piece::Removed(r));
        }

        // own rows anchored to the first token of a line come before that line
        let mut own_by_line: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (&k, rs) in &own_at {
            for &r in rs {
                let line = if k >= n_end {
                    last_line + 1
                } else if runs[r].after_head.is_some() {
                    self.n.tokens[k].line + 1
                } else {
                    self.n.tokens[k].line
                };
                own_by_line.entry(line).or_default().push(r);
            }
        }

        // the removed lines of multi-line string literals, shown before the new line they precede
        let mut str_removed: BTreeMap<usize, Vec<Row>> = BTreeMap::new();
        for t in self.n_range.clone() {
            let Some((o, plan)) = self.string_lines(t) else {
                continue;
            };
            let o_lines = tok_lines(self.o, o);
            for (before, i) in plan.removed {
                let line = (self.n.tokens[t].line + before).min(self.n.tokens[t].end_line);
                // continuation lines keep their whitespace, it is part of the string
                let (indent, text) = if i == 0 {
                    (self.n.tokens[t].col, o_lines[0])
                } else {
                    (0, o_lines[i])
                };
                let row = if text.trim().is_empty() {
                    changed_blank(SpanKind::Removed)
                } else {
                    Row::Line(Line {
                        indent,
                        spans: vec![Span {
                            kind: SpanKind::Removed,
                            text: text.to_owned(),
                        }],
                    })
                };
                str_removed.entry(line).or_default().push(row);
            }
        }

        let blanks = self.blank_changes(&runs, &lines);
        let removed_blanks = |out: &mut Vec<RowInfo>, count: usize, anchor: usize| {
            for _ in 0..count {
                out.push(RowInfo {
                    row: changed_blank(SpanKind::Removed),
                    line: None,
                    anchor,
                });
            }
        };

        for line in first_line..=last_line + 1 {
            if let Some(rs) = own_by_line.get(&line) {
                for &r in rs {
                    let count = blanks.before_run.get(&r).copied().unwrap_or(0);
                    removed_blanks(&mut out, count, line);
                    self.own_rows(&runs[r], &mut out, line);
                }
            }
            for row in str_removed.remove(&line).into_iter().flatten() {
                out.push(RowInfo {
                    row,
                    line: None,
                    anchor: line,
                });
            }
            let count = blanks.before_line.get(&line).copied().unwrap_or(0);
            removed_blanks(&mut out, count, line);
            if line > last_line {
                break;
            }
            match lines.get(&line) {
                Some(pieces) => {
                    let l = self.render_line(pieces, &runs);
                    out.push(RowInfo {
                        row: Row::Line(l),
                        line: Some(line),
                        anchor: line,
                    });
                }
                None => out.push(RowInfo {
                    row: if blanks.added.contains(&line) {
                        changed_blank(SpanKind::Added)
                    } else {
                        Row::Blank
                    },
                    line: Some(line),
                    anchor: line,
                }),
            }
        }
        out
    }

    /// The blank lines added and removed between each pair of consecutive kept tokens.
    ///
    /// Blank lines are compared by count, the first ones of the new version are the kept ones.
    /// Blank lines within removed code shown on its own rows are shown by those rows.
    fn blank_changes(&self, runs: &[Run], lines: &BTreeMap<usize, Vec<Piece>>) -> BlankChanges {
        let mut out = BlankChanges::default();
        let covered: HashSet<usize> = runs
            .iter()
            .filter(|r| r.own_row)
            .flat_map(|r| {
                let first = r
                    .toks
                    .iter()
                    .find(|&&t| !self.o.is_sep[t])
                    .unwrap_or(&r.toks[0]);
                let last = *r.toks.last().unwrap();
                self.o.tokens[*first].line..=self.o.tokens[last].end_line
            })
            .collect();
        let kept: Vec<(usize, usize)> = self
            .n_range
            .clone()
            .filter_map(|t| Some((t, self.counterpart(t)?)))
            .collect();
        for pair in kept.windows(2) {
            let [(a, oa), (b, ob)] = *pair else {
                unreachable!()
            };
            let new: Vec<usize> = (self.n.tokens[a].end_line + 1..self.n.tokens[b].line)
                .filter(|l| !lines.contains_key(l))
                .collect();
            let old: Vec<usize> = self
                .o
                .blank_lines(oa, ob)
                .filter(|l| !covered.contains(l))
                .collect();
            out.added.extend(new.iter().skip(old.len()));
            for &l in old.iter().skip(new.len()) {
                // placed before the old code that followed it
                let next = (oa + 1..=ob)
                    .find(|&x| self.o.tokens[x].line > l)
                    .unwrap_or(ob);
                match runs
                    .iter()
                    .position(|r| r.own_row && r.toks.contains(&next))
                {
                    Some(r) => *out.before_run.entry(r).or_default() += 1,
                    None => *out.before_line.entry(self.n.tokens[b].line).or_default() += 1,
                }
            }
        }
        out
    }

    /// For a modified multi-line string literal: its old token and its line diff.
    fn string_lines(&self, t: usize) -> Option<(usize, LineDiff)> {
        let tok = &self.n.tokens[t];
        let St::Modified(o) = self.m.new_st(t) else {
            return None;
        };
        if tok.line == tok.end_line {
            return None;
        }
        Some((o, diff_lines(&tok_lines(self.o, o), &tok_lines(self.n, t))))
    }

    fn tok_status(&self, t: usize) -> St {
        self.m.new_st(t)
    }

    fn render_line(&self, pieces: &[Piece], runs: &[Run]) -> Line {
        let n = self.n;
        let indent = match pieces.iter().find(|p| !matches!(p, Piece::Removed(_))) {
            Some(Piece::Tok(t)) => n.tokens[*t].col,
            Some(Piece::TokPart(t, 0)) => n.tokens[*t].col,
            _ => 0,
        };
        let mut spans: Vec<Span> = Vec::new();
        // byte offset in the new source after the previous emitted new text
        let mut prev_end: Option<usize> = None;
        // the previous unchanged token, for whitespace comparison
        let mut prev_anchor: Option<usize> = None;
        let mut i = 0;
        let is_unchanged = |p: &Piece| match p {
            Piece::Tok(t) | Piece::TokPart(t, _) => self.tok_status(*t) != St::Changed,
            Piece::Removed(_) => false,
        };
        while i < pieces.len() {
            let p = pieces[i];
            if is_unchanged(&p) {
                let (t, text, start, end) = self.piece_text(p);
                if let Some(pe) = prev_end {
                    push(&mut spans, SpanKind::Unchanged, &n.text[pe..start]);
                }
                match (p, self.tok_status(t)) {
                    (Piece::TokPart(_, line), St::Modified(o)) => {
                        match self.string_lines(t).unwrap().1.lines[line] {
                            NewLine::Same => push(&mut spans, SpanKind::Unchanged, text),
                            NewLine::Added => push(&mut spans, SpanKind::Added, text),
                            NewLine::Paired(i) => {
                                let mut ws = Vec::new();
                                diff(tok_lines(self.o, o)[i], text, &mut ws);
                                for s in ws {
                                    push(&mut spans, s.kind, &s.text);
                                }
                            }
                        }
                    }
                    (_, St::Modified(o)) => {
                        let old = self.o.text(o);
                        let new = n.text(t);
                        let ws = if n.tokens[t].kind == TokKind::Comment {
                            diff_comment(old.trim_end(), new.trim_end())
                        } else {
                            diff_literal(old, new)
                        };
                        for s in ws {
                            push(&mut spans, s.kind, &s.text);
                        }
                    }
                    _ => push(&mut spans, SpanKind::Unchanged, text),
                }
                prev_end = Some(end);
                prev_anchor = Some(t);
                i += 1;
                continue;
            }
            // a cluster of changes between two unchanged tokens
            let start = i;
            while i < pieces.len() && !is_unchanged(&pieces[i]) {
                i += 1;
            }
            let cluster = &pieces[start..i];
            let next = pieces.get(i).map(|p| self.piece_text(*p));
            let added: Vec<(usize, usize)> = cluster
                .iter()
                .filter_map(|p| match p {
                    Piece::Tok(_) | Piece::TokPart(..) => {
                        let (_, _, s, e) = self.piece_text(*p);
                        Some((s, e))
                    }
                    _ => None,
                })
                .collect();
            let removed: Vec<usize> = cluster
                .iter()
                .filter_map(|p| match p {
                    Piece::Removed(r) => Some(*r),
                    _ => None,
                })
                .collect();
            let next_start = next.map(|(_, _, s, _)| s);
            let added_text = added.first().map(|f| &n.text[f.0..added.last().unwrap().1]);
            let ws_a1 = match (added.first(), prev_end) {
                (Some(f), Some(pe)) => &n.text[pe..f.0],
                _ => "",
            };
            let ws_a2 = match (added.last(), next_start) {
                (Some(l), Some(ns)) => &n.text[l.1..ns],
                _ => "",
            };
            let removed_text = self.removed_text(&removed, runs);
            match (added_text, removed_text) {
                (Some(a), None) => {
                    // whitespace that existed in the old version at this spot is unchanged
                    let w_old = match (prev_anchor.and_then(|p| self.counterpart(p)), next) {
                        (Some(po), Some((nt, ..))) => match self.counterpart(nt) {
                            Some(no) if no > po => {
                                let between =
                                    &self.o.text[self.o.tokens[po].end..self.o.tokens[no].start];
                                if between.trim().is_empty() {
                                    if between.contains('\n') {
                                        " ".to_owned()
                                    } else {
                                        between.to_owned()
                                    }
                                } else {
                                    String::new()
                                }
                            }
                            _ => String::new(),
                        },
                        _ => String::new(),
                    };
                    if !w_old.is_empty() && ws_a1 == w_old {
                        push(&mut spans, SpanKind::Unchanged, ws_a1);
                        push(&mut spans, SpanKind::Added, &format!("{a}{ws_a2}"));
                    } else if !w_old.is_empty() && ws_a2 == w_old {
                        push(&mut spans, SpanKind::Added, &format!("{ws_a1}{a}"));
                        push(&mut spans, SpanKind::Unchanged, ws_a2);
                    } else {
                        push(&mut spans, SpanKind::Added, &format!("{ws_a1}{a}{ws_a2}"));
                    }
                }
                (None, Some((r, ws_r1, ws_r2))) => {
                    let ws_n = match (prev_end, next_start) {
                        (Some(pe), Some(ns)) => &n.text[pe..ns],
                        _ => "",
                    };
                    let ws_r1 = if prev_end.is_none() {
                        String::new()
                    } else {
                        ws_r1
                    };
                    let ws_r2 = if next_start.is_none() {
                        String::new()
                    } else {
                        ws_r2
                    };
                    if !ws_n.is_empty() && ws_r1 == ws_n {
                        push(&mut spans, SpanKind::Unchanged, ws_n);
                        push(&mut spans, SpanKind::Removed, &format!("{r}{ws_r2}"));
                    } else if !ws_n.is_empty() && ws_r2 == ws_n {
                        push(&mut spans, SpanKind::Removed, &format!("{ws_r1}{r}"));
                        push(&mut spans, SpanKind::Unchanged, ws_n);
                    } else if ws_n.is_empty() {
                        push(&mut spans, SpanKind::Removed, &format!("{ws_r1}{r}{ws_r2}"));
                    } else {
                        push(&mut spans, SpanKind::Unchanged, ws_n);
                        push(&mut spans, SpanKind::Removed, &r);
                    }
                }
                (Some(a), Some((r, _, _))) => {
                    push(&mut spans, SpanKind::Unchanged, ws_a1);
                    push(&mut spans, SpanKind::Removed, &r);
                    push(&mut spans, SpanKind::Added, a);
                    push(&mut spans, SpanKind::Unchanged, ws_a2);
                }
                (None, None) => {}
            }
            prev_end = next_start;
            prev_anchor = None;
        }
        Line { indent, spans }
    }

    /// The text of a piece: (token, text, start byte, end byte).
    fn piece_text(&self, p: Piece) -> (usize, &str, usize, usize) {
        match p {
            Piece::Tok(t) => {
                let tok = &self.n.tokens[t];
                (t, self.n.text(t), tok.start, tok.end)
            }
            Piece::TokPart(t, i) => {
                let tok = &self.n.tokens[t];
                let line = tok.line + i;
                let ls = self.n.line_start(line);
                let start = if i == 0 { tok.start } else { ls };
                let end = if line == tok.end_line {
                    tok.end
                } else {
                    ls + self.n.line_text(line).len()
                };
                (t, &self.n.text[start..end], start, end)
            }
            Piece::Removed(_) => unreachable!(),
        }
    }

    /// The text of the removed runs of a cluster, with the old whitespace before and after it.
    fn removed_text(&self, removed: &[usize], runs: &[Run]) -> Option<(String, String, String)> {
        let first = runs[*removed.first()?].toks[0];
        let last = *runs[*removed.last()?].toks.last().unwrap();
        let mut text = String::new();
        let mut prev: Option<usize> = None;
        for &r in removed {
            for &t in &runs[r].toks {
                if let Some(p) = prev {
                    text.push_str(&norm_ws(self.o, p, t));
                }
                text.push_str(self.o.text(t));
                prev = Some(t);
            }
        }
        let ws1 = if first > 0 {
            norm_ws(self.o, first - 1, first)
        } else {
            String::new()
        };
        let ws2 = if last + 1 < self.o.tokens.len() {
            norm_ws(self.o, last, last + 1)
        } else {
            String::new()
        };
        Some((text, ws1, ws2))
    }
}

/// Rows for code shown in its own layout, all with the same span kind.
pub fn whole_rows(
    src: &Source,
    range: Range<usize>,
    kind: SpanKind,
    indent_delta: isize,
) -> Vec<Row> {
    let mut out = Vec::new();
    if range.is_empty() {
        return out;
    }
    let t0 = range.start;
    let t1 = range.end - 1;
    let start_line = src.tokens[t0].line;
    let end_line = src.tokens[t1].end_line;
    for line in start_line..=end_line {
        let text = src.line_text(line);
        let line_start = src.line_start(line);
        let from = if line == start_line {
            src.tokens[t0].col
        } else {
            0
        };
        let to = if line == end_line {
            (src.tokens[t1].end - line_start).min(text.len())
        } else {
            text.len()
        };
        let slice = &text[from.min(to)..to];
        if slice.trim().is_empty() {
            out.push(match kind {
                SpanKind::Unchanged => Row::Blank,
                _ => changed_blank(kind),
            });
            continue;
        }
        let indent = if line == start_line {
            from
        } else {
            slice.len() - slice.trim_start().len()
        };
        out.push(Row::Line(Line {
            indent: (indent as isize + indent_delta).max(0) as usize,
            spans: vec![Span {
                kind,
                text: slice.trim().to_owned(),
            }],
        }));
    }
    out
}

/// Turn plain rows into row infos for the new layout.
pub fn infos_for_new(src: &Source, range: Range<usize>, kind: SpanKind) -> Vec<RowInfo> {
    if range.is_empty() {
        return Vec::new();
    }
    let start_line = src.tokens[range.start].line;
    whole_rows(src, range, kind, 0)
        .into_iter()
        .enumerate()
        .map(|(i, row)| RowInfo {
            row,
            line: Some(start_line + i),
            anchor: start_line + i,
        })
        .collect()
}
