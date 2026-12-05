//! A lightweight syntax tree built on top of the token stream.
//!
//! This is not a full Rust parser. It recognizes delimiter groups, generic
//! argument lists, attributes and splits every group into elements:
//! statements of a block, arms of a match, or the comma separated elements
//! of a list. That is enough structure to diff code structurally while
//! staying robust against macro input and code that is not rustfmt'd.

use crate::lexer::{Delim, Source, TokKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GDelim {
    Paren,
    Bracket,
    Brace,
    Angle,
    Root,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeqKind {
    /// Statements, split by `;` and by block ending statements.
    Block,
    /// Match arms, or macro rules.
    Arms,
    /// Comma separated elements.
    Comma,
}

#[derive(Debug)]
pub enum Atom {
    Tok(usize),
    Group(Group),
    /// `#[..]` or `#![..]`
    Attr {
        hash: usize,
        bang: Option<usize>,
        group: Group,
    },
    /// An identifier followed by generic arguments, such as `Option<u32>`.
    Generic {
        head: usize,
        group: Group,
    },
}

#[derive(Debug)]
pub struct Group {
    pub delim: GDelim,
    pub open: Option<usize>,
    pub close: Option<usize>,
    pub kind: SeqKind,
    pub elems: Vec<Elem>,
}

#[derive(Debug)]
pub struct Elem {
    pub atoms: Vec<Atom>,
    /// The separator following this element, for comma separated lists and match arms.
    pub sep: Option<usize>,
}

pub fn parse(src: &mut Source) -> Result<Group, String> {
    let mut pos = 0;
    let atoms = parse_atoms(src, &mut pos, None)?;
    let mut seps = Vec::new();
    let group = build_group(src, GDelim::Root, None, None, atoms, None, &mut seps);
    for sep in seps {
        src.is_sep[sep] = true;
    }
    Ok(group)
}

fn parse_atoms(src: &Source, pos: &mut usize, close: Option<Delim>) -> Result<Vec<Atom>, String> {
    let mut atoms = Vec::new();
    while *pos < src.tokens.len() {
        let tok = &src.tokens[*pos];
        match tok.kind {
            TokKind::Open(d) => {
                let open = *pos;
                *pos += 1;
                let inner = parse_atoms(src, pos, Some(d))?;
                atoms.push(Atom::Group(Group {
                    delim: match d {
                        Delim::Paren => GDelim::Paren,
                        Delim::Bracket => GDelim::Bracket,
                        Delim::Brace => GDelim::Brace,
                    },
                    open: Some(open),
                    close: Some(*pos),
                    kind: SeqKind::Comma,
                    // temporarily store the unsplit atoms as a single element
                    elems: vec![Elem {
                        atoms: inner,
                        sep: None,
                    }],
                }));
                *pos += 1;
            }
            TokKind::Close(d) => {
                if close == Some(d) {
                    return Ok(atoms);
                }
                return Err(format!(
                    "unmatched closing delimiter at line {}",
                    tok.line + 1
                ));
            }
            _ => {
                atoms.push(Atom::Tok(*pos));
                *pos += 1;
            }
        }
    }
    if close.is_some() {
        return Err("unclosed delimiter at end of file".to_owned());
    }
    Ok(atoms)
}

/// Turn the raw atoms of a group into its final form.
fn build_group(
    src: &Source,
    delim: GDelim,
    open: Option<usize>,
    close: Option<usize>,
    atoms: Vec<Atom>,
    hint: Option<SeqKind>,
    seps: &mut Vec<usize>,
) -> Group {
    let atoms = fold(src, atoms, seps);
    let kind = classify(src, delim, &atoms, hint);
    let elems = split(src, kind, atoms, seps);
    Group {
        delim,
        open,
        close,
        kind,
        elems,
    }
}

/// Recursively build nested groups, then fold attributes and generic argument lists.
fn fold(src: &Source, atoms: Vec<Atom>, seps: &mut Vec<usize>) -> Vec<Atom> {
    // build nested groups first, a brace group's kind depends on the keywords introducing it
    let hints: Vec<Option<SeqKind>> = (0..atoms.len())
        .map(|i| brace_hint(src, &atoms, i))
        .collect();
    let atoms: Vec<Atom> = atoms
        .into_iter()
        .zip(hints)
        .map(|(atom, hint)| match atom {
            Atom::Group(mut g) => {
                let inner = g.elems.pop().map(|e| e.atoms).unwrap_or_default();
                Atom::Group(build_group(
                    src, g.delim, g.open, g.close, inner, hint, seps,
                ))
            }
            other => other,
        })
        .collect();

    let mut atoms: Vec<Option<Atom>> = atoms.into_iter().map(Some).collect();
    let mut out: Vec<Atom> = Vec::with_capacity(atoms.len());
    let is_tok = |atoms: &[Option<Atom>], i: usize, text: &str| matches!(atoms.get(i), Some(Some(Atom::Tok(t))) if src.is(*t, text));
    let is_bracket = |atoms: &[Option<Atom>], i: usize| matches!(atoms.get(i), Some(Some(Atom::Group(g))) if g.delim == GDelim::Bracket);
    let mut i = 0;
    while i < atoms.len() {
        if is_tok(&atoms, i, "#") {
            let (bang, group_at) = if is_tok(&atoms, i + 1, "!") && is_bracket(&atoms, i + 2) {
                (true, i + 2)
            } else {
                (false, i + 1)
            };
            if is_bracket(&atoms, group_at) {
                let Some(Atom::Tok(hash)) = atoms[i].take() else {
                    unreachable!()
                };
                let bang = if bang {
                    let Some(Atom::Tok(b)) = atoms[i + 1].take() else {
                        unreachable!()
                    };
                    Some(b)
                } else {
                    None
                };
                let Some(Atom::Group(group)) = atoms[group_at].take() else {
                    unreachable!()
                };
                out.push(Atom::Attr { hash, bang, group });
                i = group_at + 1;
                continue;
            }
        }
        out.push(atoms[i].take().unwrap());
        i += 1;
    }

    fold_generics(src, out, seps)
}

fn is_ident(src: &Source, t: usize) -> bool {
    src.tokens[t].kind == TokKind::Ident
}

fn fold_generics(src: &Source, atoms: Vec<Atom>, seps: &mut Vec<usize>) -> Vec<Atom> {
    let mut atoms: Vec<Option<Atom>> = atoms.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(atoms.len());
    let mut i = 0;
    while i < atoms.len() {
        let is_open = |atoms: &[Option<Atom>], i: usize| -> bool {
            let Some(Atom::Tok(lt)) = &atoms[i] else {
                return false;
            };
            if !src.is(*lt, "<") || i == 0 {
                return false;
            }
            let Some(Atom::Tok(head)) = &atoms[i - 1] else {
                return false;
            };
            (is_ident(src, *head) || src.is(*head, "::"))
                && src.tokens[*head].end == src.tokens[*lt].start
        };
        if i + 1 < atoms.len() && is_open(&atoms, i + 1) {
            // find the matching `>`
            let mut depth = 0;
            let mut end = None;
            for (j, atom) in atoms.iter().enumerate().skip(i + 1) {
                match atom {
                    Some(Atom::Tok(t)) => {
                        let text = src.text(*t);
                        if text == "<" {
                            depth += 1;
                        } else if text == ">" {
                            depth -= 1;
                            if depth == 0 {
                                end = Some(j);
                                break;
                            }
                        } else if matches!(text, ";" | "=>" | "&&" | "||" | "{" | "}") {
                            break;
                        }
                    }
                    Some(Atom::Group(g)) if g.delim == GDelim::Brace => break,
                    _ => {}
                }
            }
            if let Some(end) = end {
                let Some(Atom::Tok(head)) = atoms[i].take() else {
                    unreachable!()
                };
                let Some(Atom::Tok(lt)) = atoms[i + 1].take() else {
                    unreachable!()
                };
                let Some(Atom::Tok(gt)) = atoms[end].take() else {
                    unreachable!()
                };
                let inner: Vec<Atom> = atoms[i + 2..end]
                    .iter_mut()
                    .map(|a| a.take().unwrap())
                    .collect();
                let inner = fold_generics(src, inner, seps);
                let elems = split(src, SeqKind::Comma, inner, seps);
                out.push(Atom::Generic {
                    head,
                    group: Group {
                        delim: GDelim::Angle,
                        open: Some(lt),
                        close: Some(gt),
                        kind: SeqKind::Comma,
                        elems,
                    },
                });
                i = end + 1;
                continue;
            }
        }
        out.push(atoms[i].take().unwrap());
        i += 1;
    }
    out
}

/// The kind of a brace group, from the keywords before it in the same statement.
fn brace_hint(src: &Source, atoms: &[Atom], i: usize) -> Option<SeqKind> {
    if !matches!(&atoms[i], Atom::Group(g) if g.delim == GDelim::Brace) {
        return None;
    }
    for atom in atoms[..i].iter().rev() {
        match atom {
            Atom::Tok(t) => match src.text(*t) {
                ";" => return None,
                "struct" | "enum" | "union" => return Some(SeqKind::Comma),
                "fn" | "impl" | "trait" | "mod" | "if" | "else" | "for" | "while" | "loop"
                | "unsafe" | "async" | "extern" => return Some(SeqKind::Block),
                _ => {}
            },
            Atom::Group(g) if g.delim == GDelim::Brace => return None,
            _ => {}
        }
    }
    None
}

fn classify(src: &Source, delim: GDelim, atoms: &[Atom], hint: Option<SeqKind>) -> SeqKind {
    match delim {
        GDelim::Paren | GDelim::Bracket | GDelim::Angle => SeqKind::Comma,
        GDelim::Root => SeqKind::Block,
        GDelim::Brace if hint == Some(SeqKind::Comma) => SeqKind::Comma,
        GDelim::Brace if hint == Some(SeqKind::Block) => {
            let arms = atoms
                .iter()
                .any(|a| matches!(a, Atom::Tok(t) if src.is(*t, "=>")));
            if arms { SeqKind::Arms } else { SeqKind::Block }
        }
        GDelim::Brace => {
            let mut semi = false;
            let mut comma = false;
            for atom in atoms {
                if let Atom::Tok(t) = atom {
                    match src.text(*t) {
                        "=>" => return SeqKind::Arms,
                        ";" => semi = true,
                        "," => comma = true,
                        _ => {}
                    }
                }
            }
            if semi || !comma {
                SeqKind::Block
            } else {
                SeqKind::Comma
            }
        }
    }
}

pub fn is_comment(src: &Source, atom: &Atom) -> bool {
    matches!(atom, Atom::Tok(t) if src.tokens[*t].kind == TokKind::Comment)
}

fn tok_text<'a>(src: &'a Source, atom: &Atom) -> Option<&'a str> {
    match atom {
        Atom::Tok(t) => Some(src.text(*t)),
        _ => None,
    }
}

fn split(src: &Source, kind: SeqKind, atoms: Vec<Atom>, seps: &mut Vec<usize>) -> Vec<Elem> {
    let mut elems: Vec<Elem> = Vec::new();
    let mut cur: Vec<Atom> = Vec::new();
    let mut in_pipe = false;
    let mut atoms: Vec<Option<Atom>> = atoms.into_iter().map(Some).collect();

    let has_code = |cur: &[Atom]| cur.iter().any(|a| !is_comment(src, a));

    let mut i = 0;
    while i < atoms.len() {
        let atom = atoms[i].take().unwrap();
        i += 1;
        if is_comment(src, &atom) {
            let line = first_tok(&atom).map(|t| src.tokens[t].line).unwrap();
            if cur.is_empty()
                && let Some(last) = elems.last_mut()
                && last_tok_elem(last).is_some_and(|t| src.tokens[t].end_line == line)
            {
                last.atoms.push(atom);
                continue;
            }
            cur.push(atom);
            continue;
        }

        // a comment block separated from the code below it by a blank line stands alone
        if !cur.is_empty() && !has_code(&cur) {
            let last_line = cur
                .last()
                .and_then(last_tok)
                .map(|t| src.tokens[t].end_line);
            let line = first_tok(&atom).map(|t| src.tokens[t].line);
            if let (Some(last_line), Some(line)) = (last_line, line)
                && line > last_line + 1
            {
                elems.push(Elem {
                    atoms: std::mem::take(&mut cur),
                    sep: None,
                });
            }
        }

        match kind {
            SeqKind::Comma => {
                if let Atom::Tok(t) = atom {
                    let text = src.text(t);
                    if text == "," && !in_pipe {
                        seps.push(t);
                        elems.push(Elem {
                            atoms: std::mem::take(&mut cur),
                            sep: Some(t),
                        });
                        continue;
                    }
                    if text == "|" {
                        let starts_closure = !cur
                            .iter()
                            .any(|a| !is_comment(src, a) && tok_text(src, a) != Some("move"));
                        if starts_closure {
                            in_pipe = true;
                        } else if in_pipe {
                            in_pipe = false;
                        }
                    }
                }
                cur.push(atom);
            }
            SeqKind::Arms => {
                if let Atom::Tok(t) = atom
                    && matches!(src.text(t), "," | ";")
                {
                    seps.push(t);
                    elems.push(Elem {
                        atoms: std::mem::take(&mut cur),
                        sep: Some(t),
                    });
                    continue;
                }
                let is_body = matches!(&atom, Atom::Group(g) if g.delim == GDelim::Brace)
                    && cur
                        .iter()
                        .rev()
                        .find(|a| !is_comment(src, a))
                        .and_then(|a| tok_text(src, a))
                        == Some("=>");
                cur.push(atom);
                if is_body {
                    let mut sep = None;
                    if let Some(Some(Atom::Tok(t))) = atoms.get(i)
                        && matches!(src.text(*t), "," | ";")
                    {
                        sep = Some(*t);
                        seps.push(*t);
                        atoms[i] = None;
                        i += 1;
                    }
                    elems.push(Elem {
                        atoms: std::mem::take(&mut cur),
                        sep,
                    });
                }
            }
            SeqKind::Block => {
                let end = match &atom {
                    Atom::Tok(t) => src.is(*t, ";"),
                    Atom::Attr { bang: Some(_), .. } => !has_code(&cur),
                    Atom::Group(g) if g.delim == GDelim::Brace => {
                        let next = atoms[i..].iter().flatten().find(|a| !is_comment(src, a));
                        let continues = next
                            .and_then(|a| tok_text(src, a))
                            .is_some_and(|t| matches!(t, "else" | "." | "?" | "as"));
                        !continues && block_like(src, &cur)
                    }
                    _ => false,
                };
                cur.push(atom);
                if end {
                    elems.push(Elem {
                        atoms: std::mem::take(&mut cur),
                        sep: None,
                    });
                }
            }
        }
    }
    if !cur.is_empty() {
        elems.push(Elem {
            atoms: cur,
            sep: None,
        });
    }
    elems
}

/// Skip attributes, comments, visibility and qualifiers, returning the index of the first meaningful atom.
pub fn skip_prefix(src: &Source, atoms: &[Atom]) -> usize {
    let mut i = 0;
    while i < atoms.len() {
        match &atoms[i] {
            Atom::Attr { .. } => i += 1,
            a if is_comment(src, a) => i += 1,
            Atom::Tok(t) if src.is(*t, "pub") => {
                i += 1;
                if let Some(Atom::Group(g)) = atoms.get(i)
                    && g.delim == GDelim::Paren
                {
                    i += 1;
                }
            }
            Atom::Tok(t) if matches!(src.text(*t), "default" | "async" | "unsafe" | "auto") => {
                // only a qualifier if followed by something
                if i + 1 < atoms.len() {
                    i += 1;
                } else {
                    break;
                }
            }
            Atom::Tok(t) if src.is(*t, "const") => {
                let next = atoms.get(i + 1).and_then(|a| tok_text(src, a));
                if matches!(next, Some("fn" | "unsafe" | "async" | "extern")) {
                    i += 1;
                } else {
                    break;
                }
            }
            Atom::Tok(t) if src.is(*t, "extern") => {
                let mut j = i + 1;
                if let Some(Atom::Tok(s)) = atoms.get(j)
                    && src.tokens[*s].kind == TokKind::Str
                {
                    j += 1;
                }
                let next = atoms.get(j);
                let is_fn = next
                    .and_then(|a| tok_text(src, a))
                    .is_some_and(|t| matches!(t, "fn" | "unsafe"));
                if is_fn {
                    i = j;
                } else {
                    break;
                }
            }
            _ => break,
        }
    }
    i
}

pub fn head_text<'a>(src: &'a Source, atom: &Atom) -> Option<&'a str> {
    match atom {
        Atom::Tok(t) => Some(src.text(*t)),
        Atom::Generic { head, .. } => Some(src.text(*head)),
        _ => None,
    }
}

fn block_like(src: &Source, cur: &[Atom]) -> bool {
    let i = skip_prefix(src, cur);
    let Some(first) = cur.get(i) else {
        return true;
    };
    if let Atom::Group(g) = first
        && g.delim == GDelim::Brace
    {
        return true;
    }
    if let Atom::Tok(t) = first
        && src.tokens[*t].kind == TokKind::Lifetime
    {
        return true;
    }
    if matches!(
        head_text(src, first),
        Some(
            "if" | "match"
                | "for"
                | "while"
                | "loop"
                | "fn"
                | "struct"
                | "enum"
                | "union"
                | "trait"
                | "impl"
                | "mod"
                | "macro_rules"
                | "unsafe"
                | "async"
                | "extern",
        )
    ) {
        return true;
    }
    // a macro call with braces: `path::to::mac! { .. }`
    let code: Vec<&Atom> = cur[i..].iter().filter(|a| !is_comment(src, a)).collect();
    if let Some((last, path)) = code.split_last()
        && tok_text(src, last) == Some("!")
        && !path.is_empty()
        && path.iter().all(|a| match a {
            Atom::Tok(t) => is_ident(src, *t) || src.is(*t, "::"),
            _ => false,
        })
    {
        return true;
    }
    false
}

pub fn first_tok(atom: &Atom) -> Option<usize> {
    match atom {
        Atom::Tok(t) => Some(*t),
        Atom::Group(g) => g.open.or_else(|| g.elems.iter().find_map(first_tok_elem)),
        Atom::Attr { hash, .. } => Some(*hash),
        Atom::Generic { head, .. } => Some(*head),
    }
}

pub fn last_tok(atom: &Atom) -> Option<usize> {
    match atom {
        Atom::Tok(t) => Some(*t),
        Atom::Group(g) => g
            .close
            .or_else(|| g.elems.iter().rev().find_map(last_tok_elem)),
        Atom::Attr { group, .. } => group.close,
        Atom::Generic { group, .. } => group.close,
    }
}

pub fn first_tok_elem(elem: &Elem) -> Option<usize> {
    let first = elem.atoms.iter().find_map(first_tok);
    match (first, elem.sep) {
        (Some(f), Some(s)) => Some(f.min(s)),
        (f, s) => f.or(s),
    }
}

pub fn last_tok_elem(elem: &Elem) -> Option<usize> {
    let last = elem.atoms.iter().rev().find_map(last_tok);
    match (last, elem.sep) {
        (Some(l), Some(s)) => Some(l.max(s)),
        (l, s) => l.or(s),
    }
}

/// Collect every token of an atom, in order.
pub fn atom_tokens(atom: &Atom, out: &mut Vec<usize>) {
    match atom {
        Atom::Tok(t) => out.push(*t),
        Atom::Group(g) => group_tokens(g, out),
        Atom::Attr { hash, bang, group } => {
            out.push(*hash);
            out.extend(*bang);
            group_tokens(group, out);
        }
        Atom::Generic { head, group } => {
            out.push(*head);
            group_tokens(group, out);
        }
    }
}

pub fn group_tokens(g: &Group, out: &mut Vec<usize>) {
    out.extend(g.open);
    for e in &g.elems {
        elem_tokens(e, out);
    }
    out.extend(g.close);
}

pub fn elem_tokens(e: &Elem, out: &mut Vec<usize>) {
    // a separator may sit before trailing comments, keep source order
    let start = out.len();
    for a in &e.atoms {
        atom_tokens(a, out);
    }
    if let Some(s) = e.sep {
        out.push(s);
        out[start..].sort_unstable();
    }
}

/// A formatting insensitive key: equal keys mean the code is the same apart from formatting.
pub fn atom_key(src: &Source, atom: &Atom, out: &mut String) {
    match atom {
        Atom::Tok(t) => {
            out.push_str(src.key_text(*t));
            out.push(' ');
        }
        Atom::Group(g) => group_key(src, g, out),
        Atom::Attr { bang, group, .. } => {
            out.push('#');
            if bang.is_some() {
                out.push('!');
            }
            group_key(src, group, out);
        }
        Atom::Generic { head, group } => {
            out.push_str(src.text(*head));
            group_key(src, group, out);
        }
    }
}

pub fn group_key(src: &Source, g: &Group, out: &mut String) {
    if let Some(o) = g.open {
        out.push_str(src.text(o));
    } else if g.delim == GDelim::Angle {
        out.push('<');
    }
    for (i, e) in g.elems.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        elem_key_into(src, e, out);
    }
    if let Some(c) = g.close {
        out.push_str(src.text(c));
    }
    out.push(' ');
}

pub fn elem_key_into(src: &Source, e: &Elem, out: &mut String) {
    for a in &e.atoms {
        atom_key(src, a, out);
    }
}

pub fn elem_key(src: &Source, e: &Elem) -> String {
    let mut s = String::new();
    elem_key_into(src, e, &mut s);
    s
}

pub fn atoms_key(src: &Source, atoms: &[Atom]) -> String {
    let mut s = String::new();
    for a in atoms {
        atom_key(src, a, &mut s);
    }
    s
}

/// The body of an item or statement: its last brace group.
pub fn body_group(elem: &Elem) -> Option<&Group> {
    elem.atoms.iter().rev().find_map(|a| match a {
        Atom::Group(g) if g.delim == GDelim::Brace => Some(g),
        _ => None,
    })
}
