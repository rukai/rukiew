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
  * left pane is a list of all files with chunks - MaximumVP will allow for other formats here
    * clicking on a chunk jumps to it
    * clicking on a file jumps to it
  * main area shows the chunks under review in an infinite scroll
    * performance is important here and smooth scrolling is expected.
    * real estate is precious, keep this area fairly tight
    * group chunks by file
  * chunk display
    * Basic look of syntax should be like github - syntax highlighting + background color indicates added/removed
    * no line numbers, it would get in the way of the structural diffing
    * generally use side-by-side diffs, but if no removals then simplify to an inline diff
* Structural support for rust but basic diff support for all other files
* syntax highlighting for sh, cpp, c, ts, js, html, css, md, rb, yaml, json, toml, lock, .gitignore
* if an error is encountered when processing a file, display a big error followed by a non-chunked version of the file
* Never hide large files
* for designing the exact diff format, we can assume that once code reaches rukiew it compiles and passes standard clippy lints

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

For UI, I dont have strong opinions, maybe we should use GPUI? Maybe we should serve an html+css page?
It definitely needs to have web level support for copying text.
Do we need an LSP for the MVP or MaximumVP

Chunks will look largely like they do in the CLI, one big difference is they can be dynamically expanded.
All ellipsis in the textual diff will include expanding buttons in the GUI.

```text
    … <expand> <expand all> // clicking expand shows the method signature of all other methods, to see the body either click expand on a particular body or click <expand all>
```

### mark as reviewed

middle click a chunk to mark as reviewed.
Reviewed chunks are not hidden or compressed but instead put at the bottom of the page. Do not hide it just put them all below a seperator like:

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

Within a line that mixes changed and unchanged code, the exact removed and added spans are marked in the style of `git diff --word-diff`:
`[-removed-]` and `{+added+}`. In side-by-side diffs removals are marked on the left and additions on the right.
Lines that are entirely added or removed are not marked, the `+`/`-` prefix is enough.
In the GUI these spans are shown with a red/green background instead.
