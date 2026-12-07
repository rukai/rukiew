//! The structured diff returned by [`crate::diff`].
//!
//! The model mirrors how a review is displayed: a [`Review`] is a list of
//! files, a Rust file holds its module, a module is an unordered scope of
//! module items, and each item is a list of [`Row`]s.
//! All layout decisions described in the readme's "Diff rules" (new layout,
//! ordering, elision, separator handling) are already applied, so a caller
//! only has to walk the tree and draw it.

use std::fmt;

/// The diff of a whole repository between two revisions.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Review {
    /// Every file that changed, sorted alphabetically by [`FileDiff::path`].
    pub files: Vec<FileDiff>,
}

/// One file that has something to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// The new path of the file, or the old path if the file was removed.
    pub path: String,
    pub change: FileChange,
    pub content: FileContent,
    /// The lines the file's plain line diff adds and removes, whatever is shown of it.
    pub lines: LineCounts,
}

/// How many lines a plain line diff of a file adds and removes, as `git diff --numstat` counts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LineCounts {
    pub added: usize,
    pub removed: usize,
}

impl std::ops::AddAssign for LineCounts {
    fn add_assign(&mut self, other: LineCounts) {
        self.added += other.added;
        self.removed += other.removed;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileChange {
    Added,
    Removed,
    /// The file exists in both revisions, possibly at a different path.
    Modified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileContent {
    /// A Rust file, shown as the module it defines.
    Rust(ModuleDiff),
    /// A non-Rust file, shown as a plain line based diff.
    Text(Vec<Row>),
    /// The file could not be processed, such as a Rust file that fails to parse.
    /// Shown as a big error followed by a plain line based diff.
    Error { message: String, rows: Vec<Row> },
}

/// A module's full path, such as `my_crate::net::connect`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModulePath {
    /// The crate name, including any `[root/file/path.rs]` disambiguation suffix.
    pub crate_name: String,
    /// The module names below the crate root, empty for the crate root itself.
    pub segments: Vec<String>,
}

impl fmt::Display for ModulePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.crate_name)?;
        for segment in &self.segments {
            write!(f, "::{segment}")?;
        }
        Ok(())
    }
}

/// A module defined by a file, shown as `mod <path> { .. }`.
///
/// Inline modules are not represented by this type, they are items of their
/// parent module, see [`ItemBody::Scope`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleDiff {
    pub path: ModulePath,
    pub change: ModuleChange,
    /// The synthetic `mod <path> {` line.
    /// For a renamed module the path change is marked in its spans.
    pub header: Line,
    pub scope: ScopeDiff,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleChange {
    Added,
    Removed,
    /// The module's path changed but its own items are identical.
    Renamed {
        old: ModulePath,
    },
    Modified,
}

/// The shown contents of an unordered scope: a module, impl block or trait definition.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScopeDiff {
    /// The scope's inner attributes, such as `#![allow(dead_code)]`.
    /// Empty unless one of them changed.
    pub inner_attributes: Vec<GroupEntry>,
    /// In display order, as described in the readme's "Ordering" section.
    pub entries: Vec<ScopeEntry>,
    /// A `…` at the end of the scope, marking items that are not shown.
    pub trailing: Option<Elision>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeEntry {
    Item(ItemDiff),
    /// An ordered list of module level constants, use statements or type aliases.
    Group(GroupDiff),
}

/// An ordered list of items of the same kind, displayed without blank lines between them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupDiff {
    pub kind: ItemKind,
    pub entries: Vec<GroupEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupEntry {
    Item(ItemDiff),
    /// A `…` standing in for hidden members of the list.
    Elided(Elision),
}

/// A module item, or an item of an impl block or trait definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemDiff {
    pub kind: ItemKind,
    /// The item's name for display in a tree view, such as `fn qux` or `Foo`.
    /// `None` for items without a name, such as macro calls and impl blocks.
    pub name: Option<String>,
    pub change: ItemChange,
    pub body: ItemBody,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    Function,
    Struct,
    Enum,
    Union,
    Trait,
    Impl,
    /// An inline module, `mod foo { .. }`.
    /// It is matched with a module declaration of the same name, the two are considered the same item.
    Module,
    /// A module declaration, `mod foo;`.
    ModuleDecl,
    TypeAlias,
    Const,
    Static,
    Use,
    ExternCrate,
    MacroRules,
    MacroCall,
    /// An inner attribute, such as `#![allow(dead_code)]`.
    Attribute,
    /// Anything else, such as `extern "C" { .. }` blocks.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemChange {
    Added,
    Removed,
    Modified,
    /// Moved unchanged from another module, shown with `>moved from <from>`.
    Moved {
        from: ModulePath,
    },
    /// Unchanged, but shown as context, such as a struct before its changed impl blocks.
    Context,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemBody {
    /// A non scope item, such as a function, struct or constant.
    /// Includes its comment block and attributes.
    Rows(Vec<Row>),
    /// An item that is itself an unordered scope: an impl block, trait definition or inline module.
    Scope {
        /// The comment block, attributes and opening line, such as `impl Foo {`.
        open: Vec<Row>,
        scope: ScopeDiff,
        /// The closing `}`.
        close: Line,
    },
}

/// One row of displayed output within an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Line(Line),
    Blank,
    Elided(Elision),
    /// An opening line joined with its closing line by a `…`, such as `List { … },`.
    Folded {
        /// The joined line, as it is displayed.
        line: Line,
        /// The rows the joined line stands in for, from the opening line to the closing line.
        rows: Vec<Row>,
    },
}

/// A `…` standing in for elided lines, fields, variants or items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elision {
    /// Indentation in columns, see [`Line::indent`].
    pub indent: usize,
    /// What the `…` stands in for, so a GUI can expand it.
    /// The textual output never shows it.
    pub hidden: Hidden,
}

/// The contents of an [`Elision`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hidden {
    /// Elided rows, in place of the `…`.
    Rows(Vec<Row>),
    /// Unchanged items of a scope or ordered list that are not shown.
    /// Each item is shown compacted, with the contents of its body behind a nested `…`.
    Items(Vec<ItemDiff>),
}

/// A single line of code, shown in the new layout.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    /// Indentation in columns, relative to the contents of the file's `mod` block.
    /// This is the line's indentation in the source file, so items of an inline
    /// module are indented further than the items of the file's own module.
    pub indent: usize,
    pub spans: Vec<Span>,
}

impl Line {
    /// How the line as a whole is marked, derived from its spans.
    pub fn kind(&self) -> LineKind {
        let added = self.spans.iter().any(|s| s.kind == SpanKind::Added);
        let removed = self.spans.iter().any(|s| s.kind == SpanKind::Removed);
        let unchanged = self.spans.iter().any(|s| s.kind == SpanKind::Unchanged);
        match (unchanged, added, removed) {
            (false, true, false) => LineKind::Added,
            (false, false, true) => LineKind::Removed,
            (_, false, false) => LineKind::Unchanged,
            _ => LineKind::Mixed,
        }
    }
}

/// The line prefix used in textual output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// ` `
    Unchanged,
    /// `+`
    Added,
    /// `-`
    Removed,
    /// `~`, mixes unchanged code with added and/or removed code.
    Mixed,
}

/// A run of text within a [`Line`] that is unchanged, added or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub kind: SpanKind,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanKind {
    Unchanged,
    Added,
    Removed,
}
