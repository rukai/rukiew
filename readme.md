# rukiew - a structural review tool

A local application for reviewing PRs in a high level structural format.
Rukiew still presents code to you but does away with line numbers to provide a diff that focuses on the semantic change without plain text formatting getting in the way.
Well, thats the plan anyway, currently nothing exists.

## Goals

* User runs command in local directory to open the application, it automatically diffs the current branch against main/master
* reviews are broken up into segments called chunks.
  * a chunk is always a function, struct/enum, impl block+struct/enum, alias, constant or other top level type
  * functions will be further semantically broken up into scopes but these are not chunks.
* UI layout
  * left pane is a list of all files with chunks
    * clicking on a chunk jumps to it
    * clicking on a file jumps to it
  * main area shows the chunks under review in an infinite scroll
    * performance is important here and smooth scrolling is expected.
    * real estate is precious, keep this area fairly tight
    * group chunks by file
  * chunk display
    * Basic look of syntax should be like github - syntax highlighting + background color indicates added/removed
    * no line numbers, it would get in the way of the structural diffing
    * a single column diff, laid out as described in [Diff rules](#diff-rules)
* Structural support for rust but basic diff support for all other files
* syntax highlighting for sh, cpp, c, ts, js, html, css, md, rb, yaml, json, toml, lock, .gitignore
* if an error is encountered when processing a file, display a big error followed by a non-chunked version of the file
* Never hide large files
* for designing the exact diff format, we can assume that once code reaches rukiew it compiles and passes standard clippy lints. It's also fine for the happy path to assume rustfmt'd code, but since rustfmt just bails when it doesnt like something, we still need basic handling for non rustfmt'd code

### example left pane

```text
* dpedal_firmware/src/main.rs
  ➕ fn main
* dpedal_firmware/src/foo.rs
  ➕ Foo.bar
  ➖ Foo.baz
--- reviewed ---
Cargo.lock
```

## Diff rules

* Code is always shown in the layout of the new version, the old version's line placement is never shown.
  * Removed code is placed where the new layout would have put it.
    If its siblings in the new layout are each on their own row, it gets its own row, otherwise it goes inline next to its neighbour.
  * A removed node that spans multiple lines has no new layout to follow, so it keeps its old layout, re-indented to fit its new position.
  * If a statement is so heavily changed that only its frame is unchanged (e.g. `let x =` and `;`) it is shown as the whole old statement removed followed by the whole new statement added.
    The exact threshold is not decided yet, this is the initial rule.
* Formatting only tokens are disregarded when checking for differences.
  These are whitespace, newlines and tokens that rustfmt adds or removes when reformatting, such as trailing commas when a list is split over multiple lines.
* List separators never create noise in the diff.
  A separator is counted as part of the element added or removed next to it, so it is never marked on its own.
  * When a removed element is given its own row in a vertical list, it is shown with a trailing separator to match its siblings.
    A removed element that is placed inline never gets a trailing separator, we must never produce something like `fn foo(blah: i32,)`.
* Removed rows always come before added rows.

### Comments

* A comment block is a run of consecutive comment lines, regardless of whether they are `//`, `///` or `//!` comments.
  A comment block directly above an item, with no blank line between them, is part of that item's chunk.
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
* Whitespace inside a string literal is content, not formatting.
  If the words are unchanged but the whitespace between them changed, the whitespace itself is marked, such as `"foo[-  -]{+ +}bar"`.

### Ordering

* Function, struct and enum definitions are unordered, this includes methods within an impl block.
  Moving them is not a change, so an item that was only moved does not show up in the diff.
  * Within an impl block, changed methods are shown first and unchanged methods are never shown.
    A single `…` at the end of the impl block indicates that unchanged methods exist.
  * Within a chunk containing unordered items, the added, removed and changed items are listed in the order they appear in the new file.
    * A removed item is not in the new file, so it is placed directly after the nearest item before it in the old file that still exists in the new file, even if that item is unchanged and not shown.
      If there is no such item, it is placed first.
    * When a removed item and an added item land in the same position, the removed item comes first.
* Constants, use statements and type aliases are ordered, relative to the other items of the same kind in the same module.
* Function implementations, struct contents and enum contents are ordered.
  This includes statements, match arms, struct fields and enum variants.
* Moving an ordered element is shown as a removal at its old position and an addition at its new position.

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
  * The first 6 fields/variants are always shown.
  * Every `~`, `+` or `-` field/variant is shown, along with the 3 fields/variants on each side of it.
  * Every other field/variant is elided, each consecutive run of them is replaced with a single `…` line.
* A `…` must replace at least 2 lines or fields/variants, a run of 1 is shown instead.
  This applies to every elision, including the contents of a block in a context statement.
* A `…` line has the ` ` prefix and is indented to match the first line it replaces.
* Module level `use` statements are never shown, except glob imports and `pub use` re-exports.
  Because use statements are ordered, a hidden use statement next to a shown one is marked with `…`.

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

Chunks will look largely like they do in the CLI, one big difference is they can be dynamically expanded.

Instead of toggling between side-by-side and inline diffs, the GUI provides a toggle to show or hide removed code.
Hiding removed code leaves only the new version with its additions highlighted, which gives most of the value of a side-by-side view without the complexity.
This is handled entirely by the GUI and is not represented in the test cases.
All ellipsis in the textual diff will include expanding buttons in the GUI.

```text
    … <expand> <expand all> // clicking expand shows the method signature of all other methods, to see the body either click expand on a particular body or click <expand all>
```

### mark as reviewed

Button to mark a chunk as reviewed.
Reviewed chunks are not hidden or compressed but instead put at the bottom of the page. Do not hide it, just put them all below a seperator like:

```text
--- reviewed ---`
```

Also color the background differently in the section containing the hidden chunks.

### keyboard navigation

provide some sort of mechanism for a currently selected chunk:

* arrow keys + jk navigate between chunks
* space marks a chunk as read
* enter navigates vs code to the chunk

### order for understanding

Option to form a graph of connections between the changes to present chunks with the least amount of dependencies first.

* this will change the UI to remove function grouping, but chunks should still indicate the file they are from.
* provide options: ReorderWithinFile, ReorderAcrossFiles, None

### github integration

1. oauth with github
2. show UI for selecting PRs created by the user and with requested reviews for the user.

## Prior art

Difftastic is close but there a few key differences to what I need:

1. difftastic is a terminal tool but I need a GUI tool so that:
   * I can mark chunks as reviewed
   * I can do full syntax highlighting, leaving diff coloring to the background
2. I need to hide reformatting, not just color around it.
   * e.g. <https://github.com/Wilfred/difftastic/blob/master/img/reformat.png> the import here is reflowed across multiple lines, I need this reflow to be entirely invisible, showing only the code change.
3. I need full outer scope context and no irrelevant noise.
   * difftastic still relies on the classic +3 lines of context above and below, but I need the context to be determined structurally

## Test cases

Test cases live in the `testcases` folder.
Each test case consists of `*.old` and `*.new` files, when fed into the test, the `.old`/`.new` postfix is stripped out.
The `output.txt` contains the exact output of the CLI with the old and new files fed into the engine as if they were a branch.
The inputs and outputs can contain test comments which look like `>>> some extra context`.
The actual engine never outputs `>>>` style comments, its used purely in the test cases to give extra context.

Each line of output starts with a single character prefix:

* ` ` an unchanged line
* `+` an entirely added line
* `-` an entirely removed line
* `~` a line that mixes unchanged code with added and/or removed code

A blank line has no prefix.
Each file appears under a single `===path` header, and chunks within a file are separated by a blank line.

Within a `~` line, the exact removed and added spans are marked in the style of `git diff --word-diff`: `[-removed-]` and `{+added+}`.
Lines that are entirely added or removed are not marked, the `+`/`-` prefix is enough.
In the GUI these spans are shown with a red/green background instead.
