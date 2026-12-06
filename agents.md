# Rukiew - a structural diff review tool for rust

Refer to readme.md for spec and testcases for extensive example behaviours.

The implementation of this project is entirely LLM authored by you, so make any changes you believe are required to maintain a robust and simple codebase.

## Checking your work

After making any changes to the rust codebase run the following:

```shell
cargo clippy --all-targets
cargo test
cargo fmt --all
```

## diff logic changes

Whenever you change the parser, diff logic etc.
First add at least one test case that passes with the existing bad behaviour.
Then commit that change, and proceed with your fix.

## Design

Make sure to look at design.md
