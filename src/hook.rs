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

const NO_MANIFEST: &str = "sesam: this project has no .agents/vault.json, so `op` calls fail at once here. \
                           Inside Claude Code `op` never opens 1Password.";

const HOW_TO: [&str; 6] = [
    "Inside Claude Code, `op read`, `op run`, `op inject` and `op item get --format json` are answered by sesam, never by 1Password.",
    "Say why in front of a command that needs secrets: SESAM_REASON=\"...\" <command>",
    "Run `sesam check` before a script that needs secrets; exit 0 means they are available.",
    "A refused call fails at once with `sesam: <word>:`. locked, expired: the owner must run `sesam unlock`. not_approved: add the entry to .agents/vault.json; the owner approves it at the next `sesam unlock`. not_found: the approved item has no such field. no_reason: set SESAM_REASON. no_manifest: this project asks for nothing. sandboxed: ask to run the command outside the sandbox. unsupported: only the four commands above are answered.",
    "Never wait or retry after a refusal. Continue with work that needs no secrets and say so in your report.",
    "A program you start outside this session's shell, such as in another terminal with `hc run`, does not carry Claude Code's mark, and its `op` calls would open 1Password and wait for the owner. Start it as: env SESAM_AGENT=1 SESAM_REASON=\"...\" <command>",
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
    let own = project::checkout_top(&input.cwd).filter(|top| manifest::file_in(top).is_some());
    let requested = match manifest::read(&own.unwrap_or_else(|| project.root.clone())) {
        Ok(None) => return NO_MANIFEST.to_string(),
        Ok(Some(manifest)) => Ok(manifest.secrets),
        Err(error) => Err(error),
    };

    // A project the owner has not seen yet is offered at the next unlock.
    // A damaged file is never saved over; `sesam unlock` tells the owner.
    let store = match Store::load(paths) {
        Ok(mut store) => {
            if !store.projects.contains_key(&project.id) {
                store.remember(&project);
                let _ = store.save(paths);
            }
            store
        }
        Err(_) => Store::default(),
    };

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
    // What the owner approved is what can be used. What the manifest asks
    // for beyond that waits for the next unlock.
    let shown = |entries: &[String]| -> String {
        let marked: Vec<String> = entries
            .iter()
            .map(|entry| match Reference::parse_entry(entry) {
                Ok(parsed) if parsed.is_whole_item() => format!("{entry} (whole item)"),
                _ => entry.clone(),
            })
            .collect();
        marked.join(", ")
    };
    let approved = store.projects.get(&project.id).map(|known| known.approved.clone()).unwrap_or_default();
    let mut lines = vec![state];
    lines.push(if approved.is_empty() {
        "Approved: nothing yet".to_string()
    } else {
        format!("Approved: {}", shown(&approved))
    });
    match requested {
        Ok(entries) => {
            let waiting: Vec<String> = entries.into_iter().filter(|entry| !approved.contains(entry)).collect();
            if !waiting.is_empty() {
                lines.push(format!("Asked in {MANIFEST_PATH} but not approved yet: {}", shown(&waiting)));
            }
        }
        Err(ManifestError::Unreadable(why) | ManifestError::Invalid(why)) => {
            lines.push(format!("{MANIFEST_PATH} could not be read: {why}"));
        }
    }

    lines.extend(HOW_TO.iter().map(|line| line.to_string()));
    // The name and the entries come from a directory and manifests that an
    // agent can write, and Claude Code shows this text to the owner. Line
    // by line, so a line break in an entry cannot start a line of its own.
    let lines: Vec<String> = lines.iter().map(|line| crate::unlock::printable(line)).collect();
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
