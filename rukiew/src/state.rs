//! rukiew's persistent state, a single JSON file shared by everything rukiew needs to remember.
//!
//! It lives in the platform's state directory, such as `~/.local/state/rukiew/state.json` on Linux.
//! The file is read fresh whenever it is needed, so `rukiew --register` takes effect in a running server.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
    /// Local clones of GitHub repos, keyed by `owner/name`.
    #[serde(default)]
    pub repos: BTreeMap<String, RepoState>,
    /// Fields this version does not know about, such as those written by a newer rukiew,
    /// kept so saving does not drop them.
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RepoState {
    /// The root of the local clone.
    pub path: PathBuf,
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
pub fn load() -> Result<State> {
    let path = path()?;
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .with_context(|| format!("failed to read rukiew's state from {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
        Err(e) => Err(e).with_context(|| format!("failed to read {}", path.display())),
    }
}

/// Write the state, replacing the file in one step so a reader never sees it half written.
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

    #[test]
    fn unknown_fields_are_kept() {
        let json = r#"{"repos":{"a/b":{"path":"/src/b"}},"future":{"x":1}}"#;
        let state: State = serde_json::from_str(json).unwrap();
        assert_eq!(state.repo("A/B").unwrap().1.path, PathBuf::from("/src/b"));
        let saved = serde_json::to_value(&state).unwrap();
        assert_eq!(saved["future"]["x"], 1);
    }
}
