//! A plain line based diff, for non-Rust files and files that fail to parse.

use crate::lcs::{Tie, lcs};
use crate::model::{Elision, Hidden, Line, LineCounts, Row, Span, SpanKind};

const CONTEXT: usize = 3;

fn row(text: &str, kind: SpanKind) -> Row {
    let text = text.trim_end();
    // an added or removed blank line is still a change, so it keeps its marker
    if text.is_empty() && kind == SpanKind::Unchanged {
        return Row::Blank;
    }
    let trimmed = text.trim_start();
    Row::Line(Line {
        indent: text.len() - trimmed.len(),
        spans: vec![Span {
            kind,
            text: trimmed.to_owned(),
        }],
    })
}

/// The lines added and removed between two versions of a file, compared exactly, unlike [`diff`],
/// which ignores trailing whitespace.
pub fn line_counts(old: &[u8], new: &[u8]) -> LineCounts {
    fn lines(text: &[u8]) -> Vec<&[u8]> {
        let text = text.strip_suffix(b"\n").unwrap_or(text);
        if text.is_empty() {
            return Vec::new();
        }
        text.split(|b| *b == b'\n').collect()
    }
    let (ol, nl) = (lines(old), lines(new));
    let kept = lcs(&ol, &nl, |a, b| a == b, Tie::SkipOld).len();
    LineCounts {
        added: nl.len() - kept,
        removed: ol.len() - kept,
    }
}

pub fn diff(old: &str, new: &str) -> Vec<Row> {
    let ol: Vec<&str> = old.lines().collect();
    let nl: Vec<&str> = new.lines().collect();
    let pairs = lcs(&ol, &nl, |a, b| a.trim_end() == b.trim_end(), Tie::SkipOld);

    // (row, changed)
    let mut all: Vec<(Row, bool)> = Vec::new();
    let (mut pi, mut pj) = (0, 0);
    for k in 0..=pairs.len() {
        let (i, j) = if k < pairs.len() {
            pairs[k]
        } else {
            (ol.len(), nl.len())
        };
        for line in &ol[pi..i] {
            all.push((row(line, SpanKind::Removed), true));
        }
        for line in &nl[pj..j] {
            all.push((row(line, SpanKind::Added), true));
        }
        if k < pairs.len() {
            all.push((row(nl[j], SpanKind::Unchanged), false));
        }
        pi = i + 1;
        pj = j + 1;
    }

    let n = all.len();
    let mut show = vec![false; n];
    for (i, (_, changed)) in all.iter().enumerate() {
        if *changed {
            for s in show
                .iter_mut()
                .take((i + CONTEXT + 1).min(n))
                .skip(i.saturating_sub(CONTEXT))
            {
                *s = true;
            }
        }
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        if show[i] {
            out.push(all[i].0.clone());
            i += 1;
            continue;
        }
        let start = i;
        while i < n && !show[i] {
            i += 1;
        }
        if i - start == 1 {
            out.push(all[start].0.clone());
        } else {
            let indent = match &all[start].0 {
                Row::Line(l) => l.indent,
                _ => 0,
            };
            out.push(Row::Elided(Elision {
                indent,
                hidden: Hidden::Rows(all[start..i].iter().map(|r| r.0.clone()).collect()),
            }));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(old: &str, new: &str) -> (usize, usize) {
        let c = line_counts(old.as_bytes(), new.as_bytes());
        (c.added, c.removed)
    }

    #[test]
    fn counts_lines_added_and_removed() {
        assert_eq!(counts("", ""), (0, 0));
        assert_eq!(counts("", "a\nb\n"), (2, 0));
        assert_eq!(counts("a\nb", ""), (0, 2));
        assert_eq!(counts("a\nb\nc\n", "a\nx\nc\nd\n"), (2, 1));
        // a changed line is one removed and one added, trailing whitespace included
        assert_eq!(counts("a \n", "a\n"), (1, 1));
        // a blank line is a line
        assert_eq!(counts("a\n", "a\n\n"), (1, 0));
    }
}
