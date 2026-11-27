//! The per-project manifest: which secrets a project asks for.

use std::fmt;
use std::path::Path;

/// Relative to the root of a checkout.
pub const MANIFEST_PATH: &str = ".claude/vault.json";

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
    let text = match std::fs::read_to_string(checkout.join(MANIFEST_PATH)) {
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
