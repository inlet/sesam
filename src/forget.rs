//! `sesam forget`: take back what the owner approved for one project. Its
//! values leave the background process at once, the other projects stay
//! unlocked, and the next `sesam unlock` asks for its entries again.

use crate::client::{self, Reply};
use crate::install::refuse_who;
use crate::log::{self, Event};
use crate::paths::Paths;
use crate::project;
use crate::protocol::{Request, Response};
use crate::reference::Reference;
use crate::store::Store;
use crate::unlock::{say_unloadable, Console, Printable};
use std::path::PathBuf;

pub struct ForgetOpts {
    pub in_agent_session: bool,
    pub cwd: PathBuf,
    /// A project named by the owner, in place of the one in `cwd`.
    pub project: Option<String>,
}

/// Run the forget conversation and return the exit code.
pub fn run(paths: &Paths, opts: &ForgetOpts, console: &mut dyn Console) -> i32 {
    // The approved entries come from manifests, which an agent can write.
    let console: &mut dyn Console = &mut Printable(console);
    // An agent could otherwise face the owner with every entry anew.
    if let Some(code) = refuse_who(console, "forget", opts.in_agent_session) {
        return code;
    }

    let store = match Store::load(paths) {
        Ok(store) => store,
        Err(error) => {
            say_unloadable(console, paths, &error);
            console.say("Nothing was forgotten; `sesam lock` wipes everything.");
            return 70;
        }
    };
    let (id, name) = match &opts.project {
        Some(wanted) => {
            let mut named = store.projects.iter().filter(|(_, stored)| &stored.name == wanted);
            match (named.next(), named.next()) {
                (Some((id, stored)), None) => (id.clone(), stored.name.clone()),
                (None, _) => {
                    console.say(&format!("sesam: no project named '{wanted}' is known."));
                    return 64;
                }
                (Some(_), Some(_)) => {
                    console.say(&format!(
                        "sesam: more than one project is named '{wanted}'. Run sesam forget inside the one you mean."
                    ));
                    return 64;
                }
            }
        }
        None => match project::locate(&opts.cwd) {
            Some(here) => (here.id, here.name),
            None => {
                console.say("sesam: no project here. Name one with --project <name>.");
                return 64;
            }
        },
    };

    let approved = store.projects.get(&id).map(|stored| stored.approved.clone()).unwrap_or_default();
    if approved.is_empty() {
        console.say(&format!("Nothing is approved for {name}."));
        return 0;
    }
    let secrets = if approved.len() == 1 { "secret" } else { "secrets" };
    console.say(&format!("{name}  {} approved {secrets}:", approved.len()));
    for entry in &approved {
        let whole = Reference::parse_entry(entry).is_ok_and(|parsed| parsed.is_whole_item());
        console.say(&format!("  {entry}{}", if whole { " (whole item)" } else { "" }));
    }
    if !console.ask("Forget them? The next unlock asks for them again. [y/n]") {
        console.say("Nothing was changed.");
        return 0;
    }

    // The values in memory first: until they are gone, nothing is changed.
    // They are gone when the background process lets go of them, or when
    // none runs. One that does not answer (one started by an older sesam
    // hangs up on a Forget), or answers something else, may still hold them.
    let reply = client::ask(paths, &Request::Forget { project: id.clone() });
    if !matches!(reply, Reply::Answer(Response::Ok) | Reply::NothingRuns) {
        console.say(&format!(
            "sesam: the background process did not let go of {name}'s values. Nothing was changed; `sesam lock` wipes everything."
        ));
        return 70;
    }

    // Read again: a session start may have made a project known while the
    // question was open.
    let saved = match Store::load(paths) {
        Ok(mut store) => {
            if let Some(stored) = store.projects.get_mut(&id) {
                stored.approved.clear();
            }
            store.save(paths).map_err(|error| error.to_string())
        }
        Err(error) => Err(format!("{} {error}", paths.projects_file().display())),
    };
    if let Err(error) = saved {
        console.say(&format!(
            "sesam: {name}'s values are no longer in memory, but the approvals could not be saved: {error}"
        ));
        return 70;
    }
    let event = Event { time: log::now(), event: "forget".to_string(), project: Some(name), ..Event::default() };
    log::append(paths, &event);
    console.say("Forgotten.");
    0
}
