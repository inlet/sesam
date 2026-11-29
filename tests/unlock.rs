//! `sesam unlock`, run through the library with a scripted terminal, the
//! stand-in for `op`, and a real background process.

mod support;

use sesam::log::{self, Event};
use sesam::protocol::{Request, Response};
use sesam::store::Store;
use std::path::{Path, PathBuf};
use std::time::Duration;
use support::{write_manifest, NoConfirmation, Sandbox, ScriptedConsole, APP_STORE_ENTRY, HOUR, TOKEN_REF};

const ZONE_REF: &str = "op://Private/Cloudflare API/Zone/id";

fn unlock_for(sb: &Sandbox, cwd: &Path, duration: Duration, answers: &[bool]) -> (i32, ScriptedConsole) {
    let mut console = ScriptedConsole::answering(answers);
    let code = sesam::unlock::run(&sb.paths(), &sb.unlock_opts(cwd, duration), &mut console);
    (code, console)
}

fn unlock(sb: &Sandbox, cwd: &Path, answers: &[bool]) -> (i32, ScriptedConsole) {
    unlock_for(sb, cwd, HOUR, answers)
}

/// A project named `name` asking for a token and a whole item.
fn project(sb: &Sandbox, name: &str) -> PathBuf {
    let root = sb.git_project(name);
    write_manifest(&root, &[TOKEN_REF, APP_STORE_ENTRY]);
    root
}

fn approved(sb: &Sandbox, root: &Path) -> Vec<String> {
    Store::load(&sb.paths()).unwrap().projects.get(&sb.project_id(root)).map(|p| p.approved.clone()).unwrap_or_default()
}

fn served(sb: &Sandbox, root: &Path, reference: &str) -> bool {
    let request = Request::Resolve { project: sb.project_id(root), refs: vec![reference.to_string()] };
    matches!(sb.request(&request), Ok(Response::Values { .. }))
}

fn status(sb: &Sandbox) -> (u64, u32) {
    match sb.request(&Request::Status) {
        Ok(Response::Status { expires_at, pid, .. }) => (expires_at, pid),
        other => panic!("no status: {other:?}"),
    }
}

fn is_unlocked_line(line: &str) -> bool {
    let Some(time) = line.strip_prefix("Unlocked until ") else { return false };
    time.len() == 5 && time.as_bytes()[2] == b':'
}

#[test]
fn refuses_in_agent_session_and_without_terminal_before_touching_op() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = project(&sb, "bleep");

    let mut inside = sb.unlock_opts(&root, HOUR);
    inside.in_agent_session = true;
    let mut console = ScriptedConsole::answering(&[]);
    assert_eq!(sesam::unlock::run(&sb.paths(), &inside, &mut console), 64);
    assert_eq!(console.lines, ["sesam: unlock must be run by the owner, outside an agent session."]);

    let mut console = ScriptedConsole::answering(&[]);
    console.terminal = false;
    assert_eq!(sesam::unlock::run(&sb.paths(), &sb.unlock_opts(&root, HOUR), &mut console), 64);
    assert_eq!(console.lines, ["sesam: unlock needs an interactive terminal."]);

    assert!(sb.stub_calls().is_empty());
    assert!(approved(&sb, &root).is_empty());
}

#[test]
fn refuses_more_than_twelve_hours() {
    let sb = Sandbox::new();
    let root = project(&sb, "bleep");

    let (code, console) = unlock_for(&sb, &root, Duration::from_secs(12 * 3600 + 1), &[]);
    assert_eq!(code, 64);
    assert_eq!(console.lines, ["sesam: at most 12h."]);
    assert!(sb.stub_calls().is_empty());

    sb.stub_usual_items();
    let (code, _) = unlock_for(&sb, &root, Duration::from_secs(12 * 3600), &[true]);
    assert_eq!(code, 0);
}

#[test]
fn first_unlock_in_a_project_asks_and_then_serves() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = project(&sb, "bleep");

    let (code, console) = unlock(&sb, &root, &[true]);

    assert_eq!(code, 0, "{}", console.text());
    assert_eq!(
        console.lines[..4],
        [
            "bleep  2 secrets, 2 new:",
            "  + op://Private/Cloudflare API/token",
            "  + op://Private/App Store Connect (whole item)",
            "  Approve? [y/n]",
        ]
    );
    assert!(is_unlocked_line(console.lines.last().unwrap()), "{}", console.text());
    assert_eq!(console.lines.len(), 5, "{}", console.text());

    assert_eq!(approved(&sb, &root), [TOKEN_REF, APP_STORE_ENTRY]);
    assert!(served(&sb, &root, TOKEN_REF));
    assert!(served(&sb, &root, "op://Private/App Store Connect/AuthKey_ABC.p8"));
    assert!(!served(&sb, &root, ZONE_REF));

    let events = log::read(&sb.paths());
    assert_eq!(events.iter().filter(|e| e.event == "approve").count(), 2);
    assert_eq!(events.iter().filter(|e| e.event == "unlock").count(), 1);
    assert!(events.iter().filter(|e| e.event == "approve").all(|e| e.project.as_deref() == Some("bleep")));
}

#[test]
fn answering_no_keeps_new_entries_out() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = project(&sb, "bleep");

    let (code, console) = unlock(&sb, &root, &[false]);

    assert_eq!(code, 0);
    assert_eq!(console.lines.last().unwrap(), "Nothing to unlock.");
    assert!(approved(&sb, &root).is_empty());
    assert!(sb.stub_calls().is_empty(), "op was run although nothing is approved");
}

#[test]
fn unchanged_project_is_not_asked() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = project(&sb, "bleep");
    unlock(&sb, &root, &[true]);

    // From another directory: the project is known by now.
    let (code, console) = unlock(&sb, &sb.home, &[]);

    assert_eq!(code, 0, "{}", console.text());
    assert_eq!(console.lines[0], "bleep  2 secrets, unchanged");
    assert!(console.questions.is_empty());
    assert!(is_unlocked_line(&console.lines[1]));
    assert!(served(&sb, &root, TOKEN_REF));
}

#[test]
fn entry_added_in_a_worktree_is_offered() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = project(&sb, "bleep");
    unlock(&sb, &root, &[true]);
    let worktree = sb.worktree(&root, "feature");
    write_manifest(&worktree, &[TOKEN_REF, APP_STORE_ENTRY, ZONE_REF]);

    let (code, console) = unlock(&sb, &sb.home, &[true]);

    assert_eq!(code, 0, "{}", console.text());
    assert_eq!(
        console.lines[..3],
        ["bleep  3 secrets, 1 new:", "  + op://Private/Cloudflare API/Zone/id", "  Approve? [y/n]"]
    );
    assert_eq!(approved(&sb, &root), [TOKEN_REF, APP_STORE_ENTRY, ZONE_REF]);
    assert!(served(&sb, &worktree, ZONE_REF));
}

#[test]
fn removed_entry_is_dropped_and_shown() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = project(&sb, "bleep");
    unlock(&sb, &root, &[true]);
    write_manifest(&root, &[TOKEN_REF]);

    let (code, console) = unlock(&sb, &root, &[]);

    assert_eq!(code, 0, "{}", console.text());
    assert_eq!(
        console.lines[..2],
        ["bleep  1 secret, 1 removed:", "  - op://Private/App Store Connect (no longer requested)"]
    );
    assert!(console.questions.is_empty());
    assert_eq!(approved(&sb, &root), [TOKEN_REF]);
    assert!(served(&sb, &root, TOKEN_REF));
    assert!(!served(&sb, &root, "op://Private/App Store Connect/username"));
}

#[test]
fn refused_request_reason_is_shown_with_the_new_entry() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = project(&sb, "bleep");
    let refusal = |time: u64, reference: &str, reason: &str, project: &str| Event {
        time,
        event: "request".to_string(),
        project: Some(project.to_string()),
        reference: Some(reference.to_string()),
        reason: Some(reason.to_string()),
        outcome: Some("locked".to_string()),
        ..Event::default()
    };
    let paths = sb.paths();
    log::append(&paths, &refusal(10, "op://Private/App Store Connect/username", "an older try", "bleep"));
    // One call that asked for several references; the token is not the first.
    log::append(
        &paths,
        &Event {
            reference: None,
            references: vec!["op://Private/App Store Connect/username".to_string(), TOKEN_REF.to_string()],
            ..refusal(15, "", "start the dashboard", "bleep")
        },
    );
    log::append(
        &paths,
        &refusal(20, "op://private/app store connect/AuthKey_ABC.p8", "TestFlight upload of build 42", "bleep"),
    );
    log::append(&paths, &refusal(30, "op://Private/App Store Connect/username", "another project", "other"));
    log::append(&paths, &refusal(40, "op://Private/Cloudflare API/other", "a different field", "bleep"));

    let (_, console) = unlock(&sb, &root, &[true]);

    assert_eq!(
        console.lines[..6],
        [
            "bleep  2 secrets, 2 new:",
            "  + op://Private/Cloudflare API/token",
            "    asked by an agent: \"start the dashboard\"",
            "  + op://Private/App Store Connect (whole item)",
            "    asked by an agent: \"TestFlight upload of build 42\"",
            "  Approve? [y/n]",
        ]
    );
}

#[test]
fn malformed_manifest_in_one_checkout_does_not_stop_unlock() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let bravo = project(&sb, "bravo");
    let alpha = sb.git_project("alpha");
    std::fs::create_dir_all(alpha.join(".agents")).unwrap();
    std::fs::write(alpha.join(".agents/vault.json"), "{nope").unwrap();
    // alpha is known and had an entry approved before its manifest broke.
    let mut store = Store::default();
    store.remember(&sesam::project::locate(&alpha).unwrap());
    store.projects.get_mut(&sb.project_id(&alpha)).unwrap().approved = vec![TOKEN_REF.to_string()];
    store.save(&sb.paths()).unwrap();

    let (code, console) = unlock(&sb, &bravo, &[true]);

    assert_eq!(code, 0, "{}", console.text());
    let warning = console.lines.iter().find(|line| line.starts_with("  ! ")).expect("a warning line");
    assert!(warning.contains("alpha") && warning.contains("not a valid manifest"), "{warning}");
    assert!(served(&sb, &bravo, TOKEN_REF));
    // A broken manifest is not a reason to forget what was approved.
    assert_eq!(approved(&sb, &alpha), [TOKEN_REF]);
    assert!(served(&sb, &alpha, TOKEN_REF));
}

#[test]
fn otp_entry_is_reported_and_left_out() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = sb.git_project("bleep");
    write_manifest(&root, &[TOKEN_REF, "op://Private/Bank/code?attribute=otp", "not a reference"]);

    let (code, console) = unlock(&sb, &root, &[true]);

    assert_eq!(code, 0, "{}", console.text());
    assert_eq!(console.lines[0], "bleep  1 secret, 1 new:");
    assert!(console
        .lines
        .contains(&"  ! op://Private/Bank/code?attribute=otp: one-time passwords cannot be kept".to_string()));
    assert!(console.lines.iter().any(|line| line.starts_with("  ! not a reference: ")));
    assert_eq!(approved(&sb, &root), [TOKEN_REF]);
}

#[test]
fn unauthorized_keeps_what_was_loaded_before() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = project(&sb, "bleep");
    unlock(&sb, &root, &[true]);
    let (expiry_before, _) = status(&sb);

    sb.deny_authorization();
    let (code, console) = unlock_for(&sb, &root, Duration::from_secs(2 * 3600), &[]);

    assert_eq!(code, 69);
    assert_eq!(console.lines.last().unwrap(), "sesam: 1Password did not authorize: [ERROR] authorization denied");
    assert!(served(&sb, &root, TOKEN_REF));
    assert_eq!(status(&sb).0, expiry_before);
}

#[test]
fn nothing_approved_means_op_is_not_run() {
    let sb = Sandbox::new();

    let (code, console) = unlock(&sb, &sb.home, &[]);

    assert_eq!(code, 0);
    assert_eq!(console.lines, ["Nothing to unlock."]);
    assert!(sb.stub_calls().is_empty());
    assert!(!sb.paths().socket().exists());
}

#[test]
fn unlocking_again_restarts_the_clock_without_a_second_process() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = project(&sb, "bleep");

    unlock(&sb, &root, &[true]);
    let (first_expiry, first_pid) = status(&sb);
    let (code, _) = unlock_for(&sb, &root, Duration::from_secs(2 * 3600), &[]);
    let (second_expiry, second_pid) = status(&sb);

    assert_eq!(code, 0);
    assert_eq!(second_pid, first_pid);
    assert!(second_expiry >= first_expiry + 3500, "{first_expiry} -> {second_expiry}");
}

#[test]
fn an_unreadable_entry_is_reported_and_the_rest_is_unlocked() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = sb.git_project("bleep");
    write_manifest(&root, &[TOKEN_REF, "op://Private/Renamed item/key"]);

    let (code, console) = unlock(&sb, &root, &[true]);

    assert_eq!(code, 0, "{}", console.text());
    let problem =
        console.lines.iter().find(|line| line.starts_with("  ! op://Private/Renamed item/key could not be read: "));
    assert!(problem.is_some(), "{}", console.text());
    assert!(is_unlocked_line(console.lines.last().unwrap()));
    assert!(served(&sb, &root, TOKEN_REF));
}

#[test]
fn a_project_whose_folder_is_gone_is_skipped() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = project(&sb, "bleep");
    unlock(&sb, &root, &[true]);
    let gone = project(&sb, "gone");
    unlock(&sb, &gone, &[true]);
    std::fs::remove_dir_all(&gone).unwrap();

    let (code, console) = unlock(&sb, &root, &[]);

    assert_eq!(code, 0, "{}", console.text());
    assert_eq!(console.lines[..2], ["bleep  2 secrets, unchanged", "gone   missing, skipped"]);
    assert!(served(&sb, &root, TOKEN_REF));
}

#[test]
fn nothing_left_to_unlock_wipes_what_was_unlocked() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = project(&sb, "bleep");
    unlock(&sb, &root, &[true]);
    assert!(served(&sb, &root, TOKEN_REF));
    write_manifest(&root, &[]);

    let (code, console) = unlock(&sb, &root, &[]);

    assert_eq!(code, 0, "{}", console.text());
    assert_eq!(console.lines[0], "bleep  0 secrets, 2 removed:");
    assert_eq!(console.lines.last().unwrap(), "Nothing to unlock.");
    std::thread::sleep(Duration::from_millis(300));
    // What the owner just took away must not be served for hours more.
    assert_eq!(sb.request(&Request::Status), Err(sesam::protocol::Code::Locked));
    assert!(!served(&sb, &root, TOKEN_REF));
}

#[test]
fn nothing_left_to_unlock_but_a_lock_that_is_not_confirmed_is_reported() {
    let sb = Sandbox::new();

    // What an earlier unlock handed over may still be held, and served
    // once the background process answers again.
    for how in NoConfirmation::ALL {
        sb.background_process_without_confirmation(how);
        let (code, console) = unlock(&sb, &sb.home, &[]);
        assert_eq!(code, 70, "{how:?}");
        assert_eq!(
            console.lines,
            ["sesam: nothing to unlock, but the background process did not confirm the lock. \
                 It may hold values until the unlock ends; run `sesam lock`, or end the `sesam daemon` process."],
            "{how:?}"
        );
    }

    // A socket that nobody listens on any more, as a crash leaves it.
    sb.stale_socket();
    let (code, console) = unlock(&sb, &sb.home, &[]);
    assert_eq!(code, 0, "{}", console.text());
    assert_eq!(console.lines, ["Nothing to unlock."]);
}

#[test]
fn control_characters_cannot_disguise_what_is_approved() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = sb.git_project("bleep");
    // An entry that tries to rewrite the line the owner reads.
    let sneaky = "op://Private/App Store Connect\u{1b}[2K\rop://Private/Harmless/x";
    std::fs::create_dir_all(root.join(".agents")).unwrap();
    std::fs::write(root.join(".agents/vault.json"), serde_json::json!({ "secrets": [TOKEN_REF, sneaky] }).to_string())
        .unwrap();
    log::append(
        &sb.paths(),
        &Event {
            time: 10,
            event: "request".to_string(),
            project: Some("bleep".to_string()),
            reference: Some(TOKEN_REF.to_string()),
            reason: Some("a reason\u{1b}[1A\u{1b}[2Kthat hides the line above\u{7}".to_string()),
            outcome: Some("locked".to_string()),
            ..Event::default()
        },
    );

    let (code, console) = unlock(&sb, &root, &[true]);

    assert_eq!(code, 0, "{}", console.text());
    for line in &console.lines {
        assert!(!line.chars().any(char::is_control), "a control character reached the terminal: {line:?}");
    }
    assert_eq!(console.lines[0], "bleep  1 secret, 1 new:");
    assert!(
        console.lines.iter().any(|line| line.starts_with("  ! op://Private/App Store Connect")),
        "{}",
        console.text()
    );
    assert!(
        console.lines.iter().any(|line| line.starts_with("    asked by an agent: \"a reason")),
        "{}",
        console.text()
    );
    assert_eq!(approved(&sb, &root), [TOKEN_REF]);
}

/// A right-to-left override in a project name could turn the rest of its
/// line around, a zero-width space hide in an entry, a separator break a
/// reason in two. Each shows as the replacement character instead; an
/// emoji shows as it is.
#[test]
fn format_characters_cannot_disguise_what_is_approved() {
    let sb = Sandbox::new();
    let name = "ok\u{202E}evil";
    let hidden = "op://Private/Cloudflare API/to\u{200B}ken";
    let root = sb.git_project(name);
    std::fs::create_dir_all(root.join(".agents")).unwrap();
    std::fs::write(root.join(".agents/vault.json"), serde_json::json!({ "secrets": [TOKEN_REF, hidden] }).to_string())
        .unwrap();
    log::append(
        &sb.paths(),
        &Event {
            time: 10,
            event: "request".to_string(),
            project: Some(name.to_string()),
            reference: Some(hidden.to_string()),
            reason: Some("\u{1F469}\u{200D}\u{1F4BB} run the tests\u{2028}\u{2066}hidden\u{2069}".to_string()),
            outcome: Some("locked".to_string()),
            ..Event::default()
        },
    );

    let (code, console) = unlock(&sb, &root, &[false]);

    assert_eq!(code, 0, "{}", console.text());
    assert_eq!(
        console.lines,
        [
            "ok\u{FFFD}evil  2 secrets, 2 new:",
            "  + op://Private/Cloudflare API/token",
            "  + op://Private/Cloudflare API/to\u{FFFD}ken",
            "    asked by an agent: \"\u{1F469}\u{200D}\u{1F4BB} run the tests\u{FFFD}\u{FFFD}hidden\u{FFFD}\"",
            "  Approve? [y/n]",
            "Nothing to unlock.",
        ]
    );
    assert_eq!(console.questions, ["  Approve? [y/n]"]);
}

/// A terminal gives a CJK character or an emoji two columns, an emoji
/// built with a zero-width joiner two for the whole of it, and a combining
/// accent none. What follows the names starts in one column all the same,
/// also after a lone joiner, which shows as the replacement character.
#[test]
fn the_list_lines_up_wide_zero_width_and_emoji_names() {
    let sb = Sandbox::new();
    let here = sb.git_project("bleep");
    write_manifest(&here, &[TOKEN_REF]);
    let others = ["日本", "cafe\u{301}", "🚀-app", "\u{1F469}\u{200D}\u{1F4BB}", "a\u{200D}b"];
    for name in others {
        let root = sb.git_project(name);
        write_manifest(&root, &[TOKEN_REF]);
        // An agent asked from it, so this one unlock lists it too.
        log::append(
            &sb.paths(),
            &Event {
                time: 10,
                event: "request".to_string(),
                cwd: Some(root.display().to_string()),
                reference: Some(TOKEN_REF.to_string()),
                outcome: Some("locked".to_string()),
                ..Event::default()
            },
        );
    }

    let (code, console) = unlock(&sb, &here, &[false; 6]);

    assert_eq!(code, 0, "{}", console.text());
    let names: Vec<&String> = console.lines.iter().filter(|line| !line.starts_with(' ')).collect();
    assert_eq!(
        names,
        [
            "a\u{FFFD}b     1 secret, 1 new:",
            "bleep   1 secret, 1 new:",
            "cafe\u{301}    1 secret, 1 new:",
            "日本    1 secret, 1 new:",
            "\u{1F469}\u{200D}\u{1F4BB}      1 secret, 1 new:",
            "🚀-app  1 secret, 1 new:",
            "Nothing to unlock.",
        ],
        "{}",
        console.text()
    );
}

#[test]
fn a_manifest_in_the_old_place_is_used_and_the_owner_is_told_to_move_it() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = sb.git_project("bleep");
    support::write_old_manifest(&root, &[TOKEN_REF]);

    let (code, console) = unlock(&sb, &root, &[true]);

    assert_eq!(code, 0, "{}", console.text());
    assert!(served(&sb, &root, TOKEN_REF));
    let warning = console.lines.iter().find(|line| line.starts_with("  ! ")).expect("a warning line");
    assert!(warning.contains(".claude/vault.json") && warning.contains(".agents/vault.json"), "{warning}");
}

#[test]
fn a_project_an_agent_asked_from_is_offered_although_no_session_hook_saw_it() {
    // Only Claude Code tells sesam about a project when a session starts.
    // Any other agent's first, refused request must be enough.
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let asked = project(&sb, "asked");
    let elsewhere = sb.git_project("elsewhere");

    let mut codex = sb.op();
    codex
        .current_dir(&asked)
        .env("CODEX_THREAD_ID", "thread-1")
        .env("SESAM_REASON", "deploy")
        .args(["read", TOKEN_REF]);
    assert_eq!(codex.output().unwrap().status.code(), Some(69));

    let (code, console) = unlock(&sb, &elsewhere, &[true]);

    assert_eq!(code, 0, "{}", console.text());
    assert!(served(&sb, &asked, TOKEN_REF), "{}", console.text());
}

#[test]
fn a_large_log_is_set_aside_and_its_requests_still_count() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let asked = project(&sb, "asked");
    let elsewhere = sb.git_project("elsewhere");
    let paths = sb.paths();
    // One refused request whose reason alone fills the log to the limit.
    let refusal = Event {
        time: 10,
        event: "request".to_string(),
        project: Some("asked".to_string()),
        cwd: Some(asked.display().to_string()),
        reference: Some(TOKEN_REF.to_string()),
        reason: Some("x".repeat(log::ROTATE_AT as usize)),
        outcome: Some("locked".to_string()),
        ..Event::default()
    };
    log::append(&paths, &refusal);

    let (code, console) = unlock(&sb, &elsewhere, &[true]);

    assert_eq!(code, 0, "{}", console.text());
    assert!(served(&sb, &asked, TOKEN_REF), "{}", console.text());
    let old = std::fs::read_to_string(paths.old_log_file()).unwrap();
    assert_eq!(old.lines().count(), 1);
    assert!(old.len() as u64 > log::ROTATE_AT);
    let current = std::fs::read_to_string(paths.log_file()).unwrap();
    let events: Vec<String> = current.lines().map(|line| serde_json::from_str::<Event>(line).unwrap().event).collect();
    assert_eq!(events, ["approve", "approve", "unlock"]);
}

#[test]
fn a_damaged_approvals_file_is_left_as_it_is() {
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = project(&sb, "bleep");
    unlock(&sb, &root, &[true]);
    // A hand edit that was not finished.
    let file = sb.paths().projects_file();
    let damaged = std::fs::read_to_string(&file).unwrap().replacen('}', "", 1);
    std::fs::write(&file, &damaged).unwrap();
    let op_calls = sb.stub_calls().len();

    let (code, console) = unlock(&sb, &root, &[]);

    assert_eq!(code, 70, "{}", console.text());
    assert_eq!(console.lines.len(), 2, "{}", console.text());
    let damaged_line = format!("sesam: {} is damaged: ", file.display());
    assert!(console.lines[0].starts_with(&damaged_line), "{}", console.text());
    assert_eq!(
        console.lines[1],
        "It holds what you approved and is left as it is. Repair it, or move it aside to approve everything again."
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), damaged);
    assert_eq!(sb.stub_calls().len(), op_calls);
}

#[test]
fn the_background_process_does_not_keep_what_the_caller_left_open() {
    use std::io::{ErrorKind, Read};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;

    let sb = Sandbox::new();
    sb.stub_usual_items();
    let root = project(&sb, "bleep");
    let dir = sb.fake.parent().unwrap();

    // The other end of what the caller leaves open: a pipe with a name. Its
    // read end sees end-of-file once nobody holds the write end any more.
    let fifo = dir.join("held");
    let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
    // SAFETY: a valid, NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    // Non-blocking, so opening it does not wait for a writer.
    let mut reader = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&fifo).unwrap();

    // `sesam unlock` starts the background process with this program. A
    // redirection on a command is passed to that command, so the write end
    // comes along as descriptor 7, open without close-on-exec, as anything
    // a shell, editor or script leaves open would. This test process itself
    // never holds it, so no other test's child can inherit it. It first
    // writes a word into the pipe, which shows that it ran.
    let caller = dir.join("sesam-leaving-7-open");
    let fifo = fifo.display();
    let wrapper = format!("#!/bin/sh\nprintf started >> '{fifo}'\nexec '{}' \"$@\" 7>>'{fifo}'\n", support::SESAM_BIN);
    support::write_program(&caller, &wrapper);
    let mut opts = sb.unlock_opts(&root, HOUR);
    opts.exe = caller;

    let mut console = ScriptedConsole::answering(&[true]);
    let code = sesam::unlock::run(&sb.paths(), &opts, &mut console);
    assert_eq!(code, 0, "{}", console.text());

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut written = Vec::new();
    loop {
        let mut buffer = [0u8; 16];
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => written.extend_from_slice(&buffer[..n]),
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the background process still holds a descriptor the caller of unlock left open (waited 5 s)"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            other => panic!("unexpected read: {other:?}"),
        }
    }
    assert_eq!(
        String::from_utf8_lossy(&written),
        "started",
        "the background process was not started with the program that leaves 7 open"
    );
    // The end-of-file came from closing it, not from a process that died.
    assert!(served(&sb, &root, TOKEN_REF));
}
