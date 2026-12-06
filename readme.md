# rukiew - a structural review tool for rust

A local application for reviewing PRs in a high level structural format.
Rukiew still presents code to you but does away with line numbers to provide a diff that focuses on the semantic change without plain text formatting getting in the way.

## Installation

```shell
# the web GUI, run `rukiew` anywhere to open the app in your browser
cargo install --git https://github.com/rukai/rukiew rukiew
# the CLI, run `rukiew-cli` in a repository to print the diff
cargo install --git https://github.com/rukai/rukiew rukiew-cli
```

## web GUI

The web GUI is the recommended experience.
It runs locally on your machine, looks at your local repos and calls into the `gh` github CLI to fetch PR information from github.

It supports basic diff and syntax highlighting of many languages, but rust support is special and will do structural level diffing to provide context from outer scopes.

<!--TODO include a screenshot here-->

Hidden lines can be expanded.

## CLI

The CLI runs the same engine as the GUI but does a basic diff with color output, but no way to expand hidden lines.

<!--TODO include a screenshot here-->

## Prior art

Difftastic is close but there a few key differences to what I need:

1. difftastic is a terminal tool but I need a GUI tool so that:
   * I can mark module items as reviewed
   * I can do full syntax highlighting, leaving diff coloring to the background
2. I need to hide reformatting, not just color around it.
   * e.g. <https://github.com/Wilfred/difftastic/blob/master/img/reformat.png> the import here is reflowed across multiple lines, I need this reflow to be entirely invisible, showing only the code change.
3. I need full outer scope context and no irrelevant noise.
   * difftastic still relies on the classic +3 lines of context above and below, but I need the context to be determined structurally

## LLM usage

This project was initially designed, scoped out and examples + test cases written by hand.
Then LLMs were used for all implementation and further test cases.
The vast majority of the implementation is entirely unreviewed.
I believe it is very important to review code, hence I built this project, but this is just a weekend project for me, so I cant afford that kind of time for it.
