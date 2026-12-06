//! Structural matching of the tokens of two versions of an item.
//!
//! The result says, for every token, whether it is unchanged, modified
//! (a string literal or comment that is shown with a word diff), or
//! added/removed. Layout is decided later, from this matching.

use std::collections::HashSet;
use std::ops::Range;

use crate::lcs::{Tie, align, gaps, lcs};
use crate::lexer::{Source, TokKind};
use crate::syntax::{
    Atom, Elem, GDelim, Group, SeqKind, atom_key, atom_tokens, elem_key, first_tok, is_comment,
    last_tok, skip_prefix,
};
use crate::words::comment_pair_qualifies;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum St {
    /// Unchanged, with the index of the token in the other version.
    Same(usize),
    /// Matched but its text changed, shown with a word diff.
    Modified(usize),
    /// Added (new version) or removed (old version).
    Changed,
    /// A list separator that is not part of an added or removed element, never marked.
    Sep,
}

#[derive(Debug)]
pub struct TokMatch {
    pub o_start: usize,
    pub n_start: usize,
    pub old: Vec<St>,
    pub new: Vec<St>,
}

impl TokMatch {
    pub fn old_st(&self, t: usize) -> St {
        self.old[t - self.o_start]
    }
    pub fn new_st(&self, t: usize) -> St {
        self.new[t - self.n_start]
    }
}

/// Whether two elements of a gap may be paired, see [`Differ::pair_gap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pairing {
    Never,
    /// Such as two fields of the same name.
    Always,
    BySimilarity,
}

pub struct Differ<'a> {
    pub o: &'a Source,
    pub n: &'a Source,
    pairs: Vec<(usize, usize, bool)>,
    old_taken: Vec<usize>,
    new_taken: Vec<usize>,
    /// Old tokens that are not part of the comparison and must not be shown.
    old_ignored: Vec<usize>,
    /// New tokens that are shown as unchanged without being compared.
    new_plain: Vec<usize>,
}

const PRIMITIVES: &[&str] = &[
    "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32",
    "f64", "bool", "char", "str", "String", "Self", "self",
];

impl<'a> Differ<'a> {
    pub fn new(o: &'a Source, n: &'a Source) -> Self {
        Differ {
            o,
            n,
            pairs: Vec::new(),
            old_taken: Vec::new(),
            new_taken: Vec::new(),
            old_ignored: Vec::new(),
            new_plain: Vec::new(),
        }
    }

    pub fn finish(self, o_range: Range<usize>, n_range: Range<usize>) -> TokMatch {
        let mut old: Vec<St> = o_range
            .clone()
            .map(|t| {
                if self.o.is_sep[t] {
                    St::Sep
                } else {
                    St::Changed
                }
            })
            .collect();
        let mut new: Vec<St> = n_range
            .clone()
            .map(|t| {
                if self.n.is_sep[t] {
                    St::Sep
                } else {
                    St::Changed
                }
            })
            .collect();
        let oi = |t: usize| o_range.contains(&t).then(|| t - o_range.start);
        let ni = |t: usize| n_range.contains(&t).then(|| t - n_range.start);
        for &t in &self.old_taken {
            if let Some(i) = oi(t) {
                old[i] = St::Changed;
            }
        }
        for &t in &self.new_taken {
            if let Some(i) = ni(t) {
                new[i] = St::Changed;
            }
        }
        for &t in &self.old_ignored {
            if let Some(i) = oi(t) {
                old[i] = St::Sep;
            }
        }
        for &t in &self.new_plain {
            if let Some(i) = ni(t) {
                new[i] = St::Sep;
            }
        }
        for &(ot, nt, modified) in &self.pairs {
            let (Some(i), Some(j)) = (oi(ot), ni(nt)) else {
                continue;
            };
            if modified {
                // a multi-line string literal is diffed line by line, which needs lines on both sides
                let o_multi = self.o.tokens[ot].line != self.o.tokens[ot].end_line;
                let n_multi = self.n.tokens[nt].line != self.n.tokens[nt].end_line;
                let strings = self.o.tokens[ot].kind == TokKind::Str
                    && self.n.tokens[nt].kind == TokKind::Str;
                if (o_multi || n_multi) && !(o_multi && n_multi && strings) {
                    continue;
                }
                old[i] = St::Modified(nt);
                new[j] = St::Modified(ot);
            } else {
                old[i] = St::Same(nt);
                new[j] = St::Same(ot);
            }
        }
        absorb_seps(&mut old);
        absorb_seps(&mut new);
        TokMatch {
            o_start: o_range.start,
            n_start: n_range.start,
            old,
            new,
        }
    }

    pub fn ignore_old(&mut self, tokens: impl IntoIterator<Item = usize>) {
        self.old_ignored.extend(tokens);
    }

    pub fn plain_new(&mut self, tokens: impl IntoIterator<Item = usize>) {
        self.new_plain.extend(tokens);
    }

    pub fn pair(&mut self, o: usize, n: usize) {
        self.pairs.push((o, n, false));
    }

    fn mark(&self) -> (usize, usize, usize) {
        (self.pairs.len(), self.old_taken.len(), self.new_taken.len())
    }

    fn reset(&mut self, mark: (usize, usize, usize)) {
        self.pairs.truncate(mark.0);
        self.old_taken.truncate(mark.1);
        self.new_taken.truncate(mark.2);
    }

    /// Diff two module or scope items.
    pub fn diff_item(&mut self, o: &Elem, n: &Elem) {
        self.diff_elem_pair(o, n, None);
    }

    // ---------------------------------------------------------------- equal

    fn match_flat(&mut self, ot: &[usize], nt: &[usize]) {
        let pairs = lcs(
            ot,
            nt,
            |a, b| self.o.key_text(*a) == self.n.key_text(*b),
            Tie::SkipOld,
        );
        for (i, j) in pairs {
            self.pairs.push((ot[i], nt[j], false));
        }
    }

    fn match_equal_atoms(&mut self, oa: &[Atom], na: &[Atom]) {
        if oa.len() != na.len() {
            let (mut ot, mut nt) = (Vec::new(), Vec::new());
            oa.iter().for_each(|a| atom_tokens(a, &mut ot));
            na.iter().for_each(|a| atom_tokens(a, &mut nt));
            self.match_flat(&ot, &nt);
            return;
        }
        for (a, b) in oa.iter().zip(na) {
            self.match_equal_atom(a, b);
        }
    }

    fn match_equal_group(&mut self, o: &Group, n: &Group) {
        if let (Some(a), Some(b)) = (o.open, n.open) {
            self.pair(a, b);
        }
        if let (Some(a), Some(b)) = (o.close, n.close) {
            self.pair(a, b);
        }
        if o.elems.len() != n.elems.len() {
            let (mut ot, mut nt) = (Vec::new(), Vec::new());
            o.elems
                .iter()
                .for_each(|e| e.atoms.iter().for_each(|a| atom_tokens(a, &mut ot)));
            n.elems
                .iter()
                .for_each(|e| e.atoms.iter().for_each(|a| atom_tokens(a, &mut nt)));
            self.match_flat(&ot, &nt);
            return;
        }
        for (a, b) in o.elems.iter().zip(&n.elems) {
            self.match_equal_atoms(&a.atoms, &b.atoms);
        }
    }

    fn match_equal_atom(&mut self, o: &Atom, n: &Atom) {
        match (o, n) {
            (Atom::Tok(a), Atom::Tok(b)) => self.pair(*a, *b),
            (Atom::Group(a), Atom::Group(b)) => self.match_equal_group(a, b),
            (
                Atom::Attr {
                    hash: h1,
                    bang: b1,
                    group: g1,
                },
                Atom::Attr {
                    hash: h2,
                    bang: b2,
                    group: g2,
                },
            ) => {
                self.pair(*h1, *h2);
                if let (Some(a), Some(b)) = (b1, b2) {
                    self.pair(*a, *b);
                }
                self.match_equal_group(g1, g2);
            }
            (
                Atom::Generic {
                    head: h1,
                    group: g1,
                },
                Atom::Generic {
                    head: h2,
                    group: g2,
                },
            ) => {
                self.pair(*h1, *h2);
                self.match_equal_group(g1, g2);
            }
            _ => {
                let (mut ot, mut nt) = (Vec::new(), Vec::new());
                atom_tokens(o, &mut ot);
                atom_tokens(n, &mut nt);
                self.match_flat(&ot, &nt);
            }
        }
    }

    // ---------------------------------------------------------------- elements

    pub fn diff_group(&mut self, o: &Group, n: &Group) {
        if let (Some(a), Some(b)) = (o.open, n.open) {
            self.pair(a, b);
        }
        if let (Some(a), Some(b)) = (o.close, n.close) {
            self.pair(a, b);
        }
        let tie = match n.kind {
            SeqKind::Block | SeqKind::Arms => Tie::SkipOld,
            SeqKind::Comma => {
                let vertical = match (n.open, n.elems.first().and_then(|e| e.atoms.first())) {
                    (Some(open), Some(first)) => first_tok(first)
                        .is_some_and(|f| self.n.tokens[f].line > self.n.tokens[open].line),
                    _ => true,
                };
                if vertical { Tie::SkipOld } else { Tie::SkipNew }
            }
        };
        self.diff_elems(&o.elems, &n.elems, n.kind, tie);
    }

    fn diff_elems(&mut self, oe: &[Elem], ne: &[Elem], kind: SeqKind, tie: Tie) {
        let ok: Vec<String> = oe.iter().map(|e| elem_key(self.o, e)).collect();
        let nk: Vec<String> = ne.iter().map(|e| elem_key(self.n, e)).collect();
        let eq = lcs(&ok, &nk, |a, b| a == b, tie);
        let mut o_changed = vec![true; oe.len()];
        let mut n_changed = vec![true; ne.len()];
        let mut kept = Vec::new();
        for &(i, j) in &eq {
            self.match_equal_atoms(&oe[i].atoms, &ne[j].atoms);
            kept.push((i, j));
            o_changed[i] = false;
            n_changed[j] = false;
        }
        // fields are paired by name: a field whose name is still in the other version was moved,
        // it is not paired with a differently named field as if renamed
        let o_names: Vec<Option<&str>> = oe.iter().map(|e| field_name(self.o, e)).collect();
        let n_names: Vec<Option<&str>> = ne.iter().map(|e| field_name(self.n, e)).collect();
        let moved = |i: usize, j: usize| match (o_names[i], n_names[j]) {
            (Some(a), Some(b)) => {
                a != b && (n_names.contains(&Some(a)) || o_names.contains(&Some(b)))
            }
            _ => false,
        };
        for (or, nr) in gaps(&eq, oe.len(), ne.len()) {
            let pairs = self.pair_gap(&oe[or.clone()], &ne[nr.clone()], |i, j| {
                let (i, j) = (or.start + i, nr.start + j);
                if moved(i, j) {
                    Pairing::Never
                } else if o_names[i].is_some() && o_names[i] == n_names[j] {
                    Pairing::Always
                } else {
                    Pairing::BySimilarity
                }
            });
            for (i, j) in pairs {
                let (i, j) = (or.start + i, nr.start + j);
                if self.diff_elem_pair(&oe[i], &ne[j], Some(kind)) {
                    kept.push((i, j));
                    o_changed[i] = false;
                    n_changed[j] = false;
                }
            }
        }
        take_seps(self.o, oe, &o_changed, &mut self.old_taken);
        take_seps(self.n, ne, &n_changed, &mut self.new_taken);
        // the separator after an unchanged element, skipping separators taken by removed or added elements
        let effective = |elems: &[Elem], changed: &[bool], taken: &[usize], i: usize| {
            let mut k = i;
            loop {
                if let Some(s) = elems[k].sep
                    && !taken.contains(&s)
                {
                    return Some(s);
                }
                if k + 1 < elems.len() && changed[k + 1] {
                    k += 1;
                } else {
                    return None;
                }
            }
        };
        for (i, j) in kept {
            let a = effective(oe, &o_changed, &self.old_taken, i);
            let b = effective(ne, &n_changed, &self.new_taken, j);
            if let (Some(a), Some(b)) = (a, b) {
                self.pair(a, b);
            }
        }
    }

    /// Pair up the unmatched elements of a gap.
    fn pair_gap(
        &self,
        oe: &[Elem],
        ne: &[Elem],
        pairing: impl Fn(usize, usize) -> Pairing,
    ) -> Vec<(usize, usize)> {
        let mut pairs = align(
            oe.len(),
            ne.len(),
            |i, j| match pairing(i, j) {
                Pairing::Never => 0.0,
                Pairing::Always => 1.0,
                Pairing::BySimilarity => self.similarity(&oe[i], &ne[j]),
            },
            0.6,
        );
        // pair the leftovers of equal sized sub gaps in order
        let mut extra = Vec::new();
        for (or, nr) in gaps(&pairs, oe.len(), ne.len()) {
            let allowed = or
                .clone()
                .zip(nr.clone())
                .all(|(i, j)| pairing(i, j) != Pairing::Never);
            if or.len() == nr.len() && allowed {
                extra.extend(or.zip(nr));
            }
        }
        pairs.extend(extra);
        pairs.sort_unstable();
        pairs
    }

    fn similarity(&self, o: &Elem, n: &Elem) -> f64 {
        if let (Some(a), Some(b)) = (elem_head(self.o, o), elem_head(self.n, n))
            && a == b
        {
            return 1.0;
        }
        // both all tokens and only the words must be similar: punctuation, such as the
        // `( , , )` of every call, says little about similarity on its own
        let ot = code_tokens(self.o, o);
        let nt = code_tokens(self.n, n);
        let words = |src: &Source, toks: &[usize]| -> Vec<usize> {
            toks.iter()
                .copied()
                .filter(|t| {
                    !matches!(
                        src.tokens[*t].kind,
                        TokKind::Punct | TokKind::Open(_) | TokKind::Close(_)
                    )
                })
                .collect()
        };
        let ow = words(self.o, &ot);
        let nw = words(self.n, &nt);
        let all = self.dice(&ot, &nt);
        if ow.is_empty() && nw.is_empty() {
            all
        } else {
            all.min(self.dice(&ow, &nw))
        }
    }

    /// The Dice similarity of two token sequences.
    fn dice(&self, ot: &[usize], nt: &[usize]) -> f64 {
        if ot.is_empty() || nt.is_empty() {
            return 0.0;
        }
        let ot = &ot[..ot.len().min(300)];
        let nt = &nt[..nt.len().min(300)];
        let common = lcs(
            ot,
            nt,
            |a, b| self.o.key_text(*a) == self.n.key_text(*b),
            Tie::SkipOld,
        )
        .len();
        2.0 * common as f64 / (ot.len() + nt.len()) as f64
    }

    /// Diff a paired element, returns false if it was decided to show it as a removal and an addition.
    /// `kind` is the kind of the list the elements are in, `None` for a module or scope item.
    fn diff_elem_pair(&mut self, o: &Elem, n: &Elem, kind: Option<SeqKind>) -> bool {
        let mark = self.mark();
        let stmt = kind == Some(SeqKind::Block);
        if stmt && stmt_kind(self.o, o) != stmt_kind(self.n, n) {
            return false;
        }
        if self.segment_mode(n) {
            self.diff_segments(&o.atoms, &n.atoms);
        } else {
            self.diff_atoms(&o.atoms, &n.atoms);
        }
        let replaced = match kind {
            Some(SeqKind::Block) => {
                self.only_frame(mark.0, o)
                    || (stmt_kind(self.o, o) == "other" && self.rewritten(mark.0, o, n))
            }
            Some(SeqKind::Arms) => {
                // two block bodies are diffed statement by statement
                !(lone_block(self.o, arm_body(self.o, &o.atoms)).is_some()
                    && lone_block(self.n, arm_body(self.n, &n.atoms)).is_some())
                    && self.rewritten(mark.0, o, n)
            }
            _ => false,
        };
        if replaced {
            self.reset(mark);
            return false;
        }
        true
    }

    /// Whether so little of a statement or match arm was kept that it reads better as the old one
    /// removed and the new one added. Its frame, a `let` pattern or a match arm's pattern, does
    /// not count, nor do the contents of its blocks, which are diffed statement by statement.
    /// Elements wholly added to or removed from a list that is kept, such as the fields of a struct
    /// literal, are shown on rows of their own and do not count either.
    fn rewritten(&self, from: usize, o: &Elem, n: &Elem) -> bool {
        let o_paired: HashSet<usize> = self.pairs[from..].iter().map(|p| p.0).collect();
        let n_paired: HashSet<usize> = self.pairs[from..].iter().map(|p| p.1).collect();
        let ot = shallow_code_tokens(self.o, o, &o_paired);
        let nt = shallow_code_tokens(self.n, n, &n_paired);
        if ot.is_empty() || nt.is_empty() {
            return false;
        }
        let kept = self.pairs[from..]
            .iter()
            .filter(|(a, b, _)| ot.contains(a) && nt.contains(b))
            .count();
        let ratio = 2.0 * kept as f64 / (ot.len() + nt.len()) as f64;
        ratio < REWRITTEN
    }

    fn only_frame(&self, from: usize, o: &Elem) -> bool {
        let pattern = let_pattern(self.o, o);
        self.pairs[from..].iter().all(|&(ot, _, _)| {
            if pattern.as_ref().is_some_and(|r| r.contains(&ot)) {
                return true;
            }
            match self.o.tokens[ot].kind {
                TokKind::Punct | TokKind::Open(_) | TokKind::Close(_) => true,
                _ => matches!(self.o.text(ot), "let" | "mut" | "return" | "ref"),
            }
        })
    }

    /// A method chain laid out vertically is diffed link by link.
    fn segment_mode(&self, n: &Elem) -> bool {
        n.atoms.iter().any(|a| match a {
            Atom::Tok(t) => self.n.is(*t, ".") && self.n.starts_line(*t),
            _ => false,
        })
    }

    fn diff_segments(&mut self, oa: &[Atom], na: &[Atom]) {
        let os = segments(self.o, oa);
        let ns = segments(self.n, na);
        let ok: Vec<String> = os.iter().map(|s| atoms_key_of(self.o, s)).collect();
        let nk: Vec<String> = ns.iter().map(|s| atoms_key_of(self.n, s)).collect();
        let eq = lcs(&ok, &nk, |a, b| a == b, Tie::SkipOld);
        for &(i, j) in &eq {
            self.match_equal_atoms(os[i], ns[j]);
        }
        for (or, nr) in gaps(&eq, os.len(), ns.len()) {
            // the head is such as `.map_err(` or `foo(`, a group's contents are left out so a
            // changed argument does not prevent pairing
            let head = |src: &Source, s: &[Atom]| -> String {
                let mut key = String::new();
                for a in s.iter().filter(|a| !is_comment(src, a)).take(2) {
                    match a {
                        Atom::Group(g) => {
                            key.push_str(&format!("{:?}", g.delim));
                            break;
                        }
                        a => atom_key(src, a, &mut key),
                    }
                }
                key
            };
            let pairs = align(
                or.len(),
                nr.len(),
                |i, j| {
                    if head(self.o, os[or.start + i]) == head(self.n, ns[nr.start + j]) {
                        1.0
                    } else {
                        0.0
                    }
                },
                1.0,
            );
            for (i, j) in pairs {
                self.diff_atoms(os[or.start + i], ns[nr.start + j]);
            }
        }
    }

    // ---------------------------------------------------------------- atoms

    pub fn diff_atoms(&mut self, oa: &[Atom], na: &[Atom]) {
        let ok: Vec<String> = oa
            .iter()
            .map(|a| {
                let mut s = String::new();
                atom_key(self.o, a, &mut s);
                s
            })
            .collect();
        let nk: Vec<String> = na
            .iter()
            .map(|a| {
                let mut s = String::new();
                atom_key(self.n, a, &mut s);
                s
            })
            .collect();
        let eq = lcs(&ok, &nk, |a, b| a == b, Tie::SkipOld);
        for &(i, j) in &eq {
            self.match_equal_atom(&oa[i], &na[j]);
        }
        for (or, nr) in gaps(&eq, oa.len(), na.len()) {
            self.atom_gap(&oa[or], &na[nr]);
        }
    }

    fn atom_gap(&mut self, os: &[Atom], ns: &[Atom]) {
        // comments
        let oc: Vec<usize> = os
            .iter()
            .filter(|a| is_comment(self.o, a))
            .filter_map(first_tok)
            .collect();
        let nc: Vec<usize> = ns
            .iter()
            .filter(|a| is_comment(self.n, a))
            .filter_map(first_tok)
            .collect();
        if !oc.is_empty() && !nc.is_empty() {
            self.pair_comments(&oc, &nc);
        }
        if self.unwrap_block(os, ns) {
            return;
        }

        // structural atoms of the same kind are paired in order
        let mut o_used = vec![false; os.len()];
        let mut n_used = vec![false; ns.len()];
        let mut next_j = 0;
        for (i, a) in os.iter().enumerate() {
            if matches!(a, Atom::Tok(_)) {
                continue;
            }
            let found = (next_j..ns.len())
                .find(|&j| !matches!(ns[j], Atom::Tok(_)) && self.compatible(a, &ns[j]));
            if let Some(j) = found {
                self.diff_struct(a, &ns[j]);
                o_used[i] = true;
                n_used[j] = true;
                next_j = j + 1;
            }
        }

        let ol: Vec<&Atom> = os
            .iter()
            .enumerate()
            .filter(|(i, a)| !o_used[*i] && !is_comment(self.o, a))
            .map(|(_, a)| a)
            .collect();
        let nl: Vec<&Atom> = ns
            .iter()
            .enumerate()
            .filter(|(j, a)| !n_used[*j] && !is_comment(self.n, a))
            .map(|(_, a)| a)
            .collect();
        if ol.is_empty() || nl.is_empty() {
            return;
        }
        let structural = ol
            .iter()
            .chain(nl.iter())
            .any(|a| !matches!(a, Atom::Tok(_)));
        let (mut ot, mut nt) = (Vec::new(), Vec::new());
        ol.iter().for_each(|a| atom_tokens(a, &mut ot));
        nl.iter().for_each(|a| atom_tokens(a, &mut nt));
        ot.retain(|t| self.o.tokens[*t].kind != TokKind::Comment);
        nt.retain(|t| self.n.tokens[*t].kind != TokKind::Comment);
        let mut o_left = ot.clone();
        let mut n_left = nt.clone();
        if structural {
            let pairs = lcs(
                &ot,
                &nt,
                |a, b| self.o.key_text(*a) == self.n.key_text(*b),
                Tie::SkipOld,
            );
            if pairs.iter().any(|&(i, _)| !self.weak(ot[i])) {
                for &(i, j) in &pairs {
                    self.pair(ot[i], nt[j]);
                }
                let po: Vec<usize> = pairs.iter().map(|p| ot[p.0]).collect();
                let pn: Vec<usize> = pairs.iter().map(|p| nt[p.1]).collect();
                o_left.retain(|t| !po.contains(t));
                n_left.retain(|t| !pn.contains(t));
            }
        }
        // string literals are paired up and shown with a word diff
        let os_str: Vec<usize> = o_left
            .into_iter()
            .filter(|t| self.o.tokens[*t].kind == TokKind::Str)
            .collect();
        let ns_str: Vec<usize> = n_left
            .into_iter()
            .filter(|t| self.n.tokens[*t].kind == TokKind::Str)
            .collect();
        for (a, b) in os_str.into_iter().zip(ns_str) {
            self.pairs.push((a, b, true));
        }
    }

    /// A block replaced by an expression, such as the match arm body `{ let x = ..; (a, x) }`
    /// becoming `(a, b)`, is diffed by its tail expression, the rest of the block is removed.
    /// Likewise for an expression wrapped in a block.
    /// Without this the tokens of both are matched as one flat list, pairing brackets that do
    /// not belong together.
    fn unwrap_block(&mut self, os: &[Atom], ns: &[Atom]) -> bool {
        let (o, n) = (self.o, self.n);
        let (oa, na) = match (lone_block(o, os), lone_block(n, ns)) {
            (Some(g), None) => match tail_expr(o, g) {
                Some(t) => (t, ns),
                None => return false,
            },
            (None, Some(g)) => match tail_expr(n, g) {
                Some(t) => (os, t),
                None => return false,
            },
            _ => return false,
        };
        if self.dice(&code_tokens_of(o, oa), &code_tokens_of(n, na)) < 0.5 {
            return false;
        }
        self.diff_atoms(oa, na);
        true
    }

    fn weak(&self, t: usize) -> bool {
        match self.o.tokens[t].kind {
            TokKind::Punct | TokKind::Open(_) | TokKind::Close(_) => true,
            _ => PRIMITIVES.contains(&self.o.text(t)),
        }
    }

    fn compatible(&self, a: &Atom, b: &Atom) -> bool {
        match (a, b) {
            (Atom::Attr { .. }, Atom::Attr { .. }) => true,
            (Atom::Generic { head: h1, .. }, Atom::Generic { head: h2, .. }) => {
                self.o.text(*h1) == self.n.text(*h2)
            }
            (Atom::Group(g1), Atom::Group(g2)) => g1.delim == g2.delim,
            _ => false,
        }
    }

    fn diff_struct(&mut self, a: &Atom, b: &Atom) {
        match (a, b) {
            (
                Atom::Attr {
                    hash: h1,
                    bang: b1,
                    group: g1,
                },
                Atom::Attr {
                    hash: h2,
                    bang: b2,
                    group: g2,
                },
            ) => {
                self.pair(*h1, *h2);
                if let (Some(x), Some(y)) = (b1, b2) {
                    self.pair(*x, *y);
                }
                self.diff_group(g1, g2);
            }
            (
                Atom::Generic {
                    head: h1,
                    group: g1,
                },
                Atom::Generic {
                    head: h2,
                    group: g2,
                },
            ) => {
                self.pair(*h1, *h2);
                self.diff_group(g1, g2);
            }
            (Atom::Group(g1), Atom::Group(g2)) => self.diff_group(g1, g2),
            _ => {}
        }
    }

    fn pair_comments(&mut self, oc: &[usize], nc: &[usize]) {
        let eq = lcs(
            oc,
            nc,
            |a, b| self.o.key_text(*a) == self.n.key_text(*b),
            Tie::SkipOld,
        );
        for &(i, j) in &eq {
            self.pair(oc[i], nc[j]);
        }
        for (or, nr) in gaps(&eq, oc.len(), nc.len()) {
            let pairs: Vec<(usize, usize)> = or.zip(nr).map(|(i, j)| (oc[i], nc[j])).collect();
            if !pairs.is_empty()
                && pairs
                    .iter()
                    .all(|&(a, b)| comment_pair_qualifies(self.o.key_text(a), self.n.key_text(b)))
            {
                for (a, b) in pairs {
                    self.pairs.push((a, b, true));
                }
            }
        }
    }
}

/// The block that is the only code in `atoms`, such as the body of a match arm.
fn lone_block<'b>(src: &Source, atoms: &'b [Atom]) -> Option<&'b Group> {
    let mut code = atoms.iter().filter(|a| !is_comment(src, a));
    match (code.next(), code.next()) {
        (Some(Atom::Group(g)), None) if g.kind == SeqKind::Block && g.open.is_some() => Some(g),
        _ => None,
    }
}

/// The expression at the end of a block that gives its value, if it has one.
fn tail_expr<'b>(src: &Source, block: &'b Group) -> Option<&'b [Atom]> {
    let last = block.elems.last()?;
    let end = last.atoms.iter().rev().find_map(last_tok)?;
    (!src.is(end, ";")).then_some(&last.atoms[..])
}

fn code_tokens_of(src: &Source, atoms: &[Atom]) -> Vec<usize> {
    let mut out = Vec::new();
    atoms.iter().for_each(|a| atom_tokens(a, &mut out));
    out.retain(|t| src.tokens[*t].kind != TokKind::Comment);
    out
}

/// A separator inside added or removed code is part of it.
fn absorb_seps(st: &mut [St]) {
    for i in 0..st.len() {
        if st[i] != St::Sep {
            continue;
        }
        let prev = st[..i].iter().rev().find(|s| **s != St::Sep);
        let next = st[i + 1..].iter().find(|s| **s != St::Sep);
        if prev == Some(&St::Changed) && next == Some(&St::Changed) {
            st[i] = St::Changed;
        }
    }
}

/// Decide which separators an added or removed element takes with it.
fn take_seps(src: &Source, elems: &[Elem], changed: &[bool], taken: &mut Vec<usize>) {
    for i in 0..elems.len() {
        if !changed[i] {
            continue;
        }
        let code = elems[i].atoms.iter().filter(|a| !is_comment(src, a));
        let first = code.clone().find_map(first_tok);
        let last = code.clone().next_back().and_then(last_tok);
        let (Some(first), Some(last)) = (first, last) else {
            continue;
        };
        let at_start = (0..i).all(|k| changed[k]);
        let leading = if i > 0 { elems[i - 1].sep } else { None };
        if !at_start
            && let Some(s) = leading
            && src.tokens[s].line == src.tokens[first].line
            && !taken.contains(&s)
        {
            taken.push(s);
        } else if let Some(s) = elems[i].sep
            && src.tokens[s].line == src.tokens[last].end_line
        {
            taken.push(s);
        }
    }
}

/// Below this share of kept tokens a statement or match arm is shown as removed and added,
/// see [`Differ::rewritten`].
const REWRITTEN: f64 = 0.6;

/// The tokens of a match arm after its `=>`, all of them for any other element.
fn arm_body<'b>(src: &Source, atoms: &'b [Atom]) -> &'b [Atom] {
    match atoms
        .iter()
        .position(|a| matches!(a, Atom::Tok(t) if src.is(*t, "=>")))
    {
        Some(p) => &atoms[p + 1..],
        None => atoms,
    }
}

/// The code tokens of an element after its frame, see [`Differ::rewritten`], leaving out the
/// contents of its blocks.
fn shallow_code_tokens(src: &Source, e: &Elem, paired: &HashSet<usize>) -> Vec<usize> {
    fn walk(atom: &Atom, paired: &HashSet<usize>, out: &mut Vec<usize>) {
        match atom {
            Atom::Group(g) if g.open.is_some() && g.kind != SeqKind::Comma => {
                out.extend(g.open);
                out.extend(g.close);
            }
            Atom::Group(g) => {
                let kept = g.open.is_some_and(|t| paired.contains(&t));
                out.extend(g.open);
                for e in &g.elems {
                    let mut toks = Vec::new();
                    e.atoms.iter().for_each(|a| walk(a, paired, &mut toks));
                    if kept && !toks.iter().any(|t| paired.contains(t)) {
                        continue;
                    }
                    out.extend(toks);
                    out.extend(e.sep);
                }
                out.extend(g.close);
            }
            a => atom_tokens(a, out),
        }
    }
    // a block body compared with an expression is compared by its value
    let mut atoms = arm_body(src, &e.atoms);
    if let Some(block) = lone_block(src, atoms)
        && let Some(tail) = tail_expr(src, block)
    {
        atoms = tail;
    }
    let mut out = Vec::new();
    atoms.iter().for_each(|a| walk(a, paired, &mut out));
    if let Some(pattern) = let_pattern(src, e) {
        out.retain(|t| !pattern.contains(t));
    }
    out.retain(|t| src.tokens[*t].kind != TokKind::Comment && !src.is_sep[*t]);
    out
}

fn code_tokens(src: &Source, e: &Elem) -> Vec<usize> {
    let mut out = Vec::new();
    for a in &e.atoms {
        if !is_comment(src, a) {
            atom_tokens(a, &mut out);
        }
    }
    out.retain(|t| src.tokens[*t].kind != TokKind::Comment);
    out
}

/// The name of a named field, such as `foo` in `pub foo: u32` or in the struct literal field `foo: 1`.
fn field_name<'s>(src: &'s Source, e: &Elem) -> Option<&'s str> {
    let i = skip_prefix(src, &e.atoms);
    match (e.atoms.get(i), e.atoms.get(i + 1)) {
        (Some(Atom::Tok(name)), Some(Atom::Tok(colon)))
            if src.tokens[*name].kind == TokKind::Ident && src.is(*colon, ":") =>
        {
            Some(src.text(*name))
        }
        _ => None,
    }
}

/// The part of a statement that identifies it: `let x =`, or everything before its first block.
fn elem_head(src: &Source, e: &Elem) -> Option<String> {
    let code: Vec<&Atom> = e
        .atoms
        .iter()
        .filter(|a| !is_comment(src, a) && !matches!(a, Atom::Attr { .. }))
        .collect();
    let first = code.first()?;
    let mut key = String::new();
    if matches!(first, Atom::Tok(t) if src.is(*t, "let")) {
        for a in &code {
            atom_key(src, a, &mut key);
            if matches!(a, Atom::Tok(t) if src.is(*t, "=")) {
                return Some(key);
            }
        }
        return None;
    }
    for a in &code {
        if matches!(a, Atom::Group(g) if g.delim == GDelim::Brace) {
            return (!key.is_empty()).then_some(key);
        }
        atom_key(src, a, &mut key);
    }
    None
}

fn stmt_kind(src: &Source, e: &Elem) -> &'static str {
    let code: Vec<&Atom> = e
        .atoms
        .iter()
        .filter(|a| !is_comment(src, a) && !matches!(a, Atom::Attr { .. }))
        .collect();
    let mut idx = 0;
    if matches!(code.first(), Some(Atom::Tok(t)) if src.is(*t, "let")) {
        match code
            .iter()
            .position(|a| matches!(a, Atom::Tok(t) if src.is(*t, "=")))
        {
            Some(p) => idx = p + 1,
            None => return "other",
        }
    }
    match code.get(idx) {
        Some(Atom::Tok(t)) => match src.text(*t) {
            "if" => "if",
            "match" => "match",
            "loop" => "loop",
            "while" => "while",
            "for" => "for",
            "unsafe" => "unsafe",
            "async" => "async",
            "|" | "||" | "move" => "closure",
            _ => "other",
        },
        Some(Atom::Group(g)) if g.delim == GDelim::Brace => "block",
        _ => "other",
    }
}

/// The tokens of a `let` statement's pattern, from `let` to `=`.
fn let_pattern(src: &Source, e: &Elem) -> Option<Range<usize>> {
    let code: Vec<&Atom> = e.atoms.iter().filter(|a| !is_comment(src, a)).collect();
    let first = code.first().and_then(|a| first_tok(a))?;
    if !src.is(first, "let") {
        return None;
    }
    let eq = code.iter().find_map(|a| match a {
        Atom::Tok(t) if src.is(*t, "=") => Some(*t),
        _ => None,
    })?;
    Some(first..eq + 1)
}

/// The links of a method chain, each starting with its `.`.
/// A statement's closing `;` is a segment of its own, so it stays matched when links are added.
fn segments<'b>(src: &Source, atoms: &'b [Atom]) -> Vec<&'b [Atom]> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, a) in atoms.iter().enumerate() {
        let is = |text| matches!(a, Atom::Tok(t) if src.is(*t, text));
        if i > start && (is(".") || is(";")) {
            out.push(&atoms[start..i]);
            start = i;
        }
    }
    out.push(&atoms[start..]);
    out
}

fn atoms_key_of(src: &Source, atoms: &[Atom]) -> String {
    let mut s = String::new();
    for a in atoms {
        atom_key(src, a, &mut s);
    }
    s
}
