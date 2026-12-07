//! Matching and display of the items of an unordered scope: a module, impl block or trait definition.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::elide;
use crate::items::{Class, Item, classify_all};
use crate::lcs::{Tie, align, gaps, lcs};
use crate::model::*;
use crate::render::{Renderer, infos_for_new, whole_rows};
use crate::syntax::body_group;
use crate::tokendiff::Differ;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Unchanged,
    Modified,
    Added,
    Removed,
    /// Moved to another module, not shown here.
    MovedAway,
    /// Moved here unchanged from another module.
    MovedIn(ModulePath),
    /// The declaration of a renamed module, covered by the rename.
    Hidden,
}

#[derive(Debug)]
pub struct Entry {
    pub old: Option<usize>,
    pub new: Option<usize>,
    pub status: Status,
    /// The ordered group this entry belongs to.
    pub group: Option<usize>,
}

#[derive(Debug)]
pub struct GroupPlan {
    pub class: Class,
    /// Entry indices in display order.
    pub entries: Vec<usize>,
}

pub struct Plan<'a> {
    pub old: Vec<Item<'a>>,
    pub new: Vec<Item<'a>>,
    pub entries: Vec<Entry>,
    pub inner: Vec<Entry>,
    pub groups: Vec<GroupPlan>,
}

impl Plan<'_> {
    pub fn has_changes(&self) -> bool {
        self.entries.iter().chain(&self.inner).any(|e| {
            matches!(
                e.status,
                Status::Modified | Status::Added | Status::Removed | Status::MovedIn(_)
            )
        })
    }
}

fn pair_status(o: &Item, n: &Item) -> Status {
    let same = if matches!(o.kind, ItemKind::Module | ItemKind::ModuleDecl) {
        o.header_key() == n.header_key()
    } else if let (Some(ob), Some(nb)) = (o.body, n.body) {
        // the items of an impl block or trait are unordered
        o.header_key() == n.header_key()
            && !match_items(
                classify_all(o.src, &ob.elems, false),
                classify_all(n.src, &nb.elems, false),
                false,
            )
            .has_changes()
    } else {
        o.key == n.key
    };
    if same {
        Status::Unchanged
    } else {
        Status::Modified
    }
}

/// Match two ordered lists with an LCS, returning entries in display order.
fn ordered_match(old: &[Item], new: &[Item], o_idx: &[usize], n_idx: &[usize]) -> Vec<Entry> {
    let ok: Vec<&str> = o_idx.iter().map(|&i| old[i].key.as_str()).collect();
    let nk: Vec<&str> = n_idx.iter().map(|&i| new[i].key.as_str()).collect();
    let eq = lcs(&ok, &nk, |a, b| a == b, Tie::SkipOld);
    let mut out = Vec::new();
    let emit_gap =
        |out: &mut Vec<Entry>, or: std::ops::Range<usize>, nr: std::ops::Range<usize>| {
            let mut pairs = align(
                or.len(),
                nr.len(),
                |i, j| {
                    let (a, b) = (&old[o_idx[or.start + i]], &new[n_idx[nr.start + j]]);
                    if a.ident.is_some() && a.ident == b.ident {
                        1.0
                    } else {
                        0.0
                    }
                },
                1.0,
            );
            let mut extra = Vec::new();
            for (sor, snr) in gaps(&pairs, or.len(), nr.len()) {
                if sor.len() == snr.len() {
                    extra.extend(sor.zip(snr));
                }
            }
            pairs.extend(extra);
            pairs.sort_unstable();
            let paired_old: HashSet<usize> = pairs.iter().map(|p| p.0).collect();
            for i in 0..or.len() {
                if !paired_old.contains(&i) {
                    out.push(Entry {
                        old: Some(o_idx[or.start + i]),
                        new: None,
                        status: Status::Removed,
                        group: None,
                    });
                }
            }
            let pair_of: HashMap<usize, usize> = pairs.iter().map(|p| (p.1, p.0)).collect();
            for j in 0..nr.len() {
                let n = n_idx[nr.start + j];
                match pair_of.get(&j) {
                    Some(&i) => {
                        let o = o_idx[or.start + i];
                        out.push(Entry {
                            old: Some(o),
                            new: Some(n),
                            status: pair_status(&old[o], &new[n]),
                            group: None,
                        });
                    }
                    None => out.push(Entry {
                        old: None,
                        new: Some(n),
                        status: Status::Added,
                        group: None,
                    }),
                }
            }
        };
    let (mut pi, mut pj) = (0, 0);
    for k in 0..=eq.len() {
        let (i, j) = if k < eq.len() {
            eq[k]
        } else {
            (ok.len(), nk.len())
        };
        if i > pi || j > pj {
            emit_gap(&mut out, pi..i, pj..j);
        }
        if k < eq.len() {
            out.push(Entry {
                old: Some(o_idx[i]),
                new: Some(n_idx[j]),
                status: Status::Unchanged,
                group: None,
            });
        }
        pi = i + 1;
        pj = j + 1;
    }
    out
}

pub fn match_items<'a>(old: Vec<Item<'a>>, new: Vec<Item<'a>>, module_level: bool) -> Plan<'a> {
    let by_class = |items: &[Item], class: Class| -> Vec<usize> {
        items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.class == class)
            .map(|(i, _)| i)
            .collect()
    };
    let inner = ordered_match(
        &old,
        &new,
        &by_class(&old, Class::InnerAttr),
        &by_class(&new, Class::InnerAttr),
    );
    let mut entries = Vec::new();
    let mut groups = Vec::new();
    if module_level {
        for class in [Class::Use, Class::Const, Class::Alias, Class::Macro] {
            let merged = ordered_match(&old, &new, &by_class(&old, class), &by_class(&new, class));
            if merged.is_empty() {
                continue;
            }
            let group = (class != Class::Macro).then_some(groups.len());
            let start = entries.len();
            for mut e in merged {
                e.group = group;
                entries.push(e);
            }
            if class != Class::Macro {
                groups.push(GroupPlan {
                    class,
                    entries: (start..entries.len()).collect(),
                });
            }
        }
    }
    // unordered items are matched by key, duplicates in file order
    let mut by_key: HashMap<&str, std::collections::VecDeque<usize>> = HashMap::new();
    for (i, it) in old.iter().enumerate() {
        if it.class == Class::Unordered {
            by_key
                .entry(it.match_key.as_str())
                .or_default()
                .push_back(i);
        }
    }
    let mut pairs: Vec<(Option<usize>, usize)> = Vec::new();
    for (j, it) in new.iter().enumerate() {
        if it.class == Class::Unordered {
            let i = by_key
                .get_mut(it.match_key.as_str())
                .and_then(|q| q.pop_front());
            pairs.push((i, j));
        }
    }
    pair_comment_blocks(&old, &new, &entries, &inner, &mut pairs);
    let used_old: HashSet<usize> = pairs.iter().filter_map(|(i, _)| *i).collect();
    for (i, j) in pairs {
        entries.push(match i {
            Some(i) => Entry {
                old: Some(i),
                new: Some(j),
                status: pair_status(&old[i], &new[j]),
                group: None,
            },
            None => Entry {
                old: None,
                new: Some(j),
                status: Status::Added,
                group: None,
            },
        });
    }
    for (i, it) in old.iter().enumerate() {
        if it.class == Class::Unordered && !used_old.contains(&i) {
            entries.push(Entry {
                old: Some(i),
                new: None,
                status: Status::Removed,
                group: None,
            });
        }
    }
    Plan {
        old,
        new,
        entries,
        inner,
        groups,
    }
}

/// A comment block on its own has no name to match it by, so editing it changes its key.
/// Pair up the comment blocks left unmatched in `pairs` that are in the same position:
/// directly after the same matched item, or both at the start of the scope.
/// Paired blocks are diffed line by line like any other comment, instead of being shown as removed and added.
fn pair_comment_blocks(
    old: &[Item],
    new: &[Item],
    entries: &[Entry],
    inner: &[Entry],
    pairs: &mut [(Option<usize>, usize)],
) {
    let mut old_of_new: HashMap<usize, usize> = HashMap::new();
    for e in entries.iter().chain(inner) {
        if let (Some(o), Some(n)) = (e.old, e.new) {
            old_of_new.insert(n, o);
        }
    }
    for (i, j) in pairs.iter() {
        if let Some(i) = *i {
            old_of_new.insert(*j, i);
        }
    }
    let matched_old: HashSet<usize> = old_of_new.values().copied().collect();

    // the old index of the nearest matched item before a comment block
    let old_anchor = |i: usize| (0..i).rev().find(|k| matched_old.contains(k));
    let new_anchor = |j: usize| (0..j).rev().find_map(|k| old_of_new.get(&k).copied());

    let mut unmatched_old: Vec<usize> = (0..old.len())
        .filter(|i| old[*i].comment_block && !matched_old.contains(i))
        .collect();
    for (i, j) in pairs.iter_mut() {
        if i.is_some() || !new[*j].comment_block {
            continue;
        }
        let anchor = new_anchor(*j);
        if let Some(pos) = unmatched_old.iter().position(|o| old_anchor(*o) == anchor) {
            *i = Some(unmatched_old.remove(pos));
        }
    }
}

/// Everything needed to render scopes, including nested inline modules.
pub struct World<'a> {
    pub plans: BTreeMap<ModulePath, Plan<'a>>,
}

fn child_path(path: &ModulePath, name: &str) -> ModulePath {
    let mut p = path.clone();
    p.segments.push(name.to_owned());
    p
}

fn shown(status: &Status) -> bool {
    matches!(
        status,
        Status::Modified | Status::Added | Status::Removed | Status::MovedIn(_)
    )
}

impl<'a> World<'a> {
    /// Render a module's scope. `path` is the module's path in the new revision, or the old one if it was removed.
    pub fn render_module_scope(&self, path: &ModulePath) -> ScopeDiff {
        match self.plans.get(path) {
            Some(plan) => self.render_scope(plan, Some(path)),
            None => ScopeDiff::default(),
        }
    }

    fn render_scope(&self, plan: &Plan<'a>, path: Option<&ModulePath>) -> ScopeDiff {
        let entries = &plan.entries;
        let item_of = |e: &Entry| -> &Item<'a> {
            match e.new {
                Some(n) => &plan.new[n],
                None => &plan.old[e.old.unwrap()],
            }
        };

        // the display sequence: new items in order, removed items after their nearest surviving predecessor
        let mut new_order: Vec<usize> = (0..entries.len())
            .filter(|&e| entries[e].new.is_some())
            .collect();
        new_order.sort_by_key(|&e| entries[e].new);
        let mut entry_of_old: HashMap<usize, usize> = HashMap::new();
        for (i, e) in entries.iter().enumerate() {
            if let Some(o) = e.old {
                entry_of_old.insert(o, i);
            }
        }
        let mut removed: Vec<usize> = (0..entries.len())
            .filter(|&e| entries[e].new.is_none() && entries[e].status == Status::Removed)
            .collect();
        removed.sort_by_key(|&e| entries[e].old);
        let mut front = Vec::new();
        let mut attached: HashMap<usize, Vec<usize>> = HashMap::new();
        for &r in &removed {
            let o = entries[r].old.unwrap();
            let anchor = (0..o)
                .rev()
                .filter_map(|k| entry_of_old.get(&k))
                .find(|&&e| entries[e].new.is_some());
            match anchor {
                Some(&a) => attached.entry(a).or_default().push(r),
                None => front.push(r),
            }
        }
        let mut seq = front;
        for e in new_order {
            seq.push(e);
            if let Some(rs) = attached.get(&e) {
                seq.extend(rs);
            }
        }

        // impl blocks that belong to a type are placed after it
        let mut types: HashMap<(bool, String), usize> = HashMap::new();
        for (i, e) in entries.iter().enumerate() {
            if let Some(n) = e.new
                && let Some(t) = &plan.new[n].defines_type
            {
                types.insert((true, t.clone()), i);
            }
            if let Some(o) = e.old
                && let Some(t) = &plan.old[o].defines_type
            {
                types.entry((false, t.clone())).or_insert(i);
            }
        }
        let belongs: Vec<Option<usize>> = entries
            .iter()
            .map(|e| {
                let (item, side) = match e.new {
                    Some(n) => (&plan.new[n], true),
                    None => (&plan.old[e.old.unwrap()], false),
                };
                item.self_type
                    .as_ref()
                    .and_then(|t| types.get(&(side, t.clone())).copied())
            })
            .collect();
        let mut final_seq = Vec::new();
        for &e in &seq {
            if belongs[e].is_some() {
                continue;
            }
            final_seq.push(e);
            for &i in &seq {
                if belongs[i] == Some(e) {
                    final_seq.push(i);
                }
            }
        }

        let mut out = ScopeDiff::default();
        let mut displayed: HashSet<usize> = HashSet::new();
        let mut emitted_groups = HashSet::new();
        for &e in &final_seq {
            let entry = &entries[e];
            if let Some(g) = entry.group {
                if emitted_groups.insert(g)
                    && let Some(gd) = self.render_group(plan, &plan.groups[g], entries, path)
                {
                    displayed.extend(plan.groups[g].entries.iter().copied());
                    out.entries.push(ScopeEntry::Group(gd));
                }
                continue;
            }
            let is_shown = shown(&entry.status);
            let impls_shown =
                (0..entries.len()).any(|i| belongs[i] == Some(e) && shown(&entries[i].status));
            if is_shown {
                displayed.insert(e);
                out.entries
                    .push(ScopeEntry::Item(self.render_item(plan, entry, path)));
            } else if impls_shown {
                displayed.insert(e);
                out.entries
                    .push(ScopeEntry::Item(self.render_context(item_of(entry))));
            }
        }
        let mut hidden: Vec<usize> = (0..entries.len())
            .filter(|i| {
                let e = &entries[*i];
                e.new.is_some() && !displayed.contains(i) && e.status != Status::Hidden
            })
            .collect();
        hidden.sort_by_key(|&i| entries[i].new);
        if !hidden.is_empty() {
            let indent = plan
                .new
                .iter()
                .chain(plan.old.iter())
                .map(|it| it.src.tokens[it.range.start].col)
                .next()
                .unwrap_or(0);
            out.trailing = Some(Elision {
                indent,
                hidden: Hidden::Items(
                    hidden
                        .iter()
                        .map(|&i| render_compact(item_of(&entries[i])))
                        .collect(),
                ),
            });
        }
        if plan.inner.iter().any(|e| shown(&e.status)) {
            let order: Vec<usize> = (0..plan.inner.len()).collect();
            out.inner_attributes = self.render_ordered(plan, &plan.inner, &order);
        }
        out
    }

    fn render_group(
        &self,
        plan: &Plan<'a>,
        group: &GroupPlan,
        entries: &[Entry],
        _path: Option<&ModulePath>,
    ) -> Option<GroupDiff> {
        let any = group.entries.iter().any(|&e| {
            let entry = &entries[e];
            let item = match entry.new {
                Some(n) => &plan.new[n],
                None => &plan.old[entry.old.unwrap()],
            };
            shown(&entry.status) && !item.hidden_use
        });
        if !any {
            return None;
        }
        let kind = match group.class {
            Class::Const => ItemKind::Const,
            Class::Use => ItemKind::Use,
            _ => ItemKind::TypeAlias,
        };
        Some(GroupDiff {
            kind,
            entries: self.render_ordered(plan, entries, &group.entries),
        })
    }

    /// Display an ordered list with the elision rules for ordered lists.
    fn render_ordered(
        &self,
        plan: &Plan<'a>,
        entries: &[Entry],
        order: &[usize],
    ) -> Vec<GroupEntry> {
        let units: Vec<&Entry> = order.iter().map(|&e| &entries[e]).collect();
        let item = |e: &Entry| -> &Item<'a> {
            match e.new {
                Some(n) => &plan.new[n],
                None => &plan.old[e.old.unwrap()],
            }
        };
        let n = units.len();
        let must: Vec<bool> = units
            .iter()
            .map(|e| shown(&e.status) && !item(e).hidden_use)
            .collect();
        let mut show = must.clone();
        let lines = |u: usize| -> usize {
            match units[u].new {
                Some(i) => plan.new[i].last_line() + 1 - plan.new[i].first_line(),
                None => 0,
            }
        };
        let mut bounds: Vec<Option<usize>> = vec![None];
        bounds.extend((0..n).filter(|&u| must[u]).map(Some));
        bounds.push(None);
        for w in 0..bounds.len() - 1 {
            let (p, q) = (bounds[w], bounds[w + 1]);
            let from = p.map(|u| u + 1).unwrap_or(0);
            let to = q.unwrap_or(n);
            if from >= to {
                continue;
            }
            let with_lines: Vec<usize> = (from..to).filter(|&u| units[u].new.is_some()).collect();
            let count = match (with_lines.first(), with_lines.last()) {
                (Some(&a), Some(&b)) => {
                    let a = &plan.new[units[a].new.unwrap()];
                    let b = &plan.new[units[b].new.unwrap()];
                    b.last_line() + 1 - a.first_line()
                }
                _ => 0,
            };
            let visible = |u: usize| !item(units[u]).hidden_use;
            if count <= 6 {
                for (u, s) in show.iter_mut().enumerate().take(to).skip(from) {
                    if visible(u) {
                        *s = true;
                    }
                }
                continue;
            }
            let take = |iter: Box<dyn Iterator<Item = usize>>, show: &mut Vec<bool>| {
                let mut total = 0;
                let mut first = true;
                for u in iter {
                    if !visible(u) {
                        break;
                    }
                    let size = lines(u);
                    if first || total + size <= 3 {
                        show[u] = true;
                        total += size;
                        first = false;
                    } else {
                        break;
                    }
                }
            };
            if q.is_some() {
                take(Box::new((from..to).rev()), &mut show);
            }
            if p.is_some() {
                take(Box::new(from..to), &mut show);
            }
        }

        let mut out = Vec::new();
        let mut run: Vec<usize> = Vec::new();
        let flush = |run: &mut Vec<usize>, out: &mut Vec<GroupEntry>, this: &Self| {
            if run.is_empty() {
                return;
            }
            let has_hidden_use = run.iter().any(|&u| item(units[u]).hidden_use);
            let total: usize = run.iter().map(|&u| lines(u)).sum();
            if has_hidden_use || total >= 2 {
                let it = item(units[run[0]]);
                out.push(GroupEntry::Elided(Elision {
                    indent: it.src.tokens[it.range.start].col,
                    hidden: Hidden::Items(
                        run.iter()
                            .filter(|&&u| units[u].new.is_some())
                            .map(|&u| this.render_context(item(units[u])))
                            .collect(),
                    ),
                }));
            } else {
                for &u in run.iter() {
                    out.push(GroupEntry::Item(this.render_unit(plan, units[u])));
                }
            }
            run.clear();
        };
        for u in 0..n {
            if show[u] {
                flush(&mut run, &mut out, self);
                out.push(GroupEntry::Item(self.render_unit(plan, units[u])));
            } else {
                run.push(u);
            }
        }
        flush(&mut run, &mut out, self);
        out
    }

    fn render_unit(&self, plan: &Plan<'a>, e: &Entry) -> ItemDiff {
        if shown(&e.status) {
            self.render_item(plan, e, None)
        } else {
            let it = match e.new {
                Some(n) => &plan.new[n],
                None => &plan.old[e.old.unwrap()],
            };
            self.render_context(it)
        }
    }

    fn render_context(&self, it: &Item<'a>) -> ItemDiff {
        let rows = infos_for_new(it.src, it.range.clone(), SpanKind::Unchanged);
        let fields = fields_group(it);
        let rows = match elide::build(it.src, it.elem, fields) {
            Some(root) => elide::elide(rows, &root),
            None => rows.into_iter().map(|r| r.row).collect(),
        };
        ItemDiff {
            kind: it.kind,
            name: it.name.clone(),
            change: ItemChange::Context,
            body: ItemBody::Rows(rows),
        }
    }

    fn render_item(&self, plan: &Plan<'a>, e: &Entry, path: Option<&ModulePath>) -> ItemDiff {
        let it = match e.new {
            Some(n) => &plan.new[n],
            None => &plan.old[e.old.unwrap()],
        };
        let (change, body) = match &e.status {
            Status::Added => (ItemChange::Added, whole_item(it, SpanKind::Added)),
            Status::Removed => (ItemChange::Removed, whole_item(it, SpanKind::Removed)),
            Status::MovedIn(from) => (
                ItemChange::Moved { from: from.clone() },
                render_compact(it).body,
            ),
            _ => {
                let o = &plan.old[e.old.unwrap()];
                let n = &plan.new[e.new.unwrap()];
                (ItemChange::Modified, self.modified_body(o, n, path))
            }
        };
        ItemDiff {
            kind: it.kind,
            name: it.name.clone(),
            change,
            body,
        }
    }

    fn modified_body(&self, o: &Item<'a>, n: &Item<'a>, path: Option<&ModulePath>) -> ItemBody {
        if let Some(n_body) = n.body {
            // a scope: show the header and the changed items within
            let mut d = Differ::new(o.src, n.src);
            d.diff_atoms(o.header, n.header);
            let n_open = n_body.open.unwrap();
            let n_close = n_body.close.unwrap();
            let o_end = match o.body {
                Some(ob) => {
                    d.pair(ob.open.unwrap(), n_open);
                    ob.open.unwrap() + 1
                }
                None => {
                    // a module declaration became an inline module
                    o.header
                        .last()
                        .and_then(crate::syntax::last_tok)
                        .map(|t| t + 1)
                        .unwrap_or(o.range.start)
                }
            };
            if o.body.is_none() {
                d.ignore_old(o_end..o.range.end);
            }
            let m = d.finish(o.range.start..o_end, n.range.start..n_open + 1);
            let renderer = Renderer {
                o: o.src,
                n: n.src,
                m: &m,
                o_range: o.range.start..o_end,
                n_range: n.range.start..n_open + 1,
            };
            let open = renderer.rows().into_iter().map(|r| r.row).collect();
            let scope = if n.kind == ItemKind::Module {
                match (path, &n.ident) {
                    (Some(p), Some(name)) => self.render_module_scope(&child_path(p, name)),
                    _ => ScopeDiff::default(),
                }
            } else {
                let ob = o
                    .body
                    .map(|b| classify_all(o.src, &b.elems, false))
                    .unwrap_or_default();
                let nb = classify_all(n.src, &n_body.elems, false);
                let plan = match_items(ob, nb, false);
                self.render_scope(&plan, None)
            };
            let close = crate::model::Line {
                indent: n.src.tokens[n_close].col,
                spans: vec![Span {
                    kind: SpanKind::Unchanged,
                    text: "}".to_owned(),
                }],
            };
            return ItemBody::Scope { open, scope, close };
        }

        let mut d = Differ::new(o.src, n.src);
        let o_range;
        if n.kind == ItemKind::ModuleDecl {
            // compare the declarations only
            d.diff_atoms(o.header, n.header);
            let n_semi = n.range.end - 1;
            let o_header_end = o
                .header
                .last()
                .and_then(crate::syntax::last_tok)
                .map(|t| t + 1)
                .unwrap_or(o.range.start);
            if o.kind == ItemKind::ModuleDecl {
                d.pair(o.range.end - 1, n_semi);
                o_range = o.range.clone();
            } else {
                d.plain_new([n_semi]);
                o_range = o.range.start..o_header_end;
            }
        } else {
            d.diff_item(o.elem, n.elem);
            o_range = o.range.clone();
        }
        let m = d.finish(o_range.clone(), n.range.clone());
        let renderer = Renderer {
            o: o.src,
            n: n.src,
            m: &m,
            o_range,
            n_range: n.range.clone(),
        };
        let rows = renderer.rows();
        let rows = match elide::build(n.src, n.elem, fields_group(n)) {
            Some(root) => elide::elide(rows, &root),
            None => rows.into_iter().map(|r| r.row).collect(),
        };
        ItemBody::Rows(rows)
    }
}

/// A wholly added or removed item.
/// Its blank lines are marked, except those between the items of an unordered scope within it,
/// which are not marked between the items of a kept scope either.
fn whole_item(it: &Item, kind: SpanKind) -> ItemBody {
    let mut scope_lines = HashSet::new();
    it.scope_lines(&mut scope_lines);
    let first = it.first_line();
    let rows = whole_rows(it.src, it.range.clone(), kind, 0)
        .into_iter()
        .enumerate()
        .map(|(i, row)| match row {
            Row::Line(l)
                if l.spans.iter().all(|s| s.text.is_empty())
                    && scope_lines.contains(&(first + i)) =>
            {
                Row::Blank
            }
            row => row,
        })
        .collect();
    ItemBody::Rows(rows)
}

/// An unchanged item with the contents of its body behind a `…`.
fn render_compact(it: &Item) -> ItemDiff {
    let rows = infos_for_new(it.src, it.range.clone(), SpanKind::Unchanged);
    let rows = match elide::build(it.src, it.elem, None) {
        Some(root) => elide::compact(rows, &root),
        None => rows.into_iter().map(|r| r.row).collect(),
    };
    ItemDiff {
        kind: it.kind,
        name: it.name.clone(),
        change: ItemChange::Context,
        body: ItemBody::Rows(rows),
    }
}

fn fields_group<'a>(it: &Item<'a>) -> Option<&'a crate::syntax::Group> {
    if matches!(it.kind, ItemKind::Struct | ItemKind::Enum | ItemKind::Union) {
        body_group(it.elem)
    } else {
        None
    }
}
