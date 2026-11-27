//! The Claude Code `SessionStart` hook. It tells a starting session what it
//! can use and how, hands the session id to later commands for the log, and
//! remembers a project the owner has not seen yet. It must never get in the
//! way of a session: whatever goes wrong, it stays quiet.

use crate::client;
use crate::log;
use crate::manifest::{self, ManifestError, MANIFEST_PATH};
use crate::paths::Paths;
use crate::project;
use crate::protocol::{Code, Request, Response};
use crate::reference::Reference;
use crate::store::Store;
use crate::timefmt;
use serde::Deserialize;
use std::io::Write;
use std::path::{Path, PathBuf};

const NO_MANIFEST: &str = "sesam: this project has no .claude/vault.json, so `op` calls fail at once here. \
                           Inside Claude Code `op` never opens 1Password.";

const HOW_TO: [&str; 4] = [
    "Inside Claude Code, `op read`, `op run`, `op inject` and `op item get --format json` are answered by sesam, never by 1Password.",
    "Say why in front of a command that needs secrets: SESAM_REASON=\"...\" <command>",
    "Run `sesam check` before a script that needs secrets; exit 0 means they are available.",
    "If a call is refused (locked, expired, not_approved): do not wait or retry. Continue with work that needs no secrets and say so in your report. New secrets go in .claude/vault.json; the owner approves them at the next `sesam unlock`.",
];

/// The part of the hook's input that is used.
#[derive(Deserialize)]
struct Input {
    #[serde(default)]
    session_id: Option<String>,
    cwd: PathBuf,
}

/// What to add to the session's context, given the hook's JSON input.
/// `env_file` is Claude Code's `CLAUDE_ENV_FILE`: shell code that runs
/// before each later Bash command of the session.
pub fn session_start(paths: &Paths, input: &str, env_file: Option<&Path>) -> String {
    let Ok(input) = serde_json::from_str::<Input>(input) else {
        return String::new();
    };
    if let (Some(file), Some(session)) = (env_file, input.session_id.as_deref()) {
        export_session(file, session);
    }

    let Some(project) = project::locate(&input.cwd) else {
        return NO_MANIFEST.to_string();
    };
    // This checkout's own manifest when it has one, otherwise the one in
    // the project's main checkout.
    let own = project::checkout_top(&input.cwd).filter(|top| top.join(MANIFEST_PATH).is_file());
    let requested = match manifest::read(&own.unwrap_or_else(|| project.root.clone())) {
        Ok(None) => return NO_MANIFEST.to_string(),
        Ok(Some(manifest)) => Ok(manifest.secrets),
        Err(error) => Err(error),
    };

    // A project the owner has not seen yet is offered at the next unlock.
    let mut store = Store::load(paths);
    if !store.projects.contains_key(&project.id) {
        store.remember(&project);
        let _ = store.save(paths);
    }

    let name = &project.name;
    let state = match client::request(paths, &Request::Status) {
        Ok(Response::Status { expires_at, projects, .. }) => {
            if expires_at <= log::now() {
                format!("sesam: the unlock for {name} EXPIRED.")
            } else if projects.iter().any(|loaded| loaded.id == project.id && loaded.entries > 0) {
                format!("sesam: secrets for {name} are UNLOCKED until {}.", timefmt::clock(expires_at))
            } else {
                format!("sesam: nothing is approved for {name} yet.")
            }
        }
        Err(Code::Expired) => format!("sesam: the unlock for {name} EXPIRED."),
        _ => format!("sesam: secrets for {name} are LOCKED."),
    };
    let asked = match requested {
        Ok(entries) => {
            let shown: Vec<String> = entries
                .iter()
                .map(|entry| match Reference::parse_entry(entry) {
                    Ok(parsed) if parsed.is_whole_item() => format!("{entry} (whole item)"),
                    _ => entry.clone(),
                })
                .collect();
            format!("Requested in {MANIFEST_PATH}: {}", shown.join(", "))
        }
        Err(ManifestError::Unreadable(why) | ManifestError::Invalid(why)) => {
            format!("{MANIFEST_PATH} could not be read: {why}")
        }
    };

    let mut lines = vec![state, asked];
    lines.extend(HOW_TO.iter().map(|line| line.to_string()));
    lines.join("\n")
}

/// Let later commands of this session know its id, for the log. The file
/// is shell code, so only an id that cannot be anything but an id is
/// written. Nothing secret ever goes here: it is a plain file on disk.
fn export_session(file: &Path, session: &str) {
    let plain = !session.is_empty() && session.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !plain {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().append(true).create(true).open(file) {
        let _ = writeln!(file, "export SESAM_SESSION='{session}'");
    }
}
