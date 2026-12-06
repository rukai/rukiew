//! rukiew's persistent state, a single JSON file shared by everything rukiew needs to remember.
//!
//! It lives in the platform's state directory, such as `~/.local/state/rukiew/state.json` on Linux.
//! The file is read fresh whenever it is needed, so `rukiew --register` takes effect in a running server.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
    /// Local clones of GitHub repos, keyed by `owner/name`.
    #[serde(default)]
    pub repos: BTreeMap<String, RepoState>,
    /// The units of each review marked as reviewed, keyed by [`review_target`].
    /// Each maps a unit's key to the hash of its contents when it was marked,
    /// so a unit that changed since is no longer reviewed, see [`crate::html`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reviews: BTreeMap<String, BTreeMap<String, String>>,
    /// Fields this version does not know about, such as those written by a newer rukiew,
    /// kept so saving does not drop them.
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RepoState {
    /// The root of the local clone.
    pub path: PathBuf,
    /// The name of the clone's git remote pointing at the repo, such as `origin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// Whether the repo is a fork on GitHub, `None` if it could not be found out when registered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_fork: Option<bool>,
    /// Fields this version does not know about, kept so saving does not drop them.
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

/// A local clone that repos are registered to, see [`State::clones`].
pub struct Clone<'a> {
    pub path: &'a std::path::Path,
    /// The `owner/name` the clone is shown as.
    pub primary: &'a str,
}

impl State {
    /// The registered clone of a GitHub repo, with the `owner/name` it was registered as.
    /// GitHub names are case insensitive.
    pub fn repo(&self, name_with_owner: &str) -> Option<(&str, &RepoState)> {
        self.repos
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name_with_owner))
            .map(|(key, repo)| (key.as_str(), repo))
    }

    /// The registered repos grouped by their local clone, sorted by the primary repo.
    ///
    /// A clone usually has a remote for the repo and one for the user's fork of it, so the primary
    /// repo is the one that is not a fork. When that does not decide, the one at the `origin` remote
    /// is preferred, then the first remote alphabetically.
    pub fn clones(&self) -> Vec<Clone<'_>> {
        let mut groups: BTreeMap<&std::path::Path, Vec<(&str, &RepoState)>> = BTreeMap::new();
        for (key, repo) in &self.repos {
            groups
                .entry(repo.path.as_path())
                .or_default()
                .push((key, repo));
        }
        let mut clones: Vec<Clone> = groups
            .into_iter()
            .map(|(path, mut repos)| {
                let has_source = repos.iter().any(|(_, r)| r.is_fork == Some(false));
                repos.sort_by_key(|(key, r)| {
                    let fork = has_source && r.is_fork != Some(false);
                    let origin = r.remote.as_deref() == Some("origin");
                    let remote = r.remote.as_deref().unwrap_or(key);
                    (fork, !origin, remote.to_owned())
                });
                Clone {
                    path,
                    primary: repos[0].0,
                }
            })
            .collect();
        clones.sort_by_key(|c| c.primary.to_lowercase());
        clones
    }
}

/// Identifies a review in [`State::reviews`], such as `owner/name/pr/12` or `owner/name/branch/main`.
/// GitHub names are case insensitive, so the repo is lowercased.
pub fn review_target(name_with_owner: &str, kind: &str, name: &str) -> String {
    format!("{}/{kind}/{name}", name_with_owner.to_lowercase())
}

/// The path of the state file.
pub fn path() -> Result<PathBuf> {
    // only Linux has a state directory, elsewhere local data is the closest match
    let dir = dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .context("could not determine a directory to store rukiew's state in")?;
    Ok(dir.join("rukiew").join("state.json"))
}

/// Read the state, which is empty if it was never saved.
#[tracing::instrument(name = "state: load", skip_all)]
pub fn load() -> Result<State> {
    let path = path()?;
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .with_context(|| format!("failed to read rukiew's state from {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
        Err(e) => Err(e).with_context(|| format!("failed to read {}", path.display())),
    }
}

/// Change the state and save it. Holds a lock throughout, so changes made by requests handled at
/// the same time are not lost.
pub fn update(change: impl FnOnce(&mut State)) -> Result<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = load()?;
    change(&mut state);
    save(&state)
}

/// Write the state, replacing the file in one step so a reader never sees it half written.
#[tracing::instrument(name = "state: save", skip_all)]
pub fn save(state: &State) -> Result<()> {
    let path = path()?;
    let dir = path.parent().unwrap();
    std::fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    let mut json = serde_json::to_string_pretty(state)?;
    json.push('\n');
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&temp, json).with_context(|| format!("failed to write {}", temp.display()))?;
    std::fs::rename(&temp, &path).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(path: &str, remote: &str, is_fork: Option<bool>) -> RepoState {
        RepoState {
            path: PathBuf::from(path),
            remote: Some(remote.to_owned()),
            is_fork,
            other: Default::default(),
        }
    }

    fn primaries(state: &State) -> Vec<&str> {
        state.clones().into_iter().map(|c| c.primary).collect()
    }

    #[test]
    fn clones_prefer_the_source_repo() {
        let mut state = State::default();
        // origin is the user's fork, upstream is the source
        state
            .repos
            .insert("me/tool".into(), repo("/a", "origin", Some(true)));
        state
            .repos
            .insert("org/tool".into(), repo("/a", "upstream", Some(false)));
        // nothing known about forks: origin wins
        state.repos.insert("x/lib".into(), repo("/b", "zz", None));
        state
            .repos
            .insert("y/lib".into(), repo("/b", "origin", None));
        // no origin: the first remote alphabetically
        state.repos.insert("p/app".into(), repo("/c", "beta", None));
        state
            .repos
            .insert("q/app".into(), repo("/c", "alpha", None));
        // a fork alone in its clone is still shown
        state
            .repos
            .insert("me/solo".into(), repo("/d", "origin", Some(true)));
        assert_eq!(primaries(&state), ["me/solo", "org/tool", "q/app", "y/lib"]);
    }

    #[test]
    fn unknown_fields_are_kept() {
        let json = r#"{"repos":{"a/b":{"path":"/src/b"}},"future":{"x":1}}"#;
        let state: State = serde_json::from_str(json).unwrap();
        assert_eq!(state.repo("A/B").unwrap().1.path, PathBuf::from("/src/b"));
        let saved = serde_json::to_value(&state).unwrap();
        assert_eq!(saved["future"]["x"], 1);
    }
}
