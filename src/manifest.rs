//! The per-project manifest: which secrets a project asks for.

use std::fmt;
use std::path::{Path, PathBuf};

/// Where a checkout lists the secrets it asks for, relative to its top.
/// `.agents/` is the folder coding agents share.
pub const MANIFEST_PATH: &str = ".agents/vault.json";

/// The earlier place, still read while a checkout has no manifest in the
/// current one.
pub const OLD_MANIFEST_PATH: &str = ".claude/vault.json";

/// The manifest file of a checkout, if it has one.
pub fn file_in(checkout: &Path) -> Option<PathBuf> {
    [MANIFEST_PATH, OLD_MANIFEST_PATH].iter().map(|place| checkout.join(place)).find(|file| file.is_file())
}

/// True when the manifest of this checkout is in the earlier place.
pub fn is_in_old_place(checkout: &Path) -> bool {
    file_in(checkout).is_some_and(|file| file.ends_with(OLD_MANIFEST_PATH))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// Entries as written, without surrounding space.
    pub secrets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    Unreadable(String),
    Invalid(String),
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ManifestError::Unreadable(why) => write!(f, "cannot be read: {why}"),
            ManifestError::Invalid(why) => write!(f, "is not a valid manifest: {why}"),
        }
    }
}

/// Read the manifest of a checkout. `Ok(None)` when there is no file.
pub fn read(checkout: &Path) -> Result<Option<Manifest>, ManifestError> {
    let Some(file) = file_in(checkout) else {
        return Ok(None);
    };
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(ManifestError::Unreadable(error.to_string())),
    };
    let json: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| ManifestError::Invalid(error.to_string()))?;
    let Some(list) = json.get("secrets").and_then(|secrets| secrets.as_array()) else {
        return Err(ManifestError::Invalid("it needs a \"secrets\" list".to_string()));
    };

    let mut secrets = Vec::new();
    for entry in list {
        let Some(entry) = entry.as_str() else {
            return Err(ManifestError::Invalid("every entry in \"secrets\" must be text".to_string()));
        };
        let entry = entry.trim();
        if !entry.is_empty() {
            secrets.push(entry.to_string());
        }
    }
    Ok(Some(Manifest { secrets }))
}
