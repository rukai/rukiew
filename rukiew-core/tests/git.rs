//! Tests reading revisions out of a real git repository, requires `git` to be installed.

use std::path::{Path, PathBuf};
use std::process::Command;

use rukiew_core::git;

struct TempRepo(PathBuf);

impl TempRepo {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir()
            .join(format!("rukiew-git-test-{}-{name}", std::process::id()))
            .join("myrepo");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let repo = TempRepo(dir);
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn git(&self, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(&self.0)
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    fn write(&self, path: &str, contents: &str) {
        let full = self.0.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, contents).unwrap();
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
    }
}

fn files(rev: &rukiew_core::Revision) -> Vec<(String, String)> {
    rev.files()
        .map(|(p, c)| (p.to_owned(), String::from_utf8_lossy(c).into_owned()))
        .collect()
}

#[test]
fn revisions_and_working_tree() {
    let repo = TempRepo::new("revisions");
    repo.write("src/lib.rs", "fn a() {}\n");
    repo.write(".gitignore", "/target\n");
    repo.commit("first");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo.write("src/lib.rs", "fn a() {}\nfn b() {}\n");
    repo.write("README.md", "hi\n");
    repo.commit("second");

    // uncommitted: a modification, a deletion, an untracked file and an ignored file
    repo.write("src/lib.rs", "fn c() {}\n");
    std::fs::remove_file(repo.path().join("README.md")).unwrap();
    repo.write("src/new.rs", "fn d() {}\n");
    repo.write("target/out.rs", "ignored\n");

    assert_eq!(git::repo_name(repo.path()).unwrap(), "myrepo");
    // works from a subdirectory too
    assert_eq!(git::repo_name(&repo.path().join("src")).unwrap(), "myrepo");

    let base = git::default_base(repo.path()).unwrap();
    let old = git::load_revision(repo.path(), &base).unwrap();
    assert_eq!(
        files(&old),
        [
            (".gitignore".into(), "/target\n".into()),
            ("src/lib.rs".into(), "fn a() {}\n".into()),
        ]
    );

    let head = git::load_revision(&repo.path().join("src"), "HEAD").unwrap();
    assert_eq!(
        files(&head),
        [
            (".gitignore".into(), "/target\n".into()),
            ("README.md".into(), "hi\n".into()),
            ("src/lib.rs".into(), "fn a() {}\nfn b() {}\n".into()),
        ]
    );

    let work = git::load_working_tree(&repo.path().join("src")).unwrap();
    assert_eq!(
        files(&work),
        [
            (".gitignore".into(), "/target\n".into()),
            ("src/lib.rs".into(), "fn c() {}\n".into()),
            ("src/new.rs".into(), "fn d() {}\n".into()),
        ]
    );
}

#[test]
fn branches() {
    let repo = TempRepo::new("branches");
    repo.write("a.rs", "\n");
    repo.commit("first");
    repo.git(&["branch", "feature/foo"]);
    repo.git(&["checkout", "-q", "-b", "other"]);
    repo.write("b.rs", "\n");
    repo.commit("second");

    let mut branches = git::branches(repo.path()).unwrap();
    branches.sort_by(|a, b| a.name.cmp(&b.name));
    let summary: Vec<(&str, bool, &str)> = branches
        .iter()
        .map(|b| (b.name.as_str(), b.checked_out, b.subject.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            ("feature/foo", false, "first"),
            ("main", false, "first"),
            ("other", true, "second"),
        ]
    );
    let main = git::load_revision(repo.path(), "main").unwrap();
    let base = git::default_base_of(repo.path(), "refs/heads/other").unwrap();
    assert_eq!(git::load_revision(repo.path(), &base).unwrap(), main);
}

#[test]
fn default_base_falls_back_to_master() {
    let repo = TempRepo::new("master");
    repo.git(&["checkout", "-q", "-b", "master"]);
    repo.write("a.rs", "\n");
    repo.commit("first");
    let head = git::load_revision(repo.path(), "HEAD").unwrap();
    assert_eq!(head.len(), 1);
    assert!(!git::default_base(repo.path()).unwrap().is_empty());
}

#[test]
fn errors() {
    let repo = TempRepo::new("errors");
    repo.git(&["checkout", "-q", "-b", "trunk"]);
    repo.write("a.rs", "\n");
    repo.commit("first");
    assert!(matches!(
        git::default_base(repo.path()),
        Err(git::GitError::NoDefaultBase)
    ));
    assert!(matches!(
        git::load_revision(repo.path(), "no-such-branch"),
        Err(git::GitError::Command { .. })
    ));
}
