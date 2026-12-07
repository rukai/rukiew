# Design

## Goals

* User runs `rukiew` to open the application in the browser, and picks a PR or a local branch to review
  * a branch is diffed against main/master, a PR is diffed as GitHub diffs it
* reviews are organized by file, then by module, then by module item.
  * a module item is any item directly within a module, such as a function, struct, enum, trait, impl block, module declaration, inline module, alias or constant.
    It is the unit that is marked as reviewed.
  * a module is shown as a `mod` block containing its changed module items, see [Module display](#module-display)
  * functions will be further semantically broken up into scopes but these are not module items.
* UI layout
  * left pane is a tree of all files with changes, the modules within each Rust file and the changed items within each module, see [Modules](#modules)
    * clicking on a file, module or item jumps to it
  * main area shows the files under review in an infinite scroll
    * performance is important here and smooth scrolling is expected.
    * real estate is precious, keep this area fairly tight
    * each file is headed by its file path
  * module item display
    * Basic look of syntax should be like github - syntax highlighting + background color indicates added/removed
  * light or dark colors follow the browser's `prefers-color-scheme`, with no way to override it in rukiew
    * no line numbers, it would get in the way of the structural diffing
    * a single column diff, laid out as described in [Diff rules](#diff-rules)
* Structural support for rust but basic diff support for all other files
* syntax highlighting for sh, cpp, c, ts, js, html, css, md, rb, yaml, json, toml, lock, .gitignore
* if an error is encountered when processing a file, display a big error followed by a plain text diff of the file
* Never hide large files
* for designing the exact diff format, we can assume that once code reaches rukiew it compiles and passes standard clippy lints. It's also fine for the happy path to assume rustfmt'd code, but since rustfmt just bails when it doesnt like something, we still need basic handling for non rustfmt'd code

### example left pane

```text
* dpedal_firmware/src/foo.rs
  * dpedal_firmware::foo
    ➕ Foo.bar
    ➖ Foo.baz
    ↪ fn qux (from dpedal_firmware::bar)
* dpedal_firmware/src/main.rs
  * dpedal_firmware
    ➕ fn main
* dpedal_firmware/src/network.rs
  * dpedal_firmware::network (renamed from dpedal_firmware::net)
--- reviewed ---
Cargo.lock
```

## Diff rules

* Code is always shown in the layout of the new version, the old version's line placement is never shown.
  * Removed code is placed where the new layout would have put it.
    If its siblings in the new layout are each on their own row, it gets its own row, otherwise it goes inline next to its neighbour.
    * Removed code that started a line and was followed on it by kept code, such as a removed `pub`, goes inline directly before that code: `[-pub -]name: String,`.
  * A removed node that spans multiple lines has no new layout to follow, so it keeps its old layout, re-indented to fit its new position.
  * If a statement is so heavily changed that only its frame is unchanged (e.g. `let x =` and `;`) it is shown as the whole old statement removed followed by the whole new statement added.
  * The same goes for a statement, other than an `if`, `match`, loop or block, or a match arm, that keeps fewer than 60% of its tokens, counting old and new together.
    Its frame does not count: a `let` pattern or a match arm's pattern.
    Nor do the contents of its blocks, which are diffed statement by statement, nor elements wholly added to or removed from a kept list, such as the fields of a struct literal, which are shown on their own rows.
    A match arm whose body is a block on one side only is compared by the value of the block.
* Formatting only tokens are disregarded when checking for differences.
  These are whitespace, newlines and tokens that rustfmt adds or removes when reformatting, such as trailing commas when a list is split over multiple lines.
  * Blank lines are the exception: rustfmt keeps them, so a blank line added or removed within an item, such as between the statements of a function or the fields of a struct, is shown as a `+` or `-` row.
    Blank lines are compared by how many there are between each pair of kept tokens, the first ones in the new version are the kept ones.
    * A removed blank line goes where the old code after it is placed.
    * The blank lines between the items of an unordered scope are not marked, as items are not diffed by position.
      This includes the blank lines between the items of a wholly added or removed impl block, trait or inline module.
* List separators never create noise in the diff.
  A separator is counted as part of the element added or removed next to it, so it is never marked on its own.
  * When a removed element is given its own row in a vertical list, it is shown with a trailing separator to match its siblings.
    A removed element that is placed inline never gets a trailing separator, we must never produce something like `fn foo(blah: i32,)`.
    A removed comment or attribute of a kept element is not an element, it never gets a trailing separator.
* Removed rows always come before added rows.

### Comments

* A comment block is a run of consecutive comment lines, regardless of whether they are `//`, `///` or `//!` comments.
  A comment block directly above an item, with no blank line between them, is part of that item.
* A comment block on its own, such as a module's `//!` doc comment, is not part of any item and has no name to match it by.
  An old and a new comment block that are not identical are matched when they are in the same position: directly after the same matched item, or both at the start of the scope.
* Comment blocks are diffed line by line.
  Unchanged lines are matched first, then the removed and added lines in each gap between them are paired up in order.
* A pair is shown as a single `~` line when:
  * its first or last word is the same, compared on the text after the comment marker, and
  * the text left after removing the common leading and trailing words is under 50 characters, old and new combined.
* If any pair in a gap does not qualify, the whole gap falls back to showing all its removed lines as `-` rows followed by all its added lines as `+` rows.
* A change of comment marker, such as `//` becoming `///`, is marked like any other change.

### String literals and comment text

* The contents of string literals and comments are diffed as words, where a word is any run of non-whitespace characters.
  Punctuation and format placeholders are part of the word they touch, so `{foo}` and `value.` are each a single word.
* Changed words that are separated only by whitespace are merged into one span, along with the whitespace between them.
  A replaced run is shown as a single removal followed by a single addition, with no space between them:
  `"foo bar baz"` becoming `"foo some thing"` is shown as `"foo [-bar baz-]{+some thing+}"`.
* When words are only added or only removed, the whitespace separating them from their unchanged neighbour is part of the span.
  It is the trailing whitespace, such as `trim {+surrounding +}whitespace`, unless the span is at the end of the text, in which case it is the leading whitespace, such as `paid {}{+ for {}+}`.
* A string literal spanning lines in both versions is diffed line by line, with the same rules as a [comment block](#comments).
  Its lines keep their whitespace, it is content, and are never re-indented.
* Whitespace inside a string literal is content, not formatting.
  If the words are unchanged but the whitespace between them changed, the whitespace itself is marked, such as `"foo[-  -]{+ +}bar"`.
* A changed delimiter, such as a raw string gaining a hash or a `b` prefix being added, is marked on its own and the contents are still diffed as words:
  `r#"foo bar"#` becoming `r##"foo baz"##` is shown as `[-r#"-]{+r##"+}foo [-bar-]{+baz+}[-"#-]{+"##+}`.

### Ordering

* Module items are unordered, except for constants, use statements, type aliases, `macro_rules!` definitions and macro calls.
  The items within an impl block or trait definition are unordered, including associated constants and types.
  Moving an unordered item is not a change, so an item that was only moved does not show up in the diff.
  * Within an [unordered scope](#unordered-scopes), the added, removed and changed items are listed in the order they appear in the new file.
    * A removed item is not in the new file, so it is placed directly after the nearest item before it in the old file that still exists in the new file, even if that item is unchanged and not shown.
      If there is no such item, it is placed first.
    * When a removed item and an added item land in the same position, the removed item comes first.
  * Impl blocks that belong to a type are the exception, see [Impl blocks](#impl-blocks).
* Module level constants, use statements and type aliases are ordered, relative to the other items of the same kind in the same module.
* Module level `macro_rules!` definitions and macro calls, such as `thread_local! { .. }`, are ordered relative to each other.
  A `macro_rules!` macro can only be used below its definition, and a macro call has no name to match it by.
* Function implementations, struct contents and enum contents are ordered.
  This includes statements, match arms, struct fields and enum variants.
* An item's attributes are ordered, as are the elements within an attribute, such as the traits in a `#[derive(..)]`.
  Attribute order can matter, attribute macros and `cfg_attr` are expanded in order.
  * Attributes are compared as written, so `#[derive(A)] #[derive(B)]` becoming `#[derive(A, B)]` is a change even though it means the same thing.
* Moving an ordered element is shown as a removal at its old position and an addition at its new position.
* Named fields, of a struct or of a struct literal, are matched by name.
  A field is only matched with a differently named field, shown as renamed, when neither name is in the other version.

### Unordered scopes

A module, an impl block and a trait definition are each an unordered scope, and are all displayed with the same rules.

* Only the items of the scope that changed are shown, in the order described in [Ordering](#ordering).
  An item changed if it was added or removed, or if it contains a `~`, `+` or `-` line.
* Items that are not shown at all are marked by a single `…` line at the end of the scope.
  Items already marked by a `…` within an ordered list, such as a hidden use statement, do not need it.
* Shown items are separated by a single blank line, as is the `…` at the end of the scope.
  Consecutive constants, use statements, type aliases or module declarations, such as `pub mod foo;`, are not separated when they are of the same kind, they keep the new layout.
  This applies to removed and added items too, so `-pub mod foo;` directly followed by `+pub mod bar;` has no blank line between them.
* An item's attributes and its opening line are always shown together, such as `#[cfg(test)]` and `mod tests {`.
  The same applies to the attributes of a field or variant.
  * The rest of the item follows the usual [Elision](#elision) rules, so a change to only the attributes of a function shows its body in full if it is 6 lines or fewer, and otherwise replaces it with `…`.
* If only the opening line of a scope changed, it is shown as a `~` line followed by a `…`.

### Impl blocks

* An impl block is matched between the old and new revisions by its self type, plus its trait for a trait impl, ignoring formatting.
  * The `impl<..>` parameters and `where` clause are not part of the match, so changing them is shown as a change to the header line.
  * Changing the self type or trait, such as `From<u32>` becoming `From<u64>`, makes it a different impl block.
    The old impl block is shown as removed and the new one as added.
  * Impl blocks with the same match, such as two `impl Foo` blocks, are paired up in file order.
* An impl block belongs to a type when its self type, with `&`, `&mut` and generic arguments removed, names a struct, enum or union defined in the same module.
  There is no type information, so a type in another module, a foreign type or a generic `T` has no impl blocks that belong to it.
  * The type is shown as context before the shown impl blocks that belong to it, even if the type is unchanged.
  * The shown impl blocks that belong to a type are placed directly after it, in the order they appear in the new file, even if they are elsewhere in the file.
  * An impl block that does not belong to a type has no context, and is placed like any other item.
* A trait impl does not include the trait definition as context, the trait is often in another crate.
* A trait definition is not given any context.

### Macros

A macro's input is a stream of tokens, not parsed Rust.
rustfmt only formats a macro call whose input parses as Rust, so the input of any other macro call keeps the layout it was written in.

* A macro's input is diffed as Rust when it parses as Rust, otherwise it is diffed as tokens.
  * It parses as Rust if it is a comma separated list of expressions, such as `format!(..)`, `vec![..]` or `assert_eq!(..)`, or a block of statements.
    This is the same check rustfmt uses to decide whether to format a macro call.
  * It is only diffed as Rust if it parses in both the old and new versions, otherwise both versions are diffed as tokens.
* A token diff follows the same rules as a Rust diff wherever they do not depend on the Rust syntax.
  * Tokens are compared with whitespace disregarded, and are shown in the new layout.
  * Tokens are ordered.
  * The list separator rule still applies, so a separator is counted as part of the element next to it.
    Apart from that, commas are compared like any other token.
  * Each `( .. )`, `[ .. ]` and `{ .. }` group is a scope, so its opening and closing lines are displayed when it contains a changed line.
  * For [elision](#elision) context, each line is a statement, except that a line ending in an opening bracket extends to the line with its matching closing bracket, like a match arm.
  * The contents of each group are checked again, a group whose contents parse as Rust in both versions is diffed as Rust.
    For example, the arm bodies of `tokio::select! { .. }` are diffed as Rust while the arm headers are diffed as tokens.
    A group that does not parse does not affect its siblings.
* A token diff is not an error, the file still parsed.
  Only a file that fails to parse is shown as a plain text diff.
* Specific macros, such as `tokio::select!` or `quote!`, are not special cased.

### Elision

* Lines that must be displayed are:
  * `~`, `+` and `-` lines
  * lines that open or close a scope containing a changed line, such as a function signature, `match self {` or `}`
* When more than 6 lines are between two lines that must be displayed, they are replaced with a single `…` line.
  6 or fewer lines are shown in full.
  * When eliding, context is kept next to each adjacent `~`, `+` or `-` line, and only the remaining lines are replaced with `…`.
    * Context is made of whole statements, a partial statement is meaningless.
      `for`, `loop`, `while`, `if` and `match` count as a single statement, as does a match arm.
    * Statements are taken from the same block as the changed line, closest first, as long as they fit within 3 lines.
      Context stops at the first statement that does not fit.
    * At least one statement is always kept, even if it is over 3 lines.
      If that statement contains blocks, such as a `for` or `let x = match y {`, the contents of each `{ .. }` are replaced with a `…` line.
      Everything outside the braces is still shown, such as the `for` header and each `} else {`.
      Otherwise it is shown in full.
    * An end of the gap that is a scope line, such as `}` or `match self {`, gets no context.
  * The start and end of an ordered list of module level items, such as constants, count as lines that must be displayed.
  * Lines are counted in the new layout, blank lines included.
* Struct fields and enum variants use their own elision rule instead of the 6 line rule.
  This applies whether the struct or enum is changed or only included as context.
  * When the struct or enum is only included as context, its first 6 fields/variants are shown.
  * Every `~`, `+` or `-` field/variant is shown, along with the 3 fields/variants on each side of it.
  * Every other field/variant is elided, each consecutive run of them is replaced with a single `…` line.
  * A `~`, `+` or `-` field/variant is shown in full, except that the fields of a changed variant use this rule too.
  * Every other shown field/variant is shortened:
    * Only the first 3 lines of each comment are shown, the rest is replaced with a `…` line.
    * The contents of an attribute over 3 lines are replaced with `…` on one line, such as `#[arg(…)]`.
    * The contents of a variant's `{ .. }` or `( .. )` are replaced with `…` on one line, such as `List { … },`.
* A `…` must replace at least 2 lines or fields/variants, a run of 1 is shown instead.
  This applies to every elision, including the contents of a block in a context statement.
* A `…` line has the ` ` prefix and is indented to match the first line it replaces.
* Module level `use` statements are never shown, except glob imports and `pub use` re-exports.
  Because use statements are ordered, a hidden use statement next to a shown one is marked with `…`.

## Modules

Rust code is diffed by module rather than by file: items are matched between the old and new revisions by their module path, wherever their file is.
The unit of review is a whole git repository, which may contain any number of crates and workspaces.
The module tree is built syntactically and is build system agnostic, it works the same for Cargo, Bazel, Buck2, Meson or plain `rustc`.
No LSP, type information or build system invocation is needed, and both revisions are read directly from git.

* Every `.rs` file in the repository is parsed.
* `mod foo;` is followed to `foo.rs` or `foo/mod.rs`, or to the file named by a `#[path = "..."]` attribute.
  These are rustc rules, not build system rules.
* An inline `mod foo { .. }` is its own module.
* A file that no `mod` declaration points to is a crate root.
  This finds `lib.rs`, `main.rs`, `src/bin/*.rs`, `tests/*.rs`, `examples/*.rs` and `build.rs` without knowing any build system's rules.
  * Files pulled in with `include!()`, dead files that nothing references, and files referenced by a `mod` whose path cannot be determined syntactically (such as `#[cfg_attr(.., path = "..")]`) also become crate roots.
    They are still diffed correctly, just under an unusual crate name.
* Every item is identified by its full module path, starting with its crate name, such as `my_crate::net::connect`.

### Crate names

The crate name is only used to display and identify modules, so it does not need to match the name the build system uses.
It only needs to be the same in the old and new revisions.

* A crate root that is the library root of a Cargo package (`src/lib.rs`, or the `[lib] path`) is named after the library: the `[lib] name`, otherwise the package name, with `-` replaced by `_`.
* Any other crate root is named after its file stem, such as `tests/api.rs` becoming `api`.
  * If the stem is `main`, `lib` or `mod`, it is instead named after the directory containing it, skipping a directory named `src`.
    That directory is named after its Cargo package if it has a `Cargo.toml`, otherwise its directory name is used, and the repository root uses the repository's directory name.
    So `tools/gen/main.rs` is named `gen`, and `my-app/src/main.rs` is named after the package in `my-app/Cargo.toml`.
  * `-` is replaced by `_`.
* When crate roots share a name, every one of them except a library root has its root file path appended, such as `my_app[my-app/src/main.rs]::config`.
* Crate names are refined later if needed, for example by reading crate names from Bazel `BUILD` files or a `rust-project.json`.

### Module display

* Each file is shown under a `===file/path` header, with the files sorted alphabetically by path.
  This is the same for Rust files, non-Rust files and Rust files that fail to parse.
  * The new file path is shown, unless the file was removed, in which case the old file path is shown.
  * Moving a module to a different file without changing its module path is not a change, such as `foo.rs` becoming `foo/mod.rs`.
    It is shown under its new file path, and only if something in it changed.
* A Rust file's own module is shown as a `mod` block, with its full module path in place of a name, such as `mod my_crate::net {`.
  This line is not real code, it identifies the module.
  * The block is an [unordered scope](#unordered-scopes) containing the module's items.
  * The prefix of its `mod` line and closing `}` is `+` for an added module, `-` for a removed module, `~` for a [renamed module](#renamed-modules) and ` ` otherwise.
* Inner attributes, such as `#![allow(dead_code)]`, are attributes of the module containing them.
  They are shown as the first lines inside the module's block, followed by a blank line, and only when one of them changed.
  * They are an ordered list and follow the same rules as constants.
  * Unchanged inner attributes that are not shown are not marked by the `…` at the end of the block, it only marks items.
* An inline module is an item of its parent module, so it is shown nested within its parent's block as a real `mod foo {`, with its attributes.
* A module declaration, such as `pub mod foo;`, is an unordered item of its parent module and is diffed like any other item.
  This is how adding or removing a module, or changing its visibility or attributes, shows up in the parent.
  * Switching a module between inline and its own file does not change it, `mod foo { .. }` and `mod foo;` are considered the same.
    Any changes to its items are shown in the file that contains it in the new revision.

### Renamed modules

* A module whose path changed but whose contents are identical is a rename.
  Identical means it would produce no diff under the [Diff rules](#diff-rules), so formatting changes are allowed.
  * Each module is considered on its own, its contents are its items, not the contents of its child modules.
  * A renamed module is shown as just its `mod` line with the path change marked, followed by a `…`:

    ```text
    ===network.rs
    ~mod my_crate::[-net-]{+network+} {
         …
     }
    ```

  * The declaration of a renamed module is not shown in the parent module, the rename already covers it.
* If anything else in the module changed it is not a rename.
  The old module is shown as removed and the new module is shown as added.
* Better heuristics, such as detecting a rename with small changes, are left until after the MVP.

### Moved items

* An item removed from one module and added to another with an identical definition is a move.
  Identical means it would produce no diff under the [Diff rules](#diff-rules).
* A move is shown only in the new module, in that module's usual order.
  It is preceded by a `>moved from <old module path>` line, indented to match the item, and the contents of its `{ .. }` are replaced with `…` (subject to the run of 1 rule).
* If the definition changed at all it is not a move.
  It is shown as a removal from the old module and an addition to the new module.
* Better heuristics, such as detecting a move with small changes, are left until after the MVP.

## Stages

Planned stages of development, currently none of this is complete.

### CLI + library only

The primary purpose of this stage is to figure out how we want the diffs to look and behave.
By the end of this stage we should have:

* a library capable of returning structured diffs that the caller can then format into something to be displayed in a GUI or formatted to the terminal.
* a CLI that uses the library to diff the current branch against main/master, it should output in the same format as the test cases
  * the CLI will always be more of an early stage debugging tool, the GUI implemented in later stages will be the real tool
* a large test suite in `testcases` that is run against the diff library via `cargo test`

### GUI

Build a GUI on top of the library

For UI, host a webserver and open the webbrowser to localhost.

Files will look largely like they do in the CLI, one big difference is they can be dynamically expanded.

Instead of toggling between side-by-side and inline diffs, the GUI provides a toggle to show or hide removed code.
Hiding removed code leaves only the new version with its additions highlighted, which gives most of the value of a side-by-side view without the complexity.
This is handled entirely by the GUI and is not represented in the test cases.
All ellipsis in the textual diff will include expanding buttons in the GUI.

```text
    … <expand> <expand all> // clicking expand shows the method signature of all other methods, to see the body either click expand on a particular body or click <expand all>
```

### mark as reviewed

Button to mark a module item as reviewed.
Reviewed module items are not hidden or compressed but instead put at the bottom of the page. Do not hide it, just put them all below a seperator like:

```text
--- reviewed ---`
```

Also color the background differently in the section containing the reviewed module items.

What is marked as a whole:

* each module item of a file's module, such as a function, impl block or inline module, including everything nested within it.
* an ordered list of grouped items, such as consecutive `use` statements or constants, is a single unit.
* the module's inner attributes are a single unit.
* unchanged items shown as context belong to the item after them, so a struct shown before its changed impl block moves with it.
* a non-Rust file, or a Rust file that failed to parse, is a single unit.

Each reviewed file keeps its file heading and `mod` block below the separator, so the item's context is still visible.
The left pane keeps its order and shows reviewed items dimmed with a ✓.

Marks are kept per review (a PR or a local branch) in rukiew's state file.
A mark records the item's key (file path, item kind and name) and a hash of its diff.
When the item's diff changes, such as after a new push, the mark no longer applies and the item is shown as unreviewed again.
Marking happens in the page without reloading it, the server only records the mark.

### keyboard navigation

provide some sort of mechanism for a currently selected module item:

* arrow keys + jk navigate between module items
* space marks a module item as read
* enter navigates vs code to the module item

### order for understanding

A toggle to view the review at module item level instead of module level.
This forms a graph of connections between the changes to present module items with the least amount of dependencies first.

* this removes the file and module grouping, but each module item should still indicate the file and module it is from.
* provide options: ReorderWithinFile, ReorderAcrossFiles, None

### github integration

GitHub is accessed through the [GitHub CLI](https://cli.github.com) `gh`, so rukiew has no login of its own, the user only needs to have run `gh auth login`.

Pages:

* `/` lists the user's open PRs on all of GitHub, those created by the user and those requesting the user's review.
* The left pane of `/` and `/repo/<owner>/<name>` lists the registered repos, highlighting the repo being viewed.
  * The left pane holds only the tabs and the list, so the list does not move when navigating between these pages.
  * When the repo being viewed is out of view in the list, the pane scrolls to show it as the first entry, or as near the top as the pane can scroll.
  * Repos registered to the same local clone are shown as one entry, named after the repo that is not a fork, as a clone often has remotes for both a repo and the user's fork of it.
    When that does not decide, the repo at the `origin` remote is used, then the first remote alphabetically.
* `/repo/<owner>/<name>` lists a registered repo's 10 most recently updated open or merged PRs, followed by its local branches.
* Lists of PRs only fetch the 10 PRs they show, most recently updated first. A "Show more" button below a list fetches the next 10 and appends them, until there are no more.
* Every listed PR has a dot to its left showing its status, the first that applies of:
  merged (purple), draft (white with a dashed black outline), CI failing on its head commit (red), approved (green), anything else (gray).
  Every dot has a black outline.
* `/repo/<owner>/<name>/pr/<number>` reviews a PR, diffing the merge base of the PR and its base branch against the PR's head, the same diff GitHub shows.
  * The PR's commits are fetched into the registered clone if they are not already there.
    No local refs are created and the working tree is not touched, so the PR does not need to be checked out.
  * The top of the main area shows the PR's description, as rendered by GitHub, followed by a feedback box with the buttons Close, Reject, Feedback, Approve and Merge.
    * Reject, Feedback and Approve submit a review on GitHub: requesting changes, commenting or approving, with the feedback as its body.
      Reject and Feedback need some feedback, Approve does not.
    * Close closes the PR without merging and Merge merges it, both after asking for confirmation, and both leave the feedback, if any, as a comment.
      Merge uses the merge method GitHub offers the user first on the repo, and is refused when commits were pushed after the page loaded, so only what was reviewed is merged.
    * While the PR's branch is behind its base branch in a way that blocks merging, and the user can update it, an Update branch button shows before Merge.
      It merges the base branch into the PR's branch, as GitHub's button does, and is refused when commits were pushed after the page loaded.
      The page then reviews the resulting merge commit in place of the reviewed head without reloading, since it only brings in the base branch, so Merge merges it without the notice of new commits.
      If anything else was pushed too, the notice shows as usual.
    * A merged PR has no feedback box, a purple Merged badge stands in place of its buttons.
      Merging from the page replaces the feedback box the same way, without reloading.
    * The total lines the PR adds and removes are shown at the right of the row of buttons, or of the Merged badge, lined up with the edge of the feedback box.
      They count the lines of a plain line diff of each whole file, as `git diff --numstat` does, not the rows shown.
  * The left pane lists the CI checks of the PR's latest commit between the PR's details and the tree of changes, each linking to its details and marked as passed, failed, running or skipped.
    Until GitHub answers with them, the list says they are loading.
    The list refreshes itself without reloading the page: every 15 seconds while a check is running, otherwise every minute while the PR is open, and never while the tab is hidden.
    The checks are always those of the latest commit, so when commits are pushed after the page loaded, a notice at the top of the page says so and offers to refresh to review them.
  * Descriptions are written by anyone, so pages only run scripts served by rukiew itself, enforced with a Content-Security-Policy.
* `/repo/<owner>/<name>/branch/<branch>` reviews a local branch against the merge base with main/master.
  The checked out branch includes uncommitted changes.
  The total lines the branch adds and removes are shown at the top of the main area.
* A review page's left pane is headed by `Home | <repo name>` links, with `<repo name>` highlighted as on the repo's own page.
* Pages are shown as soon as they can be, without waiting on GitHub for what can come later:
  * `/` and `/repo/<owner>/<name>` show their left pane at once, and their main area, which waits on GitHub, once it is ready.
  * A PR's review page is shown once its diff is done, and its CI checks once GitHub answers, as fetching them is slow for GitHub.
    The checks are fetched side by side with the diff, so they are usually there by the time the diff is.

Reviewing needs a local clone, so rukiew must be told where each repo's clone is:

* `rukiew --register` registers the git repository it is run in as the local clone of every GitHub repo its remotes point at, so a fork with an `upstream` remote registers both.
  It fails if the directory is not in a git repository or has no remote pointing at GitHub.
  Whether each repo is a fork is looked up on GitHub when it is registered.
  Registering again replaces earlier registrations of the same repos, and unregisters repos registered to the same clone whose remote has since been removed.
* A page about a repo that is not registered asks the user to run `rukiew --register` in its clone.
  The registered clone is checked to still exist and still have a remote pointing at the repo on every page load.
  If it does not, the error is shown with a button to unregister the repo, along with any other repos of the same clone that are also broken, such as a fork whose clone was deleted.
* Registrations are kept in rukiew's state file, a JSON file shared by all of rukiew's persistent state, in the platform's state directory, such as `~/.local/state/rukiew/state.json` on Linux.

## Test cases

Test cases live in the `testcases` folder.
Each test case consists of `*.old` and `*.new` files, when fed into the test, the `.old`/`.new` postfix is stripped out.
Files can be in subdirectories, such as `config/mod.rs.new`.
A file with only a `.new` version was added and a file with only an `.old` version was removed.
The test case directory is treated as the root of a repository whose directory is named `example`, so a root `lib.rs` with no `Cargo.toml` is the crate `example`.
The `output.txt` contains the exact output of the CLI with the old and new files fed into the engine as if they were a branch.
The inputs and outputs can contain test comments which look like `>>> some extra context`.
The actual engine never outputs `>>>` style comments, its used purely in the test cases to give extra context.

Each line of output starts with a single character prefix:

* ` ` an unchanged line
* `+` an entirely added line
* `-` an entirely removed line
* `~` a line that mixes unchanged code with added and/or removed code

A blank line has no prefix.
Each file appears under a single `===file/path` header, and files are separated by a blank line.
Within a Rust file, each module is a `mod` block, see [Module display](#module-display).
A `>moved from <module path>` line marks an item that was moved from another module, see [Moved items](#moved-items).

Within a `~` line, the exact removed and added spans are marked in the style of `git diff --word-diff`: `[-removed-]` and `{+added+}`.
Lines that are entirely added or removed are not marked, the `+`/`-` prefix is enough.
In the GUI these spans are shown with a red/green background instead.
