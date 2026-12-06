//! Word diffs for the contents of string literals and comments.

use crate::lcs::{Tie, gaps, lcs};
use crate::model::{Span, SpanKind};

pub fn push(spans: &mut Vec<Span>, kind: SpanKind, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.kind == kind
    {
        last.text.push_str(text);
        return;
    }
    spans.push(Span {
        kind,
        text: text.to_owned(),
    });
}

/// Split into words, returning their byte ranges.
fn words(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices() {
        if c.is_whitespace() {
            if let Some(s) = start.take() {
                out.push((s, i));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        out.push((s, text.len()));
    }
    out
}

/// Split a gap into its leading whitespace, the part from its first to last word, and its trailing whitespace.
fn split_ws(gap: &str) -> (&str, &str, &str) {
    let trimmed_start = gap.trim_start();
    let lead = &gap[..gap.len() - trimmed_start.len()];
    let middle = trimmed_start.trim_end();
    let trail = &trimmed_start[middle.len()..];
    (lead, middle, trail)
}

/// Word diff `old` against `new`, see the readme's "String literals and comment text".
pub fn diff(old: &str, new: &str, out: &mut Vec<Span>) {
    let ow = words(old);
    let nw = words(new);
    let pairs = lcs(
        &ow,
        &nw,
        |a, b| old[a.0..a.1] == new[b.0..b.1],
        Tie::SkipOld,
    );
    let mut prev_o = 0;
    let mut prev_n = 0;
    let mut first = true;
    let n_pairs = pairs.len();
    for k in 0..=n_pairs {
        let (o_end, n_end, at_end) = if k < n_pairs {
            (ow[pairs[k].0].0, nw[pairs[k].1].0, false)
        } else {
            (old.len(), new.len(), true)
        };
        let o_gap = &old[prev_o..o_end];
        let n_gap = &new[prev_n..n_end];
        gap(o_gap, n_gap, first, at_end, out);
        if k < n_pairs {
            let (s, e) = nw[pairs[k].1];
            push(out, SpanKind::Unchanged, &new[s..e]);
            prev_o = ow[pairs[k].0].1;
            prev_n = e;
        }
        first = false;
    }
}

fn gap(o_gap: &str, n_gap: &str, at_start: bool, at_end: bool, out: &mut Vec<Span>) {
    let (o_lead, o_mid, _) = split_ws(o_gap);
    let (n_lead, n_mid, n_trail) = split_ws(n_gap);
    match (o_mid.is_empty(), n_mid.is_empty()) {
        (true, true) => {
            if o_gap == n_gap {
                push(out, SpanKind::Unchanged, n_gap);
            } else {
                push(out, SpanKind::Removed, o_gap);
                push(out, SpanKind::Added, n_gap);
            }
        }
        (true, false) => {
            // only added
            if at_end && !at_start {
                push(out, SpanKind::Added, &n_gap[..n_lead.len() + n_mid.len()]);
                push(out, SpanKind::Unchanged, n_trail);
            } else {
                push(out, SpanKind::Unchanged, n_lead);
                push(out, SpanKind::Added, &n_gap[n_lead.len()..]);
            }
        }
        (false, true) => {
            // only removed
            if at_end && !at_start {
                push(out, SpanKind::Removed, &o_gap[..o_lead.len() + o_mid.len()]);
                push(out, SpanKind::Unchanged, n_gap);
            } else {
                push(out, SpanKind::Unchanged, n_gap);
                push(out, SpanKind::Removed, &o_gap[o_lead.len()..]);
            }
        }
        (false, false) => {
            push(out, SpanKind::Unchanged, n_lead);
            push(out, SpanKind::Removed, o_mid);
            push(out, SpanKind::Added, n_mid);
            push(out, SpanKind::Unchanged, n_trail);
        }
    }
}

/// Split a string literal token into prefix, contents and suffix.
fn split_literal(text: &str) -> Option<(&str, &str, &str)> {
    // the prefix and suffix include any raw string hashes and literal suffix
    let open = text.find('"')?;
    let close = text.rfind('"')?;
    if close <= open {
        return None;
    }
    Some((&text[..open + 1], &text[open + 1..close], &text[close..]))
}

/// Word diff two string literal tokens.
/// A changed prefix or suffix, such as a raw string gaining a hash, is marked on its own.
pub fn diff_literal(old: &str, new: &str) -> Vec<Span> {
    let mut out = Vec::new();
    match (split_literal(old), split_literal(new)) {
        (Some((op, oc, os)), Some((np, nc, ns))) => {
            delimiter(op, np, &mut out);
            diff(oc, nc, &mut out);
            delimiter(os, ns, &mut out);
        }
        _ => {
            push(&mut out, SpanKind::Removed, old);
            push(&mut out, SpanKind::Added, new);
        }
    }
    out
}

fn delimiter(old: &str, new: &str, out: &mut Vec<Span>) {
    if old == new {
        push(out, SpanKind::Unchanged, new);
    } else {
        push(out, SpanKind::Removed, old);
        push(out, SpanKind::Added, new);
    }
}

/// The marker of a line comment, such as `//`, `///` or `//!`.
pub fn comment_marker(text: &str) -> &str {
    for m in ["///", "//!", "//", "/*!", "/**", "/*"] {
        if text.starts_with(m) {
            // `////` is a plain comment, not a doc comment
            if m == "///" && text.starts_with("////") {
                return "//";
            }
            return m;
        }
    }
    ""
}

/// Word diff two comment tokens, the marker is diffed as its own word.
pub fn diff_comment(old: &str, new: &str) -> Vec<Span> {
    let om = comment_marker(old);
    let nm = comment_marker(new);
    let mut out = Vec::new();
    if om == nm {
        push(&mut out, SpanKind::Unchanged, nm);
    } else {
        push(&mut out, SpanKind::Removed, om);
        push(&mut out, SpanKind::Added, nm);
    }
    diff(&old[om.len()..], &new[nm.len()..], &mut out);
    out
}

/// Whether a changed comment line pair is shown as a single `~` line,
/// see the readme's "Comments".
pub fn comment_pair_qualifies(old: &str, new: &str) -> bool {
    let ow: Vec<&str> = old[comment_marker(old).len()..]
        .split_whitespace()
        .collect();
    let nw: Vec<&str> = new[comment_marker(new).len()..]
        .split_whitespace()
        .collect();
    if ow == nw {
        return true;
    }
    let mut lead = 0;
    while lead < ow.len() && lead < nw.len() && ow[lead] == nw[lead] {
        lead += 1;
    }
    let mut trail = 0;
    while trail < ow.len() - lead
        && trail < nw.len() - lead
        && ow[ow.len() - 1 - trail] == nw[nw.len() - 1 - trail]
    {
        trail += 1;
    }
    if lead == 0 && trail == 0 {
        return false;
    }
    let left =
        ow[lead..ow.len() - trail].join(" ").len() + nw[lead..nw.len() - trail].join(" ").len();
    left < 50
}

/// How a line of a multi-line string literal changed, see [`diff_lines`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewLine {
    Same,
    /// Shown with a word diff against this old line.
    Paired(usize),
    Added,
}

/// The line diff of a multi-line string literal, see [`diff_lines`].
pub struct LineDiff {
    /// How each new line changed.
    pub lines: Vec<NewLine>,
    /// The removed old lines, each with the new line it is shown before, `lines.len()` for after
    /// the last one.
    pub removed: Vec<(usize, usize)>,
}

/// Diff the lines of a multi-line string literal, see design.md's "String literals and comment text".
pub fn diff_lines(old: &[&str], new: &[&str]) -> LineDiff {
    let pairs = lcs(old, new, |a, b| a == b, Tie::SkipOld);
    let mut lines = vec![NewLine::Added; new.len()];
    for &(_, j) in &pairs {
        lines[j] = NewLine::Same;
    }
    let mut removed = Vec::new();
    for (or, nr) in gaps(&pairs, old.len(), new.len()) {
        let paired = or.len() == nr.len()
            && or
                .clone()
                .zip(nr.clone())
                .all(|(i, j)| comment_pair_qualifies(old[i], new[j]));
        if paired {
            for (i, j) in or.zip(nr) {
                lines[j] = NewLine::Paired(i);
            }
        } else {
            removed.extend(or.map(|i| (nr.start, i)));
        }
    }
    LineDiff { lines, removed }
}
