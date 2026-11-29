//! What the owner has approved, per project. This file and the log are the
//! only things sesam keeps on disk, and neither holds a value.

use crate::fsutil;
use crate::paths::Paths;
use crate::project::Project;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Store {
    /// Known projects by project id.
    pub projects: BTreeMap<String, StoredProject>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredProject {
    pub name: String,
    pub root: PathBuf,
    /// Manifest entries the owner has approved, as written.
    pub approved: Vec<String>,
}

/// Why the file could not be loaded. It holds every approval, so it must
/// not be saved over then: the owner may still repair it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    Unreadable(String),
    Damaged(String),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Unreadable(why) => write!(f, "cannot be read: {why}"),
            LoadError::Damaged(why) => write!(f, "is damaged: {why}"),
        }
    }
}

impl Store {
    /// A missing file loads as an empty store.
    pub fn load(paths: &Paths) -> Result<Store, LoadError> {
        let bytes = match std::fs::read(paths.projects_file()) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Store::default()),
            Err(error) => return Err(LoadError::Unreadable(error.to_string())),
        };
        serde_json::from_slice(&bytes).map_err(|error| LoadError::Damaged(error.to_string()))
    }

    /// Written through a temp file and a rename; private to the owner.
    pub fn save(&self, paths: &Paths) -> io::Result<()> {
        let mut json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        json.push(b'\n');
        fsutil::write_private(&paths.projects_file(), &json)
    }

    /// Make a project known. Returns true when it was not known yet; a new
    /// project starts with nothing approved.
    pub fn remember(&mut self, project: &Project) -> bool {
        if let Some(known) = self.projects.get_mut(&project.id) {
            // The checkout may have been moved or renamed since.
            known.name = project.name.clone();
            known.root = project.root.clone();
            return false;
        }
        self.projects.insert(
            project.id.clone(),
            StoredProject { name: project.name.clone(), root: project.root.clone(), approved: Vec::new() },
        );
        true
    }
}

/// How a project's requested entries relate to what was approved before.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diff {
    pub new: Vec<String>,
    pub removed: Vec<String>,
    pub unchanged: Vec<String>,
}

/// Compare by the entry as written, ignoring surrounding space. `new` and
/// `unchanged` keep the order of `requested`, without duplicates.
pub fn diff(approved: &[String], requested: &[String]) -> Diff {
    let approved: Vec<&str> = approved.iter().map(|entry| entry.trim()).collect();
    let mut wanted: Vec<&str> = Vec::new();
    for entry in requested.iter().map(|entry| entry.trim()) {
        if !wanted.contains(&entry) {
            wanted.push(entry);
        }
    }

    let mut result = Diff::default();
    for entry in &wanted {
        if approved.contains(entry) {
            result.unchanged.push(entry.to_string());
        } else {
            result.new.push(entry.to_string());
        }
    }
    for entry in &approved {
        if !wanted.contains(entry) && !result.removed.iter().any(|seen| seen == entry) {
            result.removed.push(entry.to_string());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn temp_paths() -> (tempfile::TempDir, Paths) {
        let dir = tempfile::Builder::new().prefix("sesam").tempdir_in("/tmp").unwrap();
        let paths = Paths::under(dir.path());
        (dir, paths)
    }

    fn project(id: &str, name: &str) -> Project {
        Project { id: id.to_string(), name: name.to_string(), root: PathBuf::from(format!("/code/{name}")) }
    }

    #[test]
    fn save_then_load_round_trips() {
        let (_dir, paths) = temp_paths();
        let mut store = Store::default();
        store.remember(&project("/code/bleep/.git", "bleep"));
        store.projects.get_mut("/code/bleep/.git").unwrap().approved =
            vec!["op://Private/A/token".to_string(), "op://Private/B".to_string()];

        store.save(&paths).unwrap();
        assert_eq!(Store::load(&paths), Ok(store));
    }

    #[test]
    fn remember_adds_once_with_nothing_approved() {
        let mut store = Store::default();
        let p = project("/code/bleep/.git", "bleep");

        assert!(store.remember(&p));
        assert_eq!(store.projects["/code/bleep/.git"].approved, Vec::<String>::new());
        assert_eq!(store.projects["/code/bleep/.git"].root, PathBuf::from("/code/bleep"));

        store.projects.get_mut("/code/bleep/.git").unwrap().approved = vec!["op://v/i/f".to_string()];
        assert!(!store.remember(&p));
        assert_eq!(store.projects["/code/bleep/.git"].approved, ["op://v/i/f"]);
    }

    #[test]
    fn diff_sorts_entries_into_three_groups() {
        let d = diff(&["a".into(), "b".into()], &["b".into(), " c ".into(), "c".into()]);
        assert_eq!(
            (d.new, d.removed, d.unchanged),
            (vec!["c".to_string()], vec!["a".to_string()], vec!["b".to_string()])
        );
    }

    #[test]
    fn only_a_missing_file_loads_as_empty() {
        let (_dir, paths) = temp_paths();
        assert_eq!(Store::load(&paths), Ok(Store::default()));

        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(paths.projects_file(), "{not json").unwrap();
        assert!(matches!(Store::load(&paths), Err(LoadError::Damaged(_))));

        fs::remove_file(paths.projects_file()).unwrap();
        fs::create_dir(paths.projects_file()).unwrap();
        assert!(matches!(Store::load(&paths), Err(LoadError::Unreadable(_))));
    }

    #[test]
    fn saved_file_is_private() {
        let (_dir, paths) = temp_paths();
        Store::default().save(&paths).unwrap();

        let file_mode = fs::metadata(paths.projects_file()).unwrap().permissions().mode() & 0o777;
        let dir_mode = fs::metadata(&paths.config_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);
        assert_eq!(dir_mode, 0o700);
    }
}
