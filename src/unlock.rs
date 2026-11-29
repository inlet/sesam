//! `sesam unlock`: the one moment the owner is asked. It shows what each
//! project wants, takes the owner's approval for anything new, reads the
//! approved entries through the real `op`, and hands the values to the
//! background process for a limited time.

use crate::client;
use crate::daemon::{self, MAX_UNLOCK};
use crate::fetch::{self, FetchError, Wanted};
use crate::log::{self, Event};
use crate::manifest::{self, MANIFEST_PATH, OLD_MANIFEST_PATH};
use crate::paths::Paths;
use crate::project::{self, Project};
use crate::protocol::{Request, Response};
use crate::reference::{same_name, Reference};
use crate::store::{self, LoadError, Store};
use crate::timefmt;
use std::path::PathBuf;
use std::time::Duration;

/// How unlock talks to the owner. The real one is the terminal; tests
/// answer from a script.
pub trait Console {
    fn is_terminal(&self) -> bool;
    fn say(&mut self, line: &str);
    /// Ask a yes-or-no question.
    fn ask(&mut self, question: &str) -> bool;
}

pub struct UnlockOpts {
    /// How long the unlock lasts; at most `daemon::MAX_UNLOCK`.
    pub duration: Duration,
    pub in_agent_session: bool,
    pub cwd: PathBuf,
    /// The sesam executable, to start the background process with.
    pub exe: PathBuf,
    /// The real `op`, when one was found.
    pub real_op: Option<PathBuf>,
}

/// Everything unlock shows comes partly from files an agent can write: the
/// manifests and the reasons in the log. A control character in them could
/// rewrite the very lines the owner reads before approving, so none reaches
/// the terminal.
pub(crate) struct Printable<'a>(pub(crate) &'a mut dyn Console);

/// The text with every control character replaced, so it can only show
/// itself, never move the cursor or clear a line. `sesam log` prints
/// through it too.
pub(crate) fn printable(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { char::REPLACEMENT_CHARACTER } else { c }).collect()
}

impl Console for Printable<'_> {
    fn is_terminal(&self) -> bool {
        self.0.is_terminal()
    }

    fn say(&mut self, line: &str) {
        self.0.say(&printable(line));
    }

    fn ask(&mut self, question: &str) -> bool {
        self.0.ask(&printable(question))
    }
}

/// The approvals file exists but cannot be used. Saving over it would lose
/// every approval in it, so the owner is told and it is left alone.
pub(crate) fn say_unloadable(console: &mut dyn Console, paths: &Paths, error: &LoadError) {
    console.say(&format!("sesam: {} {error}", paths.projects_file().display()));
    console.say(
        "It holds what you approved and is left as it is. Repair it, or move it aside to approve everything again.",
    );
}

/// Run the unlock conversation and return the exit code.
pub fn run(paths: &Paths, opts: &UnlockOpts, console: &mut dyn Console) -> i32 {
    let console: &mut dyn Console = &mut Printable(console);
    // An agent must never be able to bring up the 1Password dialog.
    if opts.in_agent_session {
        console.say("sesam: unlock must be run by the owner, outside an agent session.");
        return 64;
    }
    if !console.is_terminal() {
        console.say("sesam: unlock needs an interactive terminal.");
        return 64;
    }
    if opts.duration > MAX_UNLOCK {
        console.say("sesam: at most 12h.");
        return 64;
    }

    let mut store = match Store::load(paths) {
        Ok(store) => store,
        Err(error) => {
            say_unloadable(console, paths, &error);
            return 70;
        }
    };
    // Before reading, so that every line is read by at least one unlock
    // before it leaves the previous generation.
    log::rotate(paths);
    let events = log::read(paths);
    // The project here, and every project an agent asked from. Only Claude
    // Code's session hook tells sesam about a project before it asks.
    let mut asked_from: Vec<&str> = Vec::new();
    for event in &events {
        if let (true, Some(cwd)) = (event.event == "request", event.cwd.as_deref()) {
            if !asked_from.contains(&cwd) {
                asked_from.push(cwd);
            }
        }
    }
    let dirs = std::iter::once(opts.cwd.clone()).chain(asked_from.iter().map(std::path::PathBuf::from));
    for dir in dirs {
        let Some(found) = project::locate(&dir) else { continue };
        if store.projects.contains_key(&found.id) {
            continue;
        }
        let asks_for_something =
            project::checkouts(&found).iter().any(|checkout| manifest::file_in(checkout).is_some());
        if asks_for_something {
            store.remember(&found);
        }
    }

    let mut order: Vec<(String, String)> =
        store.projects.iter().map(|(id, stored)| (stored.name.clone(), id.clone())).collect();
    order.sort();
    let width = order.iter().map(|(name, _)| name.chars().count()).max().unwrap_or(0) + 2;

    let mut wanted: Vec<Wanted> = Vec::new();
    let mut newly_approved: Vec<(String, String)> = Vec::new();
    for (name, id) in &order {
        let Some(stored) = store.projects.get(id).cloned() else { continue };
        let label = format!("{name:<width$}");
        if !stored.root.is_dir() {
            console.say(&format!("{label}missing, skipped"));
            continue;
        }

        // What every checkout of the project asks for.
        let project = Project { id: id.clone(), name: name.clone(), root: stored.root.clone() };
        let mut requested: Vec<String> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        let mut a_manifest_is_broken = false;
        for checkout in project::checkouts(&project) {
            if manifest::is_in_old_place(&checkout) {
                warnings.push(format!(
                    "  ! {}: {OLD_MANIFEST_PATH} is the old place; move it to {MANIFEST_PATH}",
                    checkout.display()
                ));
            }
            match manifest::read(&checkout) {
                Ok(Some(manifest)) => {
                    for entry in manifest.secrets {
                        match Reference::parse_entry(&entry) {
                            Ok(_) => {
                                if !requested.contains(&entry) {
                                    requested.push(entry);
                                }
                            }
                            Err(why) => {
                                let warning = format!("  ! {entry}: {why}");
                                if !warnings.contains(&warning) {
                                    warnings.push(warning);
                                }
                            }
                        }
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    a_manifest_is_broken = true;
                    warnings.push(format!("  ! {}: {MANIFEST_PATH} {error}", checkout.display()));
                }
            }
        }

        let mut change = store::diff(&stored.approved, &requested);
        if a_manifest_is_broken {
            // A manifest that cannot be read is no reason to forget what
            // was approved.
            change.unchanged.append(&mut change.removed);
        }

        let count = change.unchanged.len() + change.new.len();
        let secrets = if count == 1 { "secret" } else { "secrets" };
        let mut changes: Vec<String> = Vec::new();
        if !change.new.is_empty() {
            changes.push(format!("{} new", change.new.len()));
        }
        if !change.removed.is_empty() {
            changes.push(format!("{} removed", change.removed.len()));
        }
        if changes.is_empty() {
            console.say(&format!("{label}{count} {secrets}, unchanged"));
        } else {
            console.say(&format!("{label}{count} {secrets}, {}:", changes.join(", ")));
        }
        for warning in &warnings {
            console.say(warning);
        }
        for entry in &change.new {
            let whole = Reference::parse_entry(entry).is_ok_and(|parsed| parsed.is_whole_item());
            console.say(&format!("  + {entry}{}", if whole { " (whole item)" } else { "" }));
            if let Some(reason) = latest_refused_reason(&events, name, entry) {
                console.say(&format!("    asked by an agent: \"{reason}\""));
            }
        }
        for entry in &change.removed {
            console.say(&format!("  - {entry} (no longer requested)"));
        }

        let mut approved = change.unchanged;
        if !change.new.is_empty() && console.ask("  Approve? [y/n]") {
            for entry in change.new {
                newly_approved.push((name.clone(), entry.clone()));
                approved.push(entry);
            }
        }
        let entries: Vec<Reference> = approved.iter().filter_map(|entry| Reference::parse_entry(entry).ok()).collect();
        if let Some(stored) = store.projects.get_mut(id) {
            stored.approved = approved;
        }
        if !entries.is_empty() {
            wanted.push(Wanted { project_id: id.clone(), project_name: name.clone(), entries });
        }
    }

    if let Err(error) = store.save(paths) {
        console.say(&format!("sesam: the approvals could not be saved: {error}"));
        return 70;
    }
    for (project, entry) in newly_approved {
        log::append(
            paths,
            &Event {
                time: log::now(),
                event: "approve".to_string(),
                project: Some(project),
                reference: Some(entry),
                ..Event::default()
            },
        );
    }

    if wanted.is_empty() {
        // Nothing is approved any more. Whatever an earlier unlock still
        // holds must go too: the owner has just taken it away.
        if !client::lock(paths) {
            console.say(
                "sesam: nothing to unlock, but the background process did not confirm the lock. \
                 It may hold values until the unlock ends; run `sesam lock`, or end the `sesam daemon` process.",
            );
            return 70;
        }
        console.say("Nothing to unlock.");
        return 0;
    }
    let Some(op) = &opts.real_op else {
        console.say("sesam: real op not found");
        return 70;
    };

    // This is where 1Password asks the owner, once.
    let fetched = match fetch::fetch(op, &wanted) {
        Ok(fetched) => fetched,
        Err(FetchError::NotAuthorized(text)) => {
            console.say(&format!("sesam: 1Password did not authorize: {text}"));
            return 69;
        }
    };

    if let Err(error) = daemon::spawn_detached(paths, &opts.exe) {
        console.say(&format!("sesam: the background process could not be started: {error}"));
        return 70;
    }
    let expires_at = log::now() + opts.duration.as_secs();
    let loaded = client::request(paths, &Request::Load { expires_at, projects: fetched.projects });
    if loaded != Ok(Response::Ok) {
        console.say("sesam: the values could not be handed to the background process.");
        return 70;
    }
    log::append(paths, &Event { time: log::now(), event: "unlock".to_string(), ..Event::default() });

    for problem in &fetched.problems {
        console.say(&format!("  ! {} could not be read: {}", problem.entry, problem.message));
    }
    console.say(&format!("Unlocked until {}", timefmt::clock(expires_at)));
    0
}

/// The reason an agent gave the last time a request with a reference that
/// falls under this new entry was refused in this project.
fn latest_refused_reason(events: &[Event], project: &str, entry: &str) -> Option<String> {
    let entry = Reference::parse_entry(entry).ok()?;
    let falls_under_entry = |reference: &str| {
        Reference::parse(reference).is_ok_and(|asked| {
            same_name(&asked.vault, &entry.vault)
                && same_name(&asked.item, &entry.item)
                && (entry.is_whole_item() || asked.key() == entry.key())
        })
    };
    events
        .iter()
        .rev()
        .filter(|event| event.event == "request" && event.project.as_deref() == Some(project))
        .filter(|event| event.outcome.as_deref() != Some("served"))
        .filter(|event| event.all_references().into_iter().any(falls_under_entry))
        .find_map(|event| event.reason.clone())
}
