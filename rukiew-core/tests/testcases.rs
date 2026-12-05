//! Runs every test case in the repository's `testcases` folder.
//!
//! See the readme's "Test cases" section for the layout of a test case.
//! Run a single test case with `cargo test --test testcases -- 12`.

use std::fs;
use std::path::{Path, PathBuf};

use libtest_mimic::{Arguments, Failed, Trial};
use rukiew_core::Revision;

/// The name of the repository root directory that every test case pretends to be.
const REPO_NAME: &str = "example";

fn main() {
    let args = Arguments::from_args();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../testcases");

    let mut cases: Vec<PathBuf> = fs::read_dir(&root)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", root.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .collect();
    // Sort numerically where possible so the output follows test case numbering.
    cases.sort_by_key(|path| {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        (name.parse::<u64>().unwrap_or(u64::MAX), name)
    });

    let trials = cases
        .into_iter()
        .map(|dir| {
            let name = dir.file_name().unwrap().to_string_lossy().into_owned();
            Trial::test(name, move || run_case(&dir))
        })
        .collect();

    libtest_mimic::run(&args, trials).exit();
}

fn run_case(dir: &Path) -> Result<(), Failed> {
    let mut old = Revision::new();
    let mut new = Revision::new();
    let mut expected = None;

    for file in walk(dir) {
        let relative = file
            .strip_prefix(dir)
            .unwrap()
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let contents = fs::read_to_string(&file)
            .map_err(|e| format!("failed to read {}: {e}", file.display()))?;

        if relative == "output.txt" {
            expected = Some(strip_test_comments(&contents));
        } else if let Some(path) = relative.strip_suffix(".old") {
            old.insert(path, strip_test_comments(&contents));
        } else if let Some(path) = relative.strip_suffix(".new") {
            new.insert(path, strip_test_comments(&contents));
        } else {
            return Err(format!("unexpected file in test case: {relative}").into());
        }
    }
    let expected = expected.ok_or("test case has no output.txt")?;

    let review = rukiew_core::diff(REPO_NAME, &old, &new);
    let actual = rukiew_core::text::render(&review);

    if normalize(&actual) == normalize(&expected) {
        Ok(())
    } else {
        Err(format!(
            "output did not match\n--- expected\n{}\n--- actual\n{}\n---",
            normalize(&expected),
            normalize(&actual),
        )
        .into())
    }
}

/// Remove `>>> ...` test comment lines, which only exist to explain the test case.
fn strip_test_comments(text: &str) -> String {
    text.split_inclusive('\n')
        .filter(|line| !line.trim_start().starts_with(">>>"))
        .collect()
}

/// Ignore trailing newlines, test case files may or may not end with one.
fn normalize(text: &str) -> &str {
    text.trim_end_matches('\n')
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}
