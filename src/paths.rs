//! Where sesam keeps its files.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// Holds the approved entries per project. No values.
    pub config_dir: PathBuf,
    /// Holds the socket, the unlock state and the log. No values.
    pub state_dir: PathBuf,
}

impl Paths {
    /// From the environment: `SESAM_HOME` when set, otherwise the usual
    /// per-user config and state directories under `HOME`.
    pub fn from_env() -> Paths {
        Paths::resolve(std::env::var_os("SESAM_HOME"), std::env::var_os("HOME"))
    }

    pub fn resolve(sesam_home: Option<OsString>, home: Option<OsString>) -> Paths {
        if let Some(dir) = sesam_home.filter(|dir| !dir.is_empty()) {
            return Paths::under(Path::new(&dir));
        }
        let home = home.map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
        Paths {
            config_dir: home.join(".config/sesam"),
            state_dir: home.join(".local/state/sesam"),
        }
    }

    /// Both directories below one directory: `<dir>/config` and `<dir>/state`.
    pub fn under(dir: &Path) -> Paths {
        Paths { config_dir: dir.join("config"), state_dir: dir.join("state") }
    }

    pub fn projects_file(&self) -> PathBuf {
        self.config_dir.join("projects.json")
    }

    pub fn socket(&self) -> PathBuf {
        self.state_dir.join("daemon.sock")
    }

    pub fn state_file(&self) -> PathBuf {
        self.state_dir.join("state.json")
    }

    pub fn log_file(&self) -> PathBuf {
        self.state_dir.join("log.jsonl")
    }

    /// The log before the last rotation.
    pub fn old_log_file(&self) -> PathBuf {
        self.state_dir.join("log.1.jsonl")
    }

    /// Held while the log is rotated.
    pub fn log_lock_file(&self) -> PathBuf {
        self.state_dir.join("log.lock")
    }
}
