//! `sesam forget`, run through the library with a scripted terminal.

mod support;

use sesam::log;
use sesam::protocol::{Request, Response};
use sesam::store::Store;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use support::{fixture, write_manifest, NoConfirmation, Sandbox, ScriptedConsole, APP_STORE_ENTRY, HOUR, TOKEN_REF};

fn opts(cwd: &Path, project: Option<&str>) -> sesam::forget::ForgetOpts {
    sesam::forget::ForgetOpts { in_agent_session: false, cwd: cwd.to_path_buf(), project: project.map(str::to_string) }
}

fn forget(sb: &Sandbox, cwd: &Path, project: Option<&str>, answers: &[bool]) -> (i32, ScriptedConsole) {
    let mut console = ScriptedConsole::answering(answers);
    let code = sesam::forget::run(&sb.paths(), &opts(cwd, project), &mut console);
    (code, console)
}

/// Make the project that `root` belongs to known, with these approvals.
fn approve(sb: &Sandbox, root: &Path, entries: &[&str]) {
    let paths = sb.paths();
    let mut store = Store::load(&paths).unwrap();
    let project = sesam::project::locate(root).expect("a project");
    store.remember(&project);
    store.projects.get_mut(&project.id).unwrap().approved = entries.iter().map(|entry| entry.to_string()).collect();
    store.save(&paths).unwrap();
}

fn approved(sb: &Sandbox, root: &Path) -> Vec<String> {
    Store::load(&sb.paths()).unwrap().projects.get(&sb.project_id(root)).map(|p| p.approved.clone()).unwrap_or_default()
}

fn served(sb: &Sandbox, project_id: &str) -> bool {
    let request = Request::Resolve { project: project_id.to_string(), refs: vec![TOKEN_REF.to_string()] };
    matches!(sb.request(&request), Ok(Response::Values { .. }))
}

#[test]
fn shows_the_approved_entries_and_forgets_them_when_the_owner_agrees() {
    let sb = Sandbox::new();
    let root = sb.git_project("bleep");
    approve(&sb, &root, &[TOKEN_REF, APP_STORE_ENTRY]);

    // Nothing is unlocked, which is no reason to refuse.
    let (code, console) = forget(&sb, &root, None, &[true]);

    assert_eq!(code, 0, "{}", console.text());
    assert_eq!(
        console.lines,
        [
            "bleep  2 approved secrets:",
            "  op://Private/Cloudflare API/token",
            "  op://Private/App Store Connect (whole item)",
            "Forget them? The next unlock asks for them again. [y/n]",
            "Forgotten.",
        ]
    );
    assert!(approved(&sb, &root).is_empty());
    // The project itself stays known.
    assert_eq!(Store::load(&sb.paths()).unwrap().projects[&sb.project_id(&root)].name, "bleep");
}

#[test]
fn changes_nothing_when_the_owner_says_no() {
    let sb = Sandbox::new();
    let root = sb.git_project("bleep");
    approve(&sb, &root, &[TOKEN_REF]);

    let (code, console) = forget(&sb, &root, None, &[false]);

    assert_eq!(code, 0);
    assert_eq!(console.lines.last().unwrap(), "Nothing was changed.");
    assert_eq!(approved(&sb, &root), [TOKEN_REF]);
    assert!(log::read(&sb.paths()).iter().all(|event| event.event != "forget"));
}

#[test]
fn refuses_in_an_agent_session_and_without_a_terminal() {
    let sb = Sandbox::new();
    let root = sb.git_project("bleep");
    approve(&sb, &root, &[TOKEN_REF]);

    let mut inside = opts(&root, None);
    inside.in_agent_session = true;
    let mut console = ScriptedConsole::answering(&[]);
    assert_eq!(sesam::forget::run(&sb.paths(), &inside, &mut console), 64);
    assert_eq!(console.lines, ["sesam: forget must be run by the owner, outside an agent session."]);

    let mut console = ScriptedConsole::answering(&[]);
    console.terminal = false;
    assert_eq!(sesam::forget::run(&sb.paths(), &opts(&root, None), &mut console), 64);
    assert_eq!(console.lines, ["sesam: forget needs an interactive terminal."]);

    assert_eq!(approved(&sb, &root), [TOKEN_REF]);
}

#[test]
fn says_so_when_nothing_is_approved() {
    let sb = Sandbox::new();
    let known = sb.git_project("bleep");
    approve(&sb, &known, &[]);
    let unknown = sb.git_project("blop");

    // No question is asked: the scripted terminal has no answers.
    let (code, console) = forget(&sb, &known, None, &[]);
    assert_eq!((code, console.lines), (0, vec!["Nothing is approved for bleep.".to_string()]));

    let (code, console) = forget(&sb, &unknown, None, &[]);
    assert_eq!((code, console.lines), (0, vec!["Nothing is approved for blop.".to_string()]));
    // Asking about a project does not make it known.
    assert!(!Store::load(&sb.paths()).unwrap().projects.contains_key(&sb.project_id(&unknown)));
}

#[test]
fn forgets_another_project_by_its_name() {
    let sb = Sandbox::new();
    let root = sb.git_project("bleep");
    approve(&sb, &root, &[TOKEN_REF]);

    let (code, console) = forget(&sb, &sb.home, Some("bleep"), &[true]);

    assert_eq!(code, 0, "{}", console.text());
    assert!(approved(&sb, &root).is_empty());
}

#[test]
fn needs_a_project_it_can_tell_apart() {
    let sb = Sandbox::new();
    let first = sb.git_project("bleep");
    let second = sb.git_project("other/bleep");
    approve(&sb, &first, &[TOKEN_REF]);
    approve(&sb, &second, &[TOKEN_REF]);

    let (code, console) = forget(&sb, &sb.home, None, &[]);
    assert_eq!(code, 64);
    assert_eq!(console.lines, ["sesam: no project here. Name one with --project <name>."]);

    let (code, console) = forget(&sb, &sb.home, Some("nope"), &[]);
    assert_eq!(code, 64);
    assert_eq!(console.lines, ["sesam: no project named 'nope' is known."]);

    let (code, console) = forget(&sb, &sb.home, Some("bleep"), &[]);
    assert_eq!(code, 64);
    assert_eq!(
        console.lines,
        ["sesam: more than one project is named 'bleep'. Run sesam forget inside the one you mean."]
    );

    assert_eq!(approved(&sb, &first), [TOKEN_REF]);
    assert_eq!(approved(&sb, &second), [TOKEN_REF]);
}

#[test]
fn the_background_process_lets_go_of_this_project_only() {
    let sb = Sandbox::new();
    let root = sb.git_project("bleep");
    let other = sb.git_project("blop");
    approve(&sb, &root, &[TOKEN_REF]);
    let (id, other_id) = (sb.project_id(&root), sb.project_id(&other));
    let mut loaded = fixture(&id);
    loaded.extend(fixture(&other_id));
    sb.load(HOUR, loaded);

    let (code, console) = forget(&sb, &root, None, &[true]);

    assert_eq!(code, 0, "{}", console.text());
    assert!(!served(&sb, &id));
    assert!(served(&sb, &other_id));
}

#[test]
fn a_background_process_that_does_not_let_go_is_reported() {
    let sb = Sandbox::new();
    let root = sb.git_project("bleep");
    approve(&sb, &root, &[TOKEN_REF]);
    // A background process that answers a status request but not a
    // forget, as one started by an older sesam would.
    std::fs::create_dir_all(&sb.paths().state_dir).unwrap();
    let listener = UnixListener::bind(sb.paths().socket()).unwrap();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            if serde_json::from_str::<Request>(&line).is_ok_and(|request| request == Request::Status) {
                let status = Response::Status { expires_at: log::now() + 3600, pid: 1, projects: vec![] };
                let mut reply = serde_json::to_vec(&status).unwrap();
                reply.push(b'\n');
                let _ = stream.write_all(&reply);
            }
        }
    });

    let (code, console) = forget(&sb, &root, None, &[true]);

    assert_eq!(code, 70);
    assert_eq!(
        console.lines.last().unwrap(),
        "sesam: the background process did not let go of bleep's values. Nothing was changed; `sesam lock` wipes everything."
    );
    assert_eq!(approved(&sb, &root), [TOKEN_REF]);
}

#[test]
fn a_background_process_that_does_not_answer_is_reported() {
    let sb = Sandbox::new();
    let root = sb.git_project("bleep");
    approve(&sb, &root, &[TOKEN_REF]);

    // It may still hold the values, and serve them once it answers again.
    for how in NoConfirmation::ALL {
        sb.background_process_without_confirmation(how);
        let (code, console) = forget(&sb, &root, None, &[true]);
        assert_eq!(code, 70, "{how:?}");
        assert_eq!(
            console.lines.last().unwrap(),
            "sesam: the background process did not let go of bleep's values. Nothing was changed; `sesam lock` wipes everything.",
            "{how:?}"
        );
        assert_eq!(approved(&sb, &root), [TOKEN_REF], "{how:?}");
    }

    // A socket that nobody listens on any more, as a crash leaves it:
    // nothing is held, so the approvals go.
    sb.stale_socket();
    let (code, console) = forget(&sb, &root, None, &[true]);
    assert_eq!(code, 0, "{}", console.text());
    assert_eq!(console.lines.last().unwrap(), "Forgotten.");
    assert!(approved(&sb, &root).is_empty());
}

#[test]
fn logs_what_was_forgotten() {
    let sb = Sandbox::new();
    let root = sb.git_project("bleep");
    approve(&sb, &root, &[TOKEN_REF]);

    forget(&sb, &root, None, &[true]);

    let events = log::read(&sb.paths());
    let forgotten: Vec<_> = events.iter().filter(|event| event.event == "forget").collect();
    assert_eq!(forgotten.len(), 1);
    assert_eq!(forgotten[0].project.as_deref(), Some("bleep"));
}

#[test]
fn the_next_unlock_asks_for_them_again() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = sb.git_project("bleep");
    write_manifest(&root, &[TOKEN_REF, APP_STORE_ENTRY]);
    let unlock = |answers: &[bool]| {
        let mut console = ScriptedConsole::answering(answers);
        sesam::unlock::run(&sb.paths(), &sb.unlock_opts(&root, HOUR), &mut console);
        console
    };
    unlock(&[true]);

    forget(&sb, &root, None, &[true]);

    let again = unlock(&[false]);
    assert!(again.lines.contains(&"bleep  2 secrets, 2 new:".to_string()), "{}", again.text());
    assert_eq!(again.questions, ["  Approve? [y/n]"]);
}

#[test]
fn control_characters_in_an_entry_never_reach_the_terminal() {
    let sb = Sandbox::new();
    let root = sb.git_project("bleep");
    approve(&sb, &root, &["op://Private/x\u{1b}[2J/token"]);

    let (_, console) = forget(&sb, &root, None, &[false]);

    assert!(console.lines.contains(&"  op://Private/x\u{fffd}[2J/token".to_string()), "{}", console.text());
}

/// A terminal whose owner, while the question is open, starts a session
/// in another project, which makes that project known.
struct MeanwhileConsole {
    inner: ScriptedConsole,
    paths: sesam::paths::Paths,
    meanwhile: PathBuf,
}

impl sesam::unlock::Console for MeanwhileConsole {
    fn is_terminal(&self) -> bool {
        true
    }

    fn say(&mut self, line: &str) {
        self.inner.say(line);
    }

    fn ask(&mut self, question: &str) -> bool {
        let mut store = Store::load(&self.paths).unwrap();
        store.remember(&sesam::project::locate(&self.meanwhile).unwrap());
        store.save(&self.paths).unwrap();
        self.inner.ask(question)
    }
}

#[test]
fn a_project_remembered_while_the_question_is_open_is_kept() {
    let sb = Sandbox::new();
    let root = sb.git_project("bleep");
    approve(&sb, &root, &[TOKEN_REF]);
    let meanwhile = sb.git_project("blop");

    let mut console = MeanwhileConsole {
        inner: ScriptedConsole::answering(&[true]),
        paths: sb.paths(),
        meanwhile: meanwhile.clone(),
    };
    assert_eq!(sesam::forget::run(&sb.paths(), &opts(&root, None), &mut console), 0);

    assert!(approved(&sb, &root).is_empty());
    assert!(Store::load(&sb.paths()).unwrap().projects.contains_key(&sb.project_id(&meanwhile)));
}

#[test]
fn approvals_that_cannot_be_saved_are_reported() {
    let sb = Sandbox::new();
    let root = sb.git_project("bleep");
    approve(&sb, &root, &[TOKEN_REF]);
    // A directory where this process writes its temp file for the store.
    let temp = sb.paths().config_dir.join(format!(".projects.json.{}.tmp", std::process::id()));
    std::fs::create_dir(&temp).unwrap();

    let (code, console) = forget(&sb, &root, None, &[true]);

    assert_eq!(code, 70);
    let last = console.lines.last().unwrap();
    assert!(
        last.starts_with("sesam: bleep's values are no longer in memory, but the approvals could not be saved: "),
        "{last}"
    );
    assert!(log::read(&sb.paths()).iter().all(|event| event.event != "forget"));
}

/// Leave out the first closing brace of the approvals file, as a hand edit
/// that was not finished would. Returns what the file holds then.
fn damage(sb: &Sandbox) -> String {
    let file = sb.paths().projects_file();
    let damaged = std::fs::read_to_string(&file).unwrap().replacen('}', "", 1);
    std::fs::write(&file, &damaged).unwrap();
    damaged
}

#[test]
fn a_damaged_approvals_file_is_left_as_it_is() {
    let sb = Sandbox::new();
    let root = sb.git_project("bleep");
    approve(&sb, &root, &[TOKEN_REF]);
    let id = sb.project_id(&root);
    sb.load(HOUR, fixture(&id));
    let damaged = damage(&sb);

    let (code, console) = forget(&sb, &root, None, &[]);

    assert_eq!(code, 70, "{}", console.text());
    let file = sb.paths().projects_file();
    assert_eq!(console.lines.len(), 3, "{}", console.text());
    let damaged_line = format!("sesam: {} is damaged: ", file.display());
    assert!(console.lines[0].starts_with(&damaged_line), "{}", console.text());
    // The owner may have wanted the values gone now.
    assert_eq!(console.lines[2], "Nothing was forgotten; `sesam lock` wipes everything.");
    assert!(served(&sb, &id));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), damaged);
}

/// A terminal whose approvals file is damaged while the question is open.
struct DamagingConsole<'a> {
    inner: ScriptedConsole,
    sandbox: &'a Sandbox,
    damaged: Option<String>,
}

impl sesam::unlock::Console for DamagingConsole<'_> {
    fn is_terminal(&self) -> bool {
        true
    }

    fn say(&mut self, line: &str) {
        self.inner.say(line);
    }

    fn ask(&mut self, question: &str) -> bool {
        self.damaged = Some(damage(self.sandbox));
        self.inner.ask(question)
    }
}

#[test]
fn approvals_damaged_while_the_question_is_open_are_left_as_they_are() {
    let sb = Sandbox::new();
    let root = sb.git_project("bleep");
    approve(&sb, &root, &[TOKEN_REF]);

    let mut console = DamagingConsole { inner: ScriptedConsole::answering(&[true]), sandbox: &sb, damaged: None };
    let code = sesam::forget::run(&sb.paths(), &opts(&root, None), &mut console);

    assert_eq!(code, 70, "{}", console.inner.text());
    let last = console.inner.lines.last().unwrap();
    assert!(
        last.starts_with("sesam: bleep's values are no longer in memory, but the approvals could not be saved: "),
        "{last}"
    );
    let file = sb.paths().projects_file();
    assert_eq!(std::fs::read_to_string(file).unwrap(), console.damaged.unwrap());
    assert!(log::read(&sb.paths()).iter().all(|event| event.event != "forget"));
}
