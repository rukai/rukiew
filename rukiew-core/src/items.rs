//! Classifies the items of a module, impl block or trait definition.

use std::fmt::Write;
use std::ops::Range;

use crate::ItemKind;
use crate::lexer::{Source, TokKind};
use crate::syntax::{
    Atom, Elem, GDelim, Group, atoms_key, body_group, elem_key, first_tok_elem, head_text,
    is_comment, last_tok_elem, skip_prefix,
};

/// How an item is ordered relative to its siblings, see the readme's "Ordering".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Class {
    Unordered,
    Const,
    Use,
    Alias,
    Macro,
    InnerAttr,
}

#[derive(Debug)]
pub struct Item<'a> {
    pub src: &'a Source,
    pub elem: &'a Elem,
    pub kind: ItemKind,
    /// Display name for a tree view.
    pub name: Option<String>,
    /// Bare name, used to match moved items and modules.
    pub ident: Option<String>,
    /// Formatting insensitive key of the whole item.
    pub key: String,
    /// Key used to match unordered items between revisions.
    pub match_key: String,
    pub class: Class,
    /// A comment block on its own, not attached to any item.
    pub comment_block: bool,
    /// A module level use statement that is never shown.
    pub hidden_use: bool,
    /// The body of an impl block, trait definition or inline module.
    pub body: Option<&'a Group>,
    /// Atoms before the body, or before the `;` of a module declaration.
    pub header: &'a [Atom],
    /// The name of a local type an impl block is for.
    pub self_type: Option<String>,
    /// The name of the struct, enum or union this item defines.
    pub defines_type: Option<String>,
    pub range: Range<usize>,
}

impl Item<'_> {
    pub fn first_line(&self) -> usize {
        self.src.tokens[self.range.start].line
    }

    pub fn last_line(&self) -> usize {
        self.src.tokens[self.range.end - 1].end_line
    }

    /// The lines of the bodies of this unordered scope and the ones nested in it that are between
    /// their items, such as the blank lines separating the methods of an impl block.
    pub fn scope_lines(&self, out: &mut std::collections::HashSet<usize>) {
        let Some(body) = self.body else {
            return;
        };
        let (Some(open), Some(close)) = (body.open, body.close) else {
            return;
        };
        let mut lines: std::collections::HashSet<usize> =
            (self.src.tokens[open].line..=self.src.tokens[close].line).collect();
        for child in classify_all(self.src, &body.elems, false) {
            for l in child.first_line()..=child.last_line() {
                lines.remove(&l);
            }
            child.scope_lines(out);
        }
        out.extend(lines);
    }

    pub fn header_key(&self) -> String {
        atoms_key(self.src, self.header)
    }
}

fn tok_text<'a>(src: &'a Source, atom: Option<&Atom>) -> Option<&'a str> {
    match atom {
        Some(Atom::Tok(t)) => Some(src.text(*t)),
        _ => None,
    }
}

fn ident_after(src: &Source, atoms: &[Atom], i: usize) -> Option<String> {
    atoms
        .get(i)
        .and_then(|a| head_text(src, a))
        .map(str::to_owned)
}

/// The blank lines within an item, as part of its key: blank lines are formatting, but adding or
/// removing one within an item is still shown as a change.
fn blank_lines_key(src: &Source, range: Range<usize>) -> String {
    let mut key = String::new();
    let mut prev: Option<usize> = None;
    for (i, t) in range.filter(|&t| !src.is_sep[t]).enumerate() {
        if let Some(p) = prev {
            let blank = src.blank_lines(p, t).count();
            if blank > 0 {
                write!(key, "\n{i}x{blank}").unwrap();
            }
        }
        prev = Some(t);
    }
    key
}

pub fn classify<'a>(src: &'a Source, elem: &'a Elem, module_level: bool) -> Option<Item<'a>> {
    let first = first_tok_elem(elem)?;
    let last = last_tok_elem(elem)?;
    let atoms = &elem.atoms;
    let key = elem_key(src, elem);
    let i = skip_prefix(src, atoms);
    let code_start = atoms.get(i);
    let is_pub = atoms[..i]
        .iter()
        .any(|a| matches!(a, Atom::Tok(t) if src.is(*t, "pub")));

    let mut item = Item {
        src,
        elem,
        kind: ItemKind::Other,
        name: None,
        ident: None,
        key: format!("{key}{}", blank_lines_key(src, first..last + 1)),
        match_key: String::new(),
        class: Class::Unordered,
        comment_block: false,
        hidden_use: false,
        body: None,
        header: atoms,
        self_type: None,
        defines_type: None,
        range: first..last + 1,
    };

    // inner attributes
    let code: Vec<&Atom> = atoms.iter().filter(|a| !is_comment(src, a)).collect();
    if let [Atom::Attr { bang: Some(_), .. }] = code.as_slice() {
        item.kind = ItemKind::Attribute;
        item.class = Class::InnerAttr;
        item.match_key = key;
        return Some(item);
    }
    // a comment block on its own
    if code_start.is_none() {
        item.match_key = format!("comment {key}");
        item.comment_block = true;
        return Some(item);
    }

    let word = head_text(src, code_start.unwrap()).unwrap_or("");
    let ends_with_semi = atoms
        .iter()
        .rev()
        .find(|a| !is_comment(src, a))
        .is_some_and(|a| matches!(a, Atom::Tok(t) if src.is(*t, ";")));
    match word {
        "fn" => {
            item.kind = ItemKind::Function;
            item.ident = ident_after(src, atoms, i + 1);
            item.name = item.ident.as_ref().map(|n| format!("fn {n}"));
        }
        "struct" | "enum" | "union" | "trait" => {
            item.kind = match word {
                "struct" => ItemKind::Struct,
                "enum" => ItemKind::Enum,
                "union" => ItemKind::Union,
                _ => ItemKind::Trait,
            };
            item.ident = ident_after(src, atoms, i + 1);
            item.name = item.ident.as_ref().map(|n| format!("{word} {n}"));
            if word != "trait" {
                item.defines_type = item.ident.clone();
            } else if let Some(body) = body_group(elem) {
                item.body = Some(body);
            }
        }
        "impl" => {
            item.kind = ItemKind::Impl;
            let end = atoms
                .iter()
                .position(|a| matches!(a, Atom::Group(g) if g.delim == GDelim::Brace))
                .unwrap_or(atoms.len());
            // skip `impl` or `impl<..>`
            let mut parts = &atoms[i + 1..end];
            if let Some(w) = parts
                .iter()
                .position(|a| matches!(a, Atom::Tok(t) if src.is(*t, "where")))
            {
                parts = &parts[..w];
            }
            let for_pos = parts
                .iter()
                .position(|a| matches!(a, Atom::Tok(t) if src.is(*t, "for")));
            let (trait_part, self_part) = match for_pos {
                Some(p) => (Some(&parts[..p]), &parts[p + 1..]),
                None => (None, parts),
            };
            let trait_key = trait_part.map(|t| atoms_key(src, t));
            let self_key = atoms_key(src, self_part);
            item.match_key = match &trait_key {
                Some(t) => format!("impl {t}for {self_key}"),
                None => format!("impl {self_key}"),
            };
            item.name = Some(item.match_key.trim().to_owned());
            // the local type this impl belongs to
            let code: Vec<&Atom> = self_part
                .iter()
                .filter(|a| !is_comment(src, a))
                .skip_while(|a| match a {
                    Atom::Tok(t) => {
                        matches!(src.text(*t), "&" | "&&" | "mut")
                            || src.tokens[*t].kind == TokKind::Lifetime
                    }
                    _ => false,
                })
                .collect();
            if code.len() == 1 {
                item.self_type = head_text(src, code[0])
                    .filter(|_| matches!(code[0], Atom::Tok(_) | Atom::Generic { .. }))
                    .map(str::to_owned);
            }
            item.body = body_group(elem);
        }
        "mod" => {
            item.ident = ident_after(src, atoms, i + 1);
            item.name = item.ident.as_ref().map(|n| format!("mod {n}"));
            if ends_with_semi {
                item.kind = ItemKind::ModuleDecl;
                // trailing comments are kept out of the header
                let semi = atoms
                    .iter()
                    .rposition(|a| matches!(a, Atom::Tok(t) if src.is(*t, ";")))
                    .unwrap();
                item.header = &atoms[..semi];
            } else {
                item.kind = ItemKind::Module;
                item.body = body_group(elem);
            }
            item.match_key = format!("mod {}", item.ident.clone().unwrap_or_default());
        }
        "type" => {
            item.kind = ItemKind::TypeAlias;
            item.ident = ident_after(src, atoms, i + 1);
            item.name = item.ident.as_ref().map(|n| format!("type {n}"));
            if module_level {
                item.class = Class::Alias;
            }
        }
        "const" => {
            item.kind = ItemKind::Const;
            item.ident = ident_after(src, atoms, i + 1);
            item.name = item.ident.as_ref().map(|n| format!("const {n}"));
            if module_level {
                item.class = Class::Const;
            }
        }
        "static" => {
            item.kind = ItemKind::Static;
            let mut j = i + 1;
            if tok_text(src, atoms.get(j)) == Some("mut") {
                j += 1;
            }
            item.ident = ident_after(src, atoms, j);
            item.name = item.ident.as_ref().map(|n| format!("static {n}"));
        }
        "use" => {
            item.kind = ItemKind::Use;
            if module_level {
                item.class = Class::Use;
                let mut toks = Vec::new();
                atoms
                    .iter()
                    .for_each(|a| crate::syntax::atom_tokens(a, &mut toks));
                let glob = toks.iter().any(|t| src.is(*t, "*"));
                item.hidden_use = !glob && !is_pub;
            }
        }
        "extern" if tok_text(src, atoms.get(i + 1)) == Some("crate") => {
            item.kind = ItemKind::ExternCrate;
            item.ident = ident_after(src, atoms, i + 2);
            item.name = item.ident.as_ref().map(|n| format!("extern crate {n}"));
        }
        "macro_rules" => {
            item.kind = ItemKind::MacroRules;
            item.ident = ident_after(src, atoms, i + 2);
            item.name = item.ident.as_ref().map(|n| format!("macro_rules! {n}"));
            if module_level {
                item.class = Class::Macro;
            }
        }
        _ => {
            // a macro call: `path::to::mac! ..`
            let code: Vec<&Atom> = atoms[i..].iter().filter(|a| !is_comment(src, a)).collect();
            if let Some(bang) = code
                .iter()
                .position(|a| matches!(a, Atom::Tok(t) if src.is(*t, "!")))
                && bang > 0
                && code[..bang].iter().all(|a| matches!(a, Atom::Tok(t) if src.tokens[*t].kind == TokKind::Ident || src.is(*t, "::")))
            {
                item.kind = ItemKind::MacroCall;
                let path: String = code[..bang]
                    .iter()
                    .filter_map(|a| head_text(src, a))
                    .collect();
                item.name = Some(format!("{path}!"));
                item.ident = Some(path);
                if module_level {
                    item.class = Class::Macro;
                }
            }
        }
    }
    if let Some(body) = item.body {
        let pos = atoms
            .iter()
            .position(|a| matches!(a, Atom::Group(g) if std::ptr::eq(g, body)))
            .unwrap_or(atoms.len());
        item.header = &atoms[..pos];
    }
    if item.match_key.is_empty() {
        item.match_key = match &item.ident {
            Some(ident) => format!("{:?} {ident}", item.kind),
            None => format!("{:?} {key}", item.kind),
        };
    }
    Some(item)
}

pub fn classify_all<'a>(src: &'a Source, elems: &'a [Elem], module_level: bool) -> Vec<Item<'a>> {
    elems
        .iter()
        .filter_map(|e| classify(src, e, module_level))
        .collect()
}
