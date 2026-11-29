//! The session-start hook: what a starting Claude Code session is told.

mod support;

use sesam::hook::session_start;
use sesam::store::Store;
use std::fs;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{fixture, run_with_stdin, stdout, write_manifest, Sandbox, HOUR, TOKEN_REF};

const HOW_TO: [&str; 6] = [
    "Inside Claude Code, `op read`, `op run`, `op inject` and `op item get --format json` are answered by sesam, never by 1Password.",
    "Say why in front of a command that needs secrets: SESAM_REASON=\"...\" <command>",
    "Run `sesam check` before a script that needs secrets; exit 0 means they are available.",
    "A refused call fails at once with `sesam: <word>:`. locked, expired: the owner must run `sesam unlock`. not_approved: add the entry to .agents/vault.json; the owner approves it at the next `sesam unlock`. not_found: the approved item has no such field. no_reason: set SESAM_REASON. no_manifest: this project asks for nothing. sandboxed: ask to run the command outside the sandbox. unsupported: only the four commands above are answered.",
    "Never wait or retry after a refusal. Continue with work that needs no secrets and say so in your report.",
    "A program you start outside this session's shell, such as in another terminal with `hc run`, does not carry Claude Code's mark, and its `op` calls would open 1Password and wait for the owner. Start it as: env SESAM_AGENT=1 SESAM_REASON=\"...\" <command>",
];
const FOUR_ENTRIES: &str = "op://Private/Cloudflare API/token, op://Private/Cloudflare API/blob, \
                            op://Private/Cloudflare API/nul, op://Private/App Store Connect (whole item)";

/// Record that the owner approved these entries for the project.
fn approve(sb: &Sandbox, project: &Path, entries: &[&str]) {
    let mut store = Store::load(&sb.paths()).unwrap();
    store.remember(&sesam::project::locate(project).unwrap());
    store.projects.get_mut(&sb.project_id(project)).unwrap().approved = entries.iter().map(|e| e.to_string()).collect();
    store.save(&sb.paths()).unwrap();
}

fn approve_the_usual(sb: &Sandbox, project: &Path) {
    approve(sb, project, &[TOKEN_REF, support::BLOB_REF, support::NUL_REF, "op://Private/App Store Connect"]);
}
const NO_MANIFEST: &str = "sesam: this project has no .agents/vault.json, so `op` calls fail at once here. Inside Claude Code `op` never opens 1Password.";

fn input(cwd: &Path, session: &str) -> String {
    serde_json::json!({ "session_id": session, "cwd": cwd, "source": "startup", "hook_event_name": "SessionStart" })
        .to_string()
}

fn lines(sb: &Sandbox, cwd: &Path) -> Vec<String> {
    session_start(&sb.paths(), &input(cwd, "abc-123"), None).lines().map(str::to_string).collect()
}

#[test]
fn unlocked_project_gets_the_full_text_with_the_time() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    approve_the_usual(&sb, &project);

    let text = lines(&sb, &project);

    let time =
        text[0].strip_prefix("sesam: secrets for bleep are UNLOCKED until ").and_then(|rest| rest.strip_suffix('.'));
    assert!(time.is_some_and(|time| time.len() == 5 && time.as_bytes()[2] == b':'), "{}", text[0]);
    assert_eq!(text[1], format!("Approved: {FOUR_ENTRIES}"));
    assert_eq!(text[2..], HOW_TO);
}

#[test]
fn a_session_in_a_worktree_is_told_the_same() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    approve_the_usual(&sb, &project);
    let worktree = sb.worktree(&project, "feature");
    fs::create_dir_all(worktree.join("src")).unwrap();

    // The worktree has no manifest of its own; the main checkout's counts.
    let text = lines(&sb, &worktree.join("src"));
    assert!(text[0].starts_with("sesam: secrets for bleep are UNLOCKED until "), "{}", text[0]);
    assert_eq!(text[1], format!("Approved: {FOUR_ENTRIES}"));
    assert_eq!(text[2..], HOW_TO);

    // What this checkout asks for beyond that is named separately.
    write_manifest(&worktree, &[TOKEN_REF, "op://Private/New thing/key", "op://Private/Other item"]);
    let text = lines(&sb, &worktree);
    assert_eq!(text[1], format!("Approved: {FOUR_ENTRIES}"));
    assert_eq!(
        text[2],
        "Asked in .agents/vault.json but not approved yet: op://Private/New thing/key, op://Private/Other item (whole item)"
    );
    assert_eq!(text[3..], HOW_TO);
}

#[test]
fn locked_expired_and_not_approved_first_lines() {
    let sb = Sandbox::new();
    let project = sb.project_with_manifest("bleep");

    let text = lines(&sb, &project);
    assert_eq!(text[0], "sesam: secrets for bleep are LOCKED.");
    assert_eq!(text[1], "Approved: nothing yet");
    assert_eq!(text[2], format!("Asked in .agents/vault.json but not approved yet: {FOUR_ENTRIES}"));
    assert_eq!(text[3..], HOW_TO);

    sb.load(HOUR, fixture("another-project"));
    assert_eq!(lines(&sb, &project)[0], "sesam: nothing is approved for bleep yet.");

    sb.load(Duration::from_secs(1), fixture(&sb.project_id(&project)));
    sleep(Duration::from_millis(1700));
    assert_eq!(lines(&sb, &project)[0], "sesam: the unlock for bleep EXPIRED.");
}

/// The project's name is its directory's name and the entries come from
/// manifests, all of which an agent can choose. Claude Code shows the
/// hook's text to the owner, so an escape sequence, a right-to-left
/// override or a line break in them shows as U+FFFD.
#[test]
fn names_and_entries_show_no_control_or_format_characters() {
    let sb = Sandbox::new();
    let project = sb.git_project("ok\u{1b}[2K\u{202E}x");
    let asked = [TOKEN_REF, "op://Private/Evil\u{202E}item/x", "op://Private/A\u{1b}[2K\nb/c"];
    fs::create_dir_all(project.join(".agents")).unwrap();
    fs::write(project.join(".agents/vault.json"), serde_json::json!({ "secrets": asked }).to_string()).unwrap();
    approve(&sb, &project, &[TOKEN_REF, "op://Private/Ok\u{202E}/f"]);

    let text = lines(&sb, &project);
    assert_eq!(
        text[..3],
        [
            "sesam: secrets for ok\u{FFFD}[2K\u{FFFD}x are LOCKED.",
            "Approved: op://Private/Cloudflare API/token, op://Private/Ok\u{FFFD}/f",
            "Asked in .agents/vault.json but not approved yet: \
             op://Private/Evil\u{FFFD}item/x, op://Private/A\u{FFFD}[2K\u{FFFD}b/c",
        ]
    );
    assert_eq!(text[3..], HOW_TO);
}

#[test]
fn project_without_manifest_gets_one_line() {
    let sb = Sandbox::new();
    let _loaded = sb.loaded_project("bleep");
    let bare = sb.git_project("bare");

    assert_eq!(lines(&sb, &bare), [NO_MANIFEST]);
    assert_eq!(lines(&sb, &sb.home), [NO_MANIFEST]);
    assert_eq!(lines(&sb, &sb.home.join("does/not/exist")), [NO_MANIFEST]);
}

#[test]
fn session_id_is_exported_through_the_env_file() {
    let sb = Sandbox::new();
    let project = sb.project_with_manifest("bleep");
    let env_file = sb.home.join("session-env.sh");
    fs::write(&env_file, "export EARLIER=1\n").unwrap();

    session_start(&sb.paths(), &input(&project, "abc-123"), Some(&env_file));

    assert_eq!(fs::read_to_string(&env_file).unwrap(), "export EARLIER=1\nexport SESAM_SESSION='abc-123'\n");

    // Also in a project without a manifest: refusals there are logged too.
    let other_file = sb.home.join("other-env.sh");
    session_start(&sb.paths(), &input(&sb.home, "0dd40a2e-300f"), Some(&other_file));
    assert_eq!(fs::read_to_string(&other_file).unwrap(), "export SESAM_SESSION='0dd40a2e-300f'\n");
}

#[test]
fn odd_session_id_is_not_written() {
    let sb = Sandbox::new();
    let project = sb.project_with_manifest("bleep");
    let env_file = sb.home.join("session-env.sh");

    for odd in ["x'; rm -rf ~", "", "a b", "$(id)"] {
        let text = session_start(&sb.paths(), &input(&project, odd), Some(&env_file));
        assert!(!env_file.exists(), "something was written for session id {odd:?}");
        assert!(text.starts_with("sesam: secrets for bleep are LOCKED."));
    }
}

#[test]
fn unknown_project_with_manifest_is_remembered() {
    let sb = Sandbox::new();
    let project = sb.project_with_manifest("bleep");
    let bare = sb.git_project("bare");

    lines(&sb, &bare);
    assert!(Store::load(&sb.paths()).unwrap().projects.is_empty(), "a project without a manifest was remembered");

    lines(&sb, &project);
    let store = Store::load(&sb.paths()).unwrap();
    let known = &store.projects[&sb.project_id(&project)];
    assert_eq!(known.name, "bleep");
    assert_eq!(known.root, project);
    assert!(known.approved.is_empty());

    // Starting another session does not touch what was approved since.
    let mut store = store;
    store.projects.get_mut(&sb.project_id(&project)).unwrap().approved = vec![TOKEN_REF.to_string()];
    store.save(&sb.paths()).unwrap();
    lines(&sb, &project);
    assert_eq!(Store::load(&sb.paths()).unwrap().projects[&sb.project_id(&project)].approved, [TOKEN_REF]);
}

#[test]
fn bad_input_and_malformed_manifest_still_exit_0() {
    let sb = Sandbox::new();
    let hook = |stdin: &str| {
        let mut cmd = sb.sesam();
        cmd.args(["hook", "session-start"]).env("CLAUDECODE", "1").env("CLAUDE_CODE_CHILD_SESSION", "1");
        run_with_stdin(cmd, stdin.as_bytes())
    };

    for garbage in ["garbage", "", "{\"cwd\": 7}", "[]"] {
        let out = hook(garbage);
        assert_eq!(out.status.code(), Some(0), "input {garbage:?}");
        assert_eq!(stdout(&out), "", "input {garbage:?}");
    }

    let broken = sb.git_project("broken");
    fs::create_dir_all(broken.join(".agents")).unwrap();
    fs::write(broken.join(".agents/vault.json"), "{nope").unwrap();
    let out = hook(&input(&broken, "abc-123"));
    assert_eq!(out.status.code(), Some(0));
    let text = stdout(&out);
    assert!(text.starts_with("sesam: secrets for broken are LOCKED.\n"), "{text}");
    assert_eq!(text.lines().nth(1).unwrap(), "Approved: nothing yet");
    assert!(text.lines().nth(2).unwrap().starts_with(".agents/vault.json could not be read: "), "{text}");
    assert_eq!(text.lines().count(), 9);

    // An unknown hook name is not an error either.
    let mut cmd = sb.sesam();
    cmd.args(["hook", "something-else"]);
    assert_eq!(run_with_stdin(cmd, b"{}").status.code(), Some(0));
}

#[test]
fn an_unknown_hook_may_exit_before_its_input_is_written() {
    // It never reads stdin, so it can be gone before the input is written.
    // More input than a pipe holds makes sure it is.
    let sb = Sandbox::new();
    let mut cmd = sb.sesam();
    cmd.args(["hook", "something-else"]);
    assert_eq!(run_with_stdin(cmd, &vec![b'x'; 4 << 20]).status.code(), Some(0));
}

#[test]
fn hook_answers_within_a_second_without_background_process() {
    let sb = Sandbox::new();
    let project = sb.project_with_manifest("bleep");
    let env_file = sb.home.join("session-env.sh");

    let mut cmd = sb.sesam();
    cmd.args(["hook", "session-start"]).env("CLAUDECODE", "1").env("CLAUDE_ENV_FILE", &env_file);
    let started = Instant::now();
    let out = run_with_stdin(cmd, input(&project, "abc-123").as_bytes());

    assert!(started.elapsed() < Duration::from_secs(1), "took {:?}", started.elapsed());
    assert_eq!(out.status.code(), Some(0));
    assert!(stdout(&out).starts_with("sesam: secrets for bleep are LOCKED.\n"));
    assert_eq!(fs::read_to_string(&env_file).unwrap(), "export SESAM_SESSION='abc-123'\n");
}

#[test]
fn a_damaged_approvals_file_is_not_saved_over() {
    let sb = Sandbox::new();
    let project = sb.project_with_manifest("bleep");
    let file = sb.paths().projects_file();
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    // A hand edit that was not finished.
    fs::write(&file, "{\"projects\": {").unwrap();

    let text = lines(&sb, &project);

    assert_eq!(text[0], "sesam: secrets for bleep are LOCKED.");
    assert_eq!(fs::read_to_string(&file).unwrap(), "{\"projects\": {");
}
