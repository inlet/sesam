//! The session-start hook: what a starting Claude Code session is told.

mod support;

use sesam::hook::session_start;
use sesam::store::Store;
use std::fs;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{fixture, run_with_stdin, stdout, write_manifest, Sandbox, HOUR, TOKEN_REF};

const HOW_TO: [&str; 4] = [
    "Inside Claude Code, `op read`, `op run`, `op inject` and `op item get --format json` are answered by sesam, never by 1Password.",
    "Say why in front of a command that needs secrets: SESAM_REASON=\"...\" <command>",
    "Run `sesam check` before a script that needs secrets; exit 0 means they are available.",
    "If a call is refused (locked, expired, not_approved): do not wait or retry. Continue with work that needs no secrets and say so in your report. New secrets go in .claude/vault.json; the owner approves them at the next `sesam unlock`.",
];
const NO_MANIFEST: &str = "sesam: this project has no .claude/vault.json, so `op` calls fail at once here. Inside Claude Code `op` never opens 1Password.";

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

    let text = lines(&sb, &project);

    let time = text[0].strip_prefix("sesam: secrets for bleep are UNLOCKED until ").and_then(|rest| rest.strip_suffix('.'));
    assert!(time.is_some_and(|time| time.len() == 5 && time.as_bytes()[2] == b':'), "{}", text[0]);
    assert_eq!(
        text[1],
        "Requested in .claude/vault.json: op://Private/Cloudflare API/token, op://Private/Cloudflare API/blob, \
         op://Private/Cloudflare API/nul, op://Private/App Store Connect (whole item)"
    );
    assert_eq!(text[2..], HOW_TO);
}

#[test]
fn a_session_in_a_worktree_is_told_the_same() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    let worktree = sb.worktree(&project, "feature");
    fs::create_dir_all(worktree.join("src")).unwrap();

    let text = lines(&sb, &worktree.join("src"));
    assert!(text[0].starts_with("sesam: secrets for bleep are UNLOCKED until "), "{}", text[0]);
    // The worktree has no manifest of its own; the main checkout's is shown.
    assert!(text[1].starts_with("Requested in .claude/vault.json: op://Private/Cloudflare API/token, "));

    write_manifest(&worktree, &[TOKEN_REF, "op://Private/New thing/key"]);
    let text = lines(&sb, &worktree);
    assert_eq!(text[1], "Requested in .claude/vault.json: op://Private/Cloudflare API/token, op://Private/New thing/key");
}

#[test]
fn locked_expired_and_not_approved_first_lines() {
    let sb = Sandbox::new();
    let project = sb.project_with_manifest("bleep");

    assert_eq!(lines(&sb, &project)[0], "sesam: secrets for bleep are LOCKED.");
    assert_eq!(lines(&sb, &project).len(), 6);

    sb.load(HOUR, fixture("another-project"));
    assert_eq!(lines(&sb, &project)[0], "sesam: nothing is approved for bleep yet.");

    sb.load(Duration::from_secs(1), fixture(&sb.project_id(&project)));
    sleep(Duration::from_millis(1700));
    assert_eq!(lines(&sb, &project)[0], "sesam: the unlock for bleep EXPIRED.");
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
    assert!(Store::load(&sb.paths()).projects.is_empty(), "a project without a manifest was remembered");

    lines(&sb, &project);
    let store = Store::load(&sb.paths());
    let known = &store.projects[&sb.project_id(&project)];
    assert_eq!(known.name, "bleep");
    assert_eq!(known.root, project);
    assert!(known.approved.is_empty());

    // Starting another session does not touch what was approved since.
    let mut store = store;
    store.projects.get_mut(&sb.project_id(&project)).unwrap().approved = vec![TOKEN_REF.to_string()];
    store.save(&sb.paths()).unwrap();
    lines(&sb, &project);
    assert_eq!(Store::load(&sb.paths()).projects[&sb.project_id(&project)].approved, [TOKEN_REF]);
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
    fs::create_dir_all(broken.join(".claude")).unwrap();
    fs::write(broken.join(".claude/vault.json"), "{nope").unwrap();
    let out = hook(&input(&broken, "abc-123"));
    assert_eq!(out.status.code(), Some(0));
    let text = stdout(&out);
    assert!(text.starts_with("sesam: secrets for broken are LOCKED.\n"), "{text}");
    assert!(text.lines().nth(1).unwrap().starts_with(".claude/vault.json could not be read: "), "{text}");
    assert_eq!(text.lines().count(), 6);

    // An unknown hook name is not an error either.
    let mut cmd = sb.sesam();
    cmd.args(["hook", "something-else"]);
    assert_eq!(run_with_stdin(cmd, b"{}").status.code(), Some(0));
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
