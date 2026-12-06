# rukiew - a structural review tool for rust

A local application for reviewing PRs in a high level structural format.
Rukiew still presents code to you but does away with line numbers to provide a diff that focuses on the semantic change without plain text formatting getting in the way.

## Installation

```shell
# the web GUI, run `rukiew` anywhere to run the web service + open the app in your browser
cargo install --git https://github.com/rukai/rukiew rukiew
# the CLI, run `rukiew-cli` in a repository to print the diff
cargo install --git https://github.com/rukai/rukiew rukiew-cli
```

If you want the rukiew web service to start automatically when you log in to your machine, you can install the .deb package on apt systems, run the following from the root of this repo:

```shell
scripts/build-deb.sh
sudo apt install --reinstall --allow-downgrades -y ./target/debian/rukiew_0.1.0_amd64.deb
```

## web GUI

The web GUI is the recommended experience.
It runs locally on your machine, looks at your local repos and fetches PR information from github's API using the login of the `gh` github CLI, which it also uses to act on PRs.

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

### Finding out why a page is slow

Run `cargo run --release -p rukiew -- --port 8000 --trace trace.json` (stop the systemd service first, or pass `--port`) and load the slow pages.
Open `trace.json` in <https://ui.perfetto.dev> to see each request as a timeline of each GitHub query, each `gh` and `git` command, and each step of diffing and rendering.
Steps that ran at the same time are shown side by side.
The file can be opened at any time, rukiew does not need to be stopped first.

Every step is also logged to stderr as it finishes, with how long it took.
A step's wall time is `time.busy` (running) plus `time.idle` (waiting, such as on GitHub).
