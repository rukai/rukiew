//! Builds the module tree of a revision syntactically, see the readme's "Modules".

use std::collections::{BTreeMap, BTreeSet};

use crate::ModulePath;
use crate::lexer::Source;
use crate::syntax::{Atom, Elem, Group};
use crate::{ItemKind, Revision, items};

pub struct ParsedFile {
    pub src: Source,
    pub root: Group,
}

/// The source of one module.
pub struct ModSrc<'a> {
    pub file: &'a str,
    pub src: &'a Source,
    pub elems: &'a [Elem],
    pub inline: bool,
}

pub fn parse_rust(text: &str) -> Result<ParsedFile, String> {
    let mut src = Source::new(text.to_owned())?;
    let root = crate::syntax::parse(&mut src)?;
    Ok(ParsedFile { src, root })
}

fn parent(path: &str) -> &str {
    path.rfind('/').map(|i| &path[..i]).unwrap_or("")
}

fn file_name(path: &str) -> &str {
    path.rfind('/').map(|i| &path[i + 1..]).unwrap_or(path)
}

fn stem(path: &str) -> &str {
    let name = file_name(path);
    name.strip_suffix(".rs").unwrap_or(name)
}

fn join(base: &str, rest: &str) -> String {
    let mut parts: Vec<&str> = if base.is_empty() {
        Vec::new()
    } else {
        base.split('/').collect()
    };
    for p in rest.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

struct Decl {
    /// Names of the inline modules containing the declaration.
    chain: Vec<String>,
    name: String,
    path_attr: Option<String>,
}

struct Inline<'a> {
    chain: Vec<String>,
    elems: &'a [Elem],
}

fn path_attr(src: &Source, elem: &Elem) -> Option<String> {
    for atom in &elem.atoms {
        if let Atom::Attr {
            bang: None, group, ..
        } = atom
        {
            let mut toks = Vec::new();
            crate::syntax::group_tokens(group, &mut toks);
            // `[ path = "..." ]`
            if toks.len() == 5 && src.is(toks[1], "path") && src.is(toks[2], "=") {
                let lit = src.text(toks[3]);
                return Some(lit.trim_matches('"').to_owned());
            }
        }
    }
    None
}

fn collect<'a>(
    src: &'a Source,
    elems: &'a [Elem],
    chain: &[String],
    decls: &mut Vec<Decl>,
    inlines: &mut Vec<Inline<'a>>,
) {
    for elem in elems {
        let Some(item) = items::classify(src, elem, true) else {
            continue;
        };
        let Some(name) = item.ident.clone() else {
            continue;
        };
        match item.kind {
            ItemKind::ModuleDecl => decls.push(Decl {
                chain: chain.to_vec(),
                name,
                path_attr: path_attr(src, elem),
            }),
            ItemKind::Module => {
                if let Some(body) = item.body {
                    let mut chain = chain.to_vec();
                    chain.push(name);
                    inlines.push(Inline {
                        chain: chain.clone(),
                        elems: &body.elems,
                    });
                    collect(src, &body.elems, &chain, decls, inlines);
                }
            }
            _ => {}
        }
    }
}

fn candidates(file: &str, mod_rs: bool, decl: &Decl) -> Vec<String> {
    let dir = parent(file);
    let mut base = if mod_rs {
        dir.to_owned()
    } else {
        join(dir, stem(file))
    };
    for c in &decl.chain {
        base = join(&base, c);
    }
    if let Some(p) = &decl.path_attr {
        if decl.chain.is_empty() {
            return vec![join(dir, p)];
        }
        return vec![join(&base, p)];
    }
    vec![
        join(&base, &format!("{}.rs", decl.name)),
        join(&base, &format!("{}/mod.rs", decl.name)),
    ]
}

#[derive(Default)]
struct CargoPkg {
    package_name: Option<String>,
    lib_name: Option<String>,
    lib_path: Option<String>,
}

fn parse_cargo(text: &str) -> CargoPkg {
    let mut pkg = CargoPkg::default();
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            section = line
                .trim_matches(|c| c == '[' || c == ']')
                .trim()
                .to_owned();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        let Some(value) = value
            .strip_prefix('"')
            .and_then(|v| v.split_once('"'))
            .map(|(v, _)| v.to_owned())
        else {
            continue;
        };
        match (section.as_str(), key) {
            ("package", "name") => pkg.package_name = Some(value),
            ("lib", "name") => pkg.lib_name = Some(value),
            ("lib", "path") => pkg.lib_path = Some(value),
            _ => {}
        }
    }
    pkg
}

/// A module found while traversing: (crate root file, segments, file, items, inline).
type Found<'a> = (String, Vec<String>, &'a str, &'a [Elem], bool);

/// Build every module of a revision, keyed by module path.
#[tracing::instrument(name = "diff: build modules", skip_all)]
pub fn build<'a>(
    rev: &Revision,
    files: &'a BTreeMap<String, ParsedFile>,
    repo_name: &str,
) -> BTreeMap<ModulePath, ModSrc<'a>> {
    let mut decls: BTreeMap<&str, (Vec<Decl>, Vec<Inline<'a>>)> = BTreeMap::new();
    for (path, file) in files {
        let mut d = Vec::new();
        let mut i = Vec::new();
        collect(&file.src, &file.root.elems, &[], &mut d, &mut i);
        decls.insert(path.as_str(), (d, i));
    }
    let resolve = |file: &str, mod_rs: bool, decl: &Decl| -> Option<String> {
        candidates(file, mod_rs, decl)
            .into_iter()
            .find(|c| files.contains_key(c))
    };

    // files that some declaration may point to
    let mut targets = BTreeSet::new();
    for (file, (ds, _)) in &decls {
        for decl in ds {
            for mod_rs in [true, false] {
                if let Some(t) = resolve(file, mod_rs, decl) {
                    targets.insert(t);
                }
            }
        }
    }

    // traverse from crate roots
    let mut visited: BTreeSet<String> = BTreeSet::new();
    // (root file, segments, file, elems, inline)
    let mut found: Vec<Found<'a>> = Vec::new();
    let mut roots: Vec<String> = Vec::new();
    let mut pending: Vec<String> = files
        .keys()
        .filter(|f| !targets.contains(*f))
        .cloned()
        .collect();
    loop {
        for root in std::mem::take(&mut pending) {
            if visited.contains(&root) {
                continue;
            }
            roots.push(root.clone());
            let mut stack: Vec<(String, Vec<String>, bool)> =
                vec![(root.clone(), Vec::new(), true)];
            while let Some((file, segs, is_root)) = stack.pop() {
                if !visited.insert(file.clone()) {
                    continue;
                }
                let (path, parsed) = files.get_key_value(&file).unwrap();
                found.push((
                    root.clone(),
                    segs.clone(),
                    path.as_str(),
                    &parsed.root.elems,
                    false,
                ));
                let (ds, inlines) = &decls[path.as_str()];
                for inline in inlines {
                    let mut s = segs.clone();
                    s.extend(inline.chain.iter().cloned());
                    found.push((root.clone(), s, path.as_str(), inline.elems, true));
                }
                let mod_rs = is_root || file_name(&file) == "mod.rs";
                for decl in ds {
                    if let Some(target) = resolve(&file, mod_rs, decl) {
                        let mut s = segs.clone();
                        s.extend(decl.chain.iter().cloned());
                        s.push(decl.name.clone());
                        stack.push((target, s, false));
                    }
                }
            }
        }
        let left: Vec<String> = files
            .keys()
            .filter(|f| !visited.contains(*f))
            .cloned()
            .collect();
        if left.is_empty() {
            break;
        }
        pending = left;
    }

    let names = crate_names(rev, &roots, repo_name);
    let mut out = BTreeMap::new();
    for (root, segs, file, elems, inline) in found {
        let path = ModulePath {
            crate_name: names[&root].clone(),
            segments: segs,
        };
        out.entry(path).or_insert(ModSrc {
            file,
            src: &files[file].src,
            elems,
            inline,
        });
    }
    out
}

fn crate_names(rev: &Revision, roots: &[String], repo_name: &str) -> BTreeMap<String, String> {
    let mut packages: BTreeMap<String, CargoPkg> = BTreeMap::new();
    for (path, contents) in rev.files() {
        if file_name(path) == "Cargo.toml" {
            let text = String::from_utf8_lossy(contents);
            packages.insert(parent(path).to_owned(), parse_cargo(&text));
        }
    }
    let mut named: Vec<(String, String, bool)> = Vec::new();
    for root in roots {
        let mut lib = None;
        for (dir, pkg) in &packages {
            let Some(package_name) = &pkg.package_name else {
                continue;
            };
            let lib_path = join(dir, pkg.lib_path.as_deref().unwrap_or("src/lib.rs"));
            if &lib_path == root {
                lib = Some(pkg.lib_name.clone().unwrap_or(package_name.clone()));
            }
        }
        let (name, is_lib) = match lib {
            Some(name) => (name, true),
            None => {
                let s = stem(root);
                let name = if matches!(s, "main" | "lib" | "mod") {
                    let mut dir = parent(root);
                    if file_name(dir) == "src" {
                        dir = parent(dir);
                    }
                    match packages.get(dir).and_then(|p| p.package_name.clone()) {
                        Some(n) => n,
                        None if dir.is_empty() => repo_name.to_owned(),
                        None => file_name(dir).to_owned(),
                    }
                } else {
                    s.to_owned()
                };
                (name, false)
            }
        };
        named.push((root.clone(), name.replace('-', "_"), is_lib));
    }
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for (_, name, _) in &named {
        *counts.entry(name.clone()).or_default() += 1;
    }
    named
        .into_iter()
        .map(|(root, name, is_lib)| {
            let name = if counts[&name] > 1 && !is_lib {
                format!("{name}[{root}]")
            } else {
                name
            };
            (root, name)
        })
        .collect()
}
