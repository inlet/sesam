//! `sesam install` and `sesam uninstall`, in a throwaway home directory with
//! the stand-in as the real `op`.

mod support;

use serde_json::{json, Value};
use sesam::install::{
    add_hook, hook_command, install, remove_hook, uninstall, uwsm_runs_the_session, InstallOpts, UWSM_DROPIN,
};
use sesam::paths::Paths;
use sesam::protocol::{Code, Request};
use std::cell::Cell;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use support::{fixture, run_with_stdin, stderr, stdout, Sandbox, ScriptedConsole, HOUR, SESAM_BIN};

const SETTINGS: &str = r#"{
  "model": "fable",
  "permissions": { "allow": ["Bash(git status)"] },
  "hooks": {
    "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "type": "command", "command": "/usr/local/bin/guard" }] }],
    "SessionStart": [{ "hooks": [{ "type": "command", "command": "/usr/local/bin/greet" }] }]
  },
  "zzz_last": true
}"#;

/// Every test here that starts a process, or writes a program and runs it,
/// takes its sandbox from `sandbox()`, and those tests run one at a time,
/// except on macOS.
///
/// install copies sesam and starts the copy right away. Linux does not start
/// a file that a process holds open for writing, and a process that another
/// test thread starts during the copy holds it open until it runs its own
/// program: the start then fails with "Text file busy". A real install runs
/// on one thread and does not meet this. macOS starts such a file; there the
/// tests keep running side by side, as one at a time they take ten times as
/// long.
static TURN: Mutex<()> = Mutex::new(());

thread_local! {
    /// Whether this test has its sandbox already: on Linux a second one
    /// would wait for ever on the first.
    static HAS_SANDBOX: Cell<bool> = const { Cell::new(false) };
}

/// A sandbox, used while it is this test's turn.
struct Turn {
    sandbox: Sandbox,
    // Fields are dropped in the order they are declared: the sandbox is
    // cleared up within the turn.
    _turn: Option<MutexGuard<'static, ()>>,
}

impl std::ops::Deref for Turn {
    type Target = Sandbox;

    fn deref(&self) -> &Sandbox {
        &self.sandbox
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        HAS_SANDBOX.set(false);
    }
}

fn sandbox() -> Turn {
    assert!(!HAS_SANDBOX.replace(true), "one sandbox() per test");
    // A test that failed in its turn does not stop the others.
    let turn = (!cfg!(target_os = "macos")).then(|| TURN.lock().unwrap_or_else(PoisonError::into_inner));
    Turn { sandbox: Sandbox::new(), _turn: turn }
}

#[test]
#[should_panic(expected = "one sandbox() per test")]
fn a_second_sandbox_in_one_test_is_refused() {
    let _first = sandbox();
    let _second = sandbox();
}

fn opts(sb: &Sandbox) -> InstallOpts {
    let bin = sb.home.join(".local/bin");
    InstallOpts {
        home: sb.home.clone(),
        exe: PathBuf::from(SESAM_BIN),
        in_agent_session: false,
        real_op: Some(sb.realbin.join("op")),
        path: Some(format!("{}:{}", bin.display(), sb.realbin.display()).into()),
        uwsm: false,
    }
}

/// As on Omarchy: the real op's directory before ~/.local/bin, and uwsm.
fn omarchy_opts(sb: &Sandbox) -> InstallOpts {
    let bin = sb.home.join(".local/bin");
    InstallOpts { path: Some(format!("{}:{}", sb.realbin.display(), bin.display()).into()), uwsm: true, ..opts(sb) }
}

/// sesam's own `op`, where Omarchy's PATH does not reach ~/.local/bin first.
fn own_op(sb: &Sandbox) -> PathBuf {
    sb.home.join(".local/share/sesam/bin/op")
}

/// The uwsm drop-in that puts sesam's own directory first on PATH.
fn dropin(sb: &Sandbox) -> PathBuf {
    sb.home.join(".config/uwsm/env.d/50-sesam")
}

fn settings_file(sb: &Sandbox) -> PathBuf {
    sb.home.join(".claude/settings.json")
}

fn write_settings(sb: &Sandbox, text: &str) {
    fs::create_dir_all(sb.home.join(".claude")).unwrap();
    fs::write(settings_file(sb), text).unwrap();
}

fn settings(sb: &Sandbox) -> Value {
    serde_json::from_str(&fs::read_to_string(settings_file(sb)).unwrap()).unwrap()
}

fn our_entry(sb: &Sandbox) -> Value {
    json!({ "hooks": [{ "type": "command", "command": hook_command(&sb.home) }] })
}

fn nothing_installed(sb: &Sandbox) -> bool {
    !sb.home.join(".local/bin/sesam").exists()
        && fs::symlink_metadata(sb.home.join(".local/bin/op")).is_err()
        && !skill_dir(sb).exists()
}

/// Where agents other than Claude Code find sesam's skill.
fn skill_dir(sb: &Sandbox) -> PathBuf {
    sb.home.join(".agents/skills/sesam")
}

/// The `name` and `description` in a skill's front matter, which agents
/// read to decide when to load it.
fn front_matter(text: &str) -> (Option<String>, Option<String>) {
    let mut lines = text.lines();
    if lines.next() != Some("---") {
        return (None, None);
    }
    let (mut name, mut description) = (None, None);
    for line in lines.take_while(|line| *line != "---") {
        if let Some(value) = line.strip_prefix("name: ") {
            name = Some(value.trim().to_string());
        }
        if let Some(value) = line.strip_prefix("description: ") {
            description = Some(value.trim().to_string());
        }
    }
    (name, description)
}

#[test]
fn add_hook_keeps_other_settings_and_their_order() {
    let mut value: Value = serde_json::from_str(SETTINGS).unwrap();

    assert!(add_hook(&mut value, "/home/u/.local/bin/sesam hook session-start"));

    let keys: Vec<&str> = value.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["model", "permissions", "hooks", "zzz_last"]);
    assert_eq!(value["hooks"]["PreToolUse"][0]["hooks"][0]["command"], "/usr/local/bin/guard");
    let session_start = value["hooks"]["SessionStart"].as_array().unwrap();
    assert_eq!(session_start.len(), 2);
    assert_eq!(session_start[0]["hooks"][0]["command"], "/usr/local/bin/greet");
    assert_eq!(
        session_start[1],
        json!({ "hooks": [{ "type": "command", "command": "/home/u/.local/bin/sesam hook session-start" }] })
    );

    // Starting from nothing works too.
    let mut empty = json!({});
    assert!(add_hook(&mut empty, "x hook session-start"));
    assert_eq!(
        empty,
        json!({ "hooks": { "SessionStart": [{ "hooks": [{ "type": "command", "command": "x hook session-start" }] }] } })
    );
}

#[test]
fn add_hook_twice_adds_once() {
    let mut value: Value = serde_json::from_str(SETTINGS).unwrap();
    assert!(add_hook(&mut value, "x hook session-start"));
    assert!(!add_hook(&mut value, "x hook session-start"));
    assert_eq!(value["hooks"]["SessionStart"].as_array().unwrap().len(), 2);
}

#[test]
fn remove_hook_leaves_other_hooks() {
    let original: Value = serde_json::from_str(SETTINGS).unwrap();
    let mut value = original.clone();
    add_hook(&mut value, "x hook session-start");

    assert!(remove_hook(&mut value, "x hook session-start"));
    assert_eq!(value, original);
    assert!(!remove_hook(&mut value, "x hook session-start"));

    // When ours was the only hook, nothing of it is left behind.
    let mut only_ours = json!({ "model": "fable" });
    add_hook(&mut only_ours, "x hook session-start");
    assert!(remove_hook(&mut only_ours, "x hook session-start"));
    assert_eq!(only_ours, json!({ "model": "fable" }));
}

#[test]
fn install_creates_binary_link_hook_and_backup() {
    let sb = sandbox();
    write_settings(&sb, SETTINGS);
    let mut console = ScriptedConsole::answering(&[true]);

    let code = install(&opts(&sb), &mut console);

    assert_eq!(code, 0, "{}", console.text());
    let bin = sb.home.join(".local/bin");
    assert_eq!(fs::metadata(bin.join("sesam")).unwrap().permissions().mode() & 0o111, 0o111);
    assert_eq!(fs::read_link(bin.join("op")).unwrap(), PathBuf::from("sesam"));
    assert_eq!(settings(&sb)["hooks"]["SessionStart"][1], our_entry(&sb));
    assert_eq!(settings(&sb)["zzz_last"], true);
    assert_eq!(fs::read_to_string(sb.home.join(".claude/settings.json.sesam-backup")).unwrap(), SETTINGS);

    let text = console.text();
    assert!(text.starts_with("sesam will:\n  copy  "), "{text}");
    assert!(text.contains("\n  link  ~/.local/bin/op to sesam\n"), "{text}");
    assert!(
        text.contains(
            "\n  add   a SessionStart hook to ~/.claude/settings.json (copy kept as settings.json.sesam-backup)\n"
        ),
        "{text}"
    );
    assert!(
        text.contains(&format!("Outside an agent session it hands over to {}.", sb.realbin.join("op").display())),
        "{text}"
    );
    assert_eq!(console.questions, ["Proceed? [y/n]"]);

    // Installing again is harmless and does not add a second hook.
    let mut again = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut again), 0, "{}", again.text());
    assert_eq!(settings(&sb)["hooks"]["SessionStart"].as_array().unwrap().len(), 2);
}

#[test]
fn install_works_without_an_existing_settings_file() {
    let sb = sandbox();
    let mut console = ScriptedConsole::answering(&[true]);

    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());
    assert_eq!(settings(&sb)["hooks"]["SessionStart"][0], our_entry(&sb));
    assert!(!sb.home.join(".claude/settings.json.sesam-backup").exists());
}

#[test]
fn installed_op_outside_claude_code_answers_like_the_real_op() {
    let sb = sandbox();
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());
    let bin = sb.home.join(".local/bin");
    let path = format!("{}:{}", bin.display(), sb.realbin.display());

    // The owner's own call: found through PATH, handed to the real op.
    let mut owner = Command::new(bin.join("op"));
    for mark in sesam::MARKS {
        owner.env_remove(mark);
    }
    owner
        .args(["read", "op://a/b/c"])
        .env_remove("SESAM_REAL_OP")
        .env("PATH", &path)
        .env("FAKE_OP_ECHO", "1")
        .env("HOME", &sb.home);
    let out = run_with_stdin(owner, b"");
    assert_eq!(stdout(&out), "args=read op://a/b/c\nvar=\n", "stderr: {}", stderr(&out));

    // The same call inside Claude Code never reaches it.
    let calls_before = sb.stub_calls().len();
    let mut agent = Command::new(bin.join("op"));
    agent
        .args(["read", "op://a/b/c"])
        .env("CLAUDECODE", "1")
        .env("CLAUDE_CODE_CHILD_SESSION", "1")
        .env_remove("SESAM_REAL_OP")
        .env("PATH", &path)
        .env("HOME", &sb.home)
        .env("SESAM_HOME", &sb.sesam_home)
        .current_dir(&sb.home);
    let out = run_with_stdin(agent, b"");
    assert_ne!(out.status.code(), Some(0));
    assert_eq!(sb.stub_calls().len(), calls_before, "the real op was run from inside Claude Code");
}

#[test]
fn refuses_when_another_op_is_already_there() {
    let sb = sandbox();
    write_settings(&sb, SETTINGS);
    let bin = sb.home.join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("op"), "#!/bin/sh\necho someone else's op\n").unwrap();
    let mut console = ScriptedConsole::answering(&[]);

    let code = install(&opts(&sb), &mut console);

    assert_ne!(code, 0);
    assert!(console.questions.is_empty());
    assert!(console.text().contains("already"), "{}", console.text());
    assert_eq!(fs::read_to_string(bin.join("op")).unwrap(), "#!/bin/sh\necho someone else's op\n");
    assert!(!bin.join("sesam").exists());
    assert_eq!(fs::read_to_string(settings_file(&sb)).unwrap(), SETTINGS);
}

#[test]
fn refuses_without_a_real_op() {
    let sb = sandbox();
    let mut without = opts(&sb);
    without.real_op = None;
    let mut console = ScriptedConsole::answering(&[]);

    assert_ne!(install(&without, &mut console), 0);
    assert!(console.questions.is_empty());
    assert!(nothing_installed(&sb));
    assert!(!settings_file(&sb).exists());
}

#[test]
fn refuses_on_invalid_settings_json() {
    let sb = sandbox();
    write_settings(&sb, "{ not json");
    let mut console = ScriptedConsole::answering(&[]);

    assert_ne!(install(&opts(&sb), &mut console), 0);
    assert!(console.questions.is_empty());
    assert!(nothing_installed(&sb));
    assert_eq!(fs::read_to_string(settings_file(&sb)).unwrap(), "{ not json");

    // A settings file that is valid JSON but not an object is refused too.
    write_settings(&sb, "[1, 2]");
    let mut console = ScriptedConsole::answering(&[]);
    assert_ne!(install(&opts(&sb), &mut console), 0);
    assert!(nothing_installed(&sb));
}

#[test]
fn refuses_in_agent_session_and_without_a_terminal() {
    let sb = sandbox();

    let mut inside = opts(&sb);
    inside.in_agent_session = true;
    let mut console = ScriptedConsole::answering(&[]);
    assert_eq!(install(&inside, &mut console), 64);
    assert_eq!(console.lines, ["sesam: install must be run by the owner, outside an agent session."]);

    let mut console = ScriptedConsole::answering(&[]);
    console.terminal = false;
    assert_eq!(install(&opts(&sb), &mut console), 64);
    assert_eq!(console.lines, ["sesam: install needs an interactive terminal."]);

    let mut console = ScriptedConsole::answering(&[]);
    assert_eq!(uninstall(&sb.home, &sb.paths(), true, &mut console), 64);
    assert!(nothing_installed(&sb));

    // The binary fills those in from its own environment.
    let mut cmd = sb.sesam();
    cmd.arg("install").env("CLAUDECODE", "1").stdin(Stdio::null());
    let out = cmd.output().unwrap();
    assert_eq!(out.status.code(), Some(64));
    assert_eq!(stderr(&out), "sesam: install must be run by the owner, outside an agent session.\n");
    let mut cmd = sb.sesam();
    cmd.arg("uninstall").stdin(Stdio::null());
    assert_eq!(cmd.output().unwrap().status.code(), Some(64));
    assert!(nothing_installed(&sb));
}

#[test]
fn answering_no_changes_nothing() {
    let sb = sandbox();
    write_settings(&sb, SETTINGS);
    let mut console = ScriptedConsole::answering(&[false]);

    assert_eq!(install(&opts(&sb), &mut console), 0);

    assert_eq!(console.lines.last().unwrap(), "Nothing was changed.");
    assert!(nothing_installed(&sb));
    assert_eq!(fs::read_to_string(settings_file(&sb)).unwrap(), SETTINGS);
    assert!(!sb.home.join(".claude/settings.json.sesam-backup").exists());
}

#[test]
fn a_hand_over_that_does_not_work_is_undone() {
    let sb = sandbox();
    write_settings(&sb, SETTINGS);
    // The "real op" is not called op, so the installed op cannot find it
    // on the PATH the check uses.
    let odd = sb.home.join("odd");
    fs::create_dir_all(&odd).unwrap();
    fs::copy(sb.realbin.join("op"), odd.join("op-real")).unwrap();
    let mut broken = opts(&sb);
    broken.real_op = Some(odd.join("op-real"));
    let mut console = ScriptedConsole::answering(&[true]);

    let code = install(&broken, &mut console);

    assert_eq!(code, 70, "{}", console.text());
    assert!(console.lines.last().unwrap().starts_with("sesam: "), "{}", console.text());
    assert!(fs::symlink_metadata(sb.home.join(".local/bin/op")).is_err(), "the link was left behind");
    assert!(!skill_dir(&sb).exists(), "the skill was left behind");
    let original: Value = serde_json::from_str(SETTINGS).unwrap();
    assert_eq!(settings(&sb), original);
}

#[test]
fn an_installed_op_that_cannot_be_started_says_why() {
    let sb = sandbox();
    // A script whose interpreter is missing: its copy cannot be started.
    let unstartable = sb.home.join("unstartable");
    fs::write(&unstartable, "#!/nonexistent/interpreter\n").unwrap();
    let mut broken = opts(&sb);
    broken.exe = unstartable;
    let mut console = ScriptedConsole::answering(&[true]);

    let code = install(&broken, &mut console);

    assert_eq!(code, 70, "{}", console.text());
    assert_eq!(
        console.lines.last().unwrap(),
        "sesam: the installed op could not be started: No such file or directory (os error 2). \
         The link and the hook were taken out again."
    );
    assert!(fs::symlink_metadata(sb.home.join(".local/bin/op")).is_err(), "the link was left behind");
}

#[test]
fn uninstall_removes_only_what_install_added() {
    let sb = sandbox();
    write_settings(&sb, SETTINGS);
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());
    fs::create_dir_all(sb.sesam_home.join("config")).unwrap();
    fs::write(sb.sesam_home.join("config/projects.json"), "{}").unwrap();

    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(uninstall(&sb.home, &sb.paths(), false, &mut console), 0, "{}", console.text());

    assert!(nothing_installed(&sb));
    let original: Value = serde_json::from_str(SETTINGS).unwrap();
    assert_eq!(settings(&sb), original);
    assert!(sb.sesam_home.join("config/projects.json").exists());

    // Someone else's op is not ours to remove.
    let bin = sb.home.join(".local/bin");
    fs::write(bin.join("op"), "not sesam").unwrap();
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(uninstall(&sb.home, &sb.paths(), false, &mut console), 0);
    assert_eq!(fs::read_to_string(bin.join("op")).unwrap(), "not sesam");

    // Answering no leaves an installation alone.
    fs::remove_file(bin.join("op")).unwrap();
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut console), 0);
    let mut console = ScriptedConsole::answering(&[false]);
    assert_eq!(uninstall(&sb.home, &sb.paths(), false, &mut console), 0);
    assert!(bin.join("sesam").exists());
}

#[test]
fn a_reinstall_that_fails_the_check_takes_the_link_out() {
    // If op through sesam does not answer like the real op, the owner's op
    // is broken for as long as the link is there, whoever made the link.
    let sb = sandbox();
    write_settings(&sb, SETTINGS);
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());

    let odd = sb.home.join("odd");
    fs::create_dir_all(&odd).unwrap();
    fs::copy(sb.realbin.join("op"), odd.join("op-real")).unwrap();
    let mut broken = opts(&sb);
    broken.real_op = Some(odd.join("op-real"));
    let mut console = ScriptedConsole::answering(&[true]);

    let code = install(&broken, &mut console);

    assert_eq!(code, 70, "{}", console.text());
    assert!(fs::symlink_metadata(sb.home.join(".local/bin/op")).is_err(), "the link is still there");
    let last = console.lines.last().unwrap();
    assert!(last.starts_with("sesam: the installed op did not answer like the real op"), "{last}");
    // The hook was there before this run and is harmless without the link:
    // it stays, and the message does not claim otherwise.
    assert!(!last.contains("hook"), "{last}");
    assert_eq!(settings(&sb)["hooks"]["SessionStart"][1], our_entry(&sb));
}

#[test]
fn install_gives_other_agents_a_skill_and_uninstall_takes_it_away() {
    let sb = sandbox();
    let someone_elses = sb.home.join(".agents/skills/other/SKILL.md");
    fs::create_dir_all(someone_elses.parent().unwrap()).unwrap();
    fs::write(&someone_elses, "---\nname: other\n---\n").unwrap();

    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());

    let text = fs::read_to_string(skill_dir(&sb).join("SKILL.md")).expect("the skill");
    let (name, description) = front_matter(&text);
    assert_eq!(name.as_deref(), Some("sesam"));
    assert!(description.is_some_and(|text| text.len() > 20), "{text}");

    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(uninstall(&sb.home, &sb.paths(), false, &mut console), 0, "{}", console.text());
    assert!(!skill_dir(&sb).exists());
    assert!(someone_elses.exists());
}

#[test]
fn a_reinstall_does_not_promise_a_hook_or_backup_it_will_not_make() {
    let sb = sandbox();
    write_settings(&sb, SETTINGS);
    let mut first = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut first), 0, "{}", first.text());
    let backup = sb.home.join(".claude/settings.json.sesam-backup");
    let backup_before = fs::read_to_string(&backup).unwrap();

    let mut again = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut again), 0, "{}", again.text());

    let text = again.text();
    assert!(!text.contains("SessionStart hook to"), "{text}");
    assert!(!text.contains("sesam-backup"), "{text}");
    assert!(text.contains("\n  keep  the SessionStart hook in ~/.claude/settings.json (already there)\n"), "{text}");
    assert_eq!(fs::read_to_string(&backup).unwrap(), backup_before);
}

/// Where ~/.claude/settings.json points when it is kept in a dotfiles
/// repository, relative as GNU Stow makes it.
const DOTFILES_LINK: &str = "../dotfiles/claude/settings.json";

/// Link ~/.claude/settings.json into a dotfiles repository, and return the
/// file it points at, which is not made.
fn settings_in_dotfiles(sb: &Sandbox) -> PathBuf {
    let kept = sb.home.join("dotfiles/claude/settings.json");
    fs::create_dir_all(kept.parent().unwrap()).unwrap();
    fs::create_dir_all(sb.home.join(".claude")).unwrap();
    std::os::unix::fs::symlink(DOTFILES_LINK, settings_file(sb)).unwrap();
    kept
}

#[test]
fn install_and_uninstall_keep_a_linked_settings_file_linked() {
    let sb = sandbox();
    let kept = settings_in_dotfiles(&sb);
    fs::write(&kept, SETTINGS).unwrap();

    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());

    // The hook goes into the file in the repository, through the link.
    assert_eq!(fs::read_link(settings_file(&sb)).unwrap(), PathBuf::from(DOTFILES_LINK));
    let hooked: Value = serde_json::from_str(&fs::read_to_string(&kept).unwrap()).unwrap();
    assert_eq!(hooked["hooks"]["SessionStart"][1], our_entry(&sb));
    assert_eq!(fs::read_to_string(sb.home.join(".claude/settings.json.sesam-backup")).unwrap(), SETTINGS);

    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(uninstall(&sb.home, &sb.paths(), false, &mut console), 0, "{}", console.text());

    assert_eq!(fs::read_link(settings_file(&sb)).unwrap(), PathBuf::from(DOTFILES_LINK));
    let unhooked: Value = serde_json::from_str(&fs::read_to_string(&kept).unwrap()).unwrap();
    assert_eq!(unhooked, serde_json::from_str::<Value>(SETTINGS).unwrap());
}

#[test]
fn install_makes_the_file_a_settings_link_points_at() {
    let sb = sandbox();
    let kept = settings_in_dotfiles(&sb);

    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());

    assert_eq!(fs::read_link(settings_file(&sb)).unwrap(), PathBuf::from(DOTFILES_LINK));
    let hooked: Value = serde_json::from_str(&fs::read_to_string(&kept).unwrap()).unwrap();
    assert_eq!(hooked["hooks"]["SessionStart"][0], our_entry(&sb));
}

#[test]
fn install_follows_a_settings_link_to_another_link() {
    let sb = sandbox();
    let kept = sb.home.join("dotfiles/claude/settings.json");
    fs::create_dir_all(kept.parent().unwrap()).unwrap();
    fs::write(&kept, SETTINGS).unwrap();
    // An absolute link to a relative one, which leads to the file.
    let middle = sb.home.join(".config/claude-settings.json");
    fs::create_dir_all(middle.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("../dotfiles/claude/settings.json", &middle).unwrap();
    fs::create_dir_all(sb.home.join(".claude")).unwrap();
    std::os::unix::fs::symlink(&middle, settings_file(&sb)).unwrap();
    let mut console = ScriptedConsole::answering(&[true]);

    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());

    assert_eq!(fs::read_link(settings_file(&sb)).unwrap(), middle);
    assert_eq!(fs::read_link(&middle).unwrap(), PathBuf::from("../dotfiles/claude/settings.json"));
    let hooked: Value = serde_json::from_str(&fs::read_to_string(&kept).unwrap()).unwrap();
    assert_eq!(hooked["hooks"]["SessionStart"][1], our_entry(&sb));
}

#[test]
fn install_does_not_make_the_folder_a_settings_link_points_into() {
    let sb = sandbox();
    fs::create_dir_all(sb.home.join(".claude")).unwrap();
    // The repository was moved, or is on a volume that is not mounted.
    let gone = "../gone/claude/settings.json";
    std::os::unix::fs::symlink(gone, settings_file(&sb)).unwrap();
    let mut console = ScriptedConsole::answering(&[true]);

    assert_eq!(install(&opts(&sb), &mut console), 70, "{}", console.text());

    let last = console.lines.last().unwrap();
    assert!(last.starts_with("sesam: ~/.claude/settings.json could not be written: "), "{last}");
    assert!(last.ends_with(". The link was taken out again."), "{last}");
    assert!(!sb.home.join("gone").exists(), "the missing folder was made");
    assert_eq!(fs::read_link(settings_file(&sb)).unwrap(), PathBuf::from(gone));
}

#[test]
fn a_failed_check_leaves_a_settings_link_as_it_was() {
    let sb = sandbox();
    let kept = settings_in_dotfiles(&sb);
    // The "real op" is not called op, so the installed op cannot find it
    // on the PATH the check uses.
    let odd = sb.home.join("odd");
    fs::create_dir_all(&odd).unwrap();
    fs::copy(sb.realbin.join("op"), odd.join("op-real")).unwrap();
    let mut broken = opts(&sb);
    broken.real_op = Some(odd.join("op-real"));
    let mut console = ScriptedConsole::answering(&[true]);

    assert_eq!(install(&broken, &mut console), 70, "{}", console.text());

    // The file the link points at was not there, so it is not there now.
    assert_eq!(fs::read_link(settings_file(&sb)).unwrap(), PathBuf::from(DOTFILES_LINK));
    assert!(fs::symlink_metadata(&kept).is_err(), "the hooked file was left behind");
}

const LOG_IN_AGAIN: &str =
    "Installed. Log in again so that agents reach sesam's op, then run `sesam unlock` when agents need secrets.";

/// How the owner can tell that the drop-in took effect, and what to do when
/// the session does not read it.
const CHECK_AFTER_LOGIN: &str = "Note: after you log in again, `command -v op` should show the op in \
                                 ~/.local/share/sesam/bin. If it shows another, your session does not read \
                                 ~/.config/uwsm/env.d: put ~/.local/share/sesam/bin first on your PATH yourself.";

const INSTALLED: &str =
    "Installed. New agent sessions use it from now on; run `sesam unlock` when agents need secrets.";

#[test]
fn install_on_omarchy_puts_op_in_its_own_directory() {
    let sb = sandbox();
    write_settings(&sb, SETTINGS);
    let mut console = ScriptedConsole::answering(&[true]);

    let code = install(&omarchy_opts(&sb), &mut console);

    assert_eq!(code, 0, "{}", console.text());
    assert_eq!(fs::read_link(own_op(&sb)).unwrap(), sb.home.join(".local/bin/sesam"));
    assert!(fs::symlink_metadata(sb.home.join(".local/bin/op")).is_err(), "~/.local/bin/op was made");
    assert_eq!(
        fs::read_to_string(dropin(&sb)).unwrap(),
        "# Put sesam's op ahead of the real one, written by `sesam install`.\n\
         export PATH=\"$HOME/.local/share/sesam/bin:$PATH\"\n"
    );
    assert_eq!(settings(&sb)["hooks"]["SessionStart"][1], our_entry(&sb));

    let text = console.text();
    assert!(text.contains("\n  link  ~/.local/share/sesam/bin/op to sesam\n"), "{text}");
    assert!(
        text.contains("\n  add   ~/.config/uwsm/env.d/50-sesam, so that op finds sesam first from your next login\n"),
        "{text}"
    );
    assert!(!text.contains("is not ahead of"), "{text}");
    assert!(console.lines.iter().any(|line| line == CHECK_AFTER_LOGIN), "{text}");
    assert_eq!(console.lines.last().unwrap(), LOG_IN_AGAIN);
}

#[test]
fn sesams_op_in_its_own_directory_answers_agents() {
    let sb = sandbox();
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&omarchy_opts(&sb), &mut console), 0, "{}", console.text());
    let project = sb.project_with_manifest("p");

    let mut cmd = sb.command(own_op(&sb));
    cmd.args(["read", support::TOKEN_REF]).current_dir(&project).env("CLAUDECODE", "1").env("SESAM_REASON", "test");
    let out = cmd.output().unwrap();

    assert_eq!(out.status.code(), Some(69), "stderr: {}", stderr(&out));
    assert!(stderr(&out).starts_with("sesam: locked: "), "{}", stderr(&out));
}

#[test]
fn a_reinstall_on_omarchy_keeps_what_is_there() {
    let sb = sandbox();
    let mut first = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&omarchy_opts(&sb), &mut first), 0, "{}", first.text());

    // After a new login the drop-in has put sesam's own directory first.
    let own_dir = sb.home.join(".local/share/sesam/bin");
    let bin = sb.home.join(".local/bin");
    let mut again_opts = omarchy_opts(&sb);
    again_opts.path = Some(format!("{}:{}:{}", own_dir.display(), sb.realbin.display(), bin.display()).into());
    let mut again = ScriptedConsole::answering(&[true]);

    assert_eq!(install(&again_opts, &mut again), 0, "{}", again.text());
    assert!(again.text().contains("\n  keep  ~/.config/uwsm/env.d/50-sesam (already there)\n"), "{}", again.text());
    assert_eq!(fs::read_to_string(dropin(&sb)).unwrap(), UWSM_DROPIN);
    assert_eq!(fs::read_link(own_op(&sb)).unwrap(), sb.home.join(".local/bin/sesam"));
    assert_eq!(settings(&sb)["hooks"]["SessionStart"].as_array().unwrap(), &[our_entry(&sb)]);
    // The drop-in already took effect: no new login is needed.
    assert_eq!(again.lines.last().unwrap(), INSTALLED, "{}", again.text());
    assert!(!again.lines.iter().any(|line| line == CHECK_AFTER_LOGIN), "{}", again.text());
}

#[test]
fn install_on_omarchy_refuses_a_dropin_that_is_not_ours() {
    let sb = sandbox();
    fs::create_dir_all(dropin(&sb).parent().unwrap()).unwrap();
    fs::write(dropin(&sb), "export FOO=1\n").unwrap();
    let mut console = ScriptedConsole::answering(&[true]);

    let code = install(&omarchy_opts(&sb), &mut console);

    assert_eq!(code, 70, "{}", console.text());
    assert_eq!(
        console.lines.last().unwrap(),
        "sesam: ~/.config/uwsm/env.d/50-sesam already exists and is not sesam's. Nothing was changed."
    );
    assert!(console.questions.is_empty());
    assert_eq!(fs::read_to_string(dropin(&sb)).unwrap(), "export FOO=1\n");
    assert!(nothing_installed(&sb));
    assert!(fs::symlink_metadata(own_op(&sb)).is_err());
}

#[test]
fn install_on_omarchy_refuses_an_op_that_is_not_ours() {
    let sb = sandbox();
    fs::create_dir_all(own_op(&sb).parent().unwrap()).unwrap();
    fs::write(own_op(&sb), "#!/bin/sh\necho someone else's op\n").unwrap();
    let mut console = ScriptedConsole::answering(&[true]);

    let code = install(&omarchy_opts(&sb), &mut console);

    assert_eq!(code, 70, "{}", console.text());
    assert_eq!(
        console.lines.last().unwrap(),
        "sesam: ~/.local/share/sesam/bin/op already exists and is not sesam's. Nothing was changed."
    );
    assert!(console.questions.is_empty());
    assert_eq!(fs::read_to_string(own_op(&sb)).unwrap(), "#!/bin/sh\necho someone else's op\n");
    assert!(!dropin(&sb).exists());
    assert!(nothing_installed(&sb));
}

#[test]
fn a_failed_check_on_omarchy_takes_link_and_dropin_out() {
    let sb = sandbox();
    write_settings(&sb, SETTINGS);
    // The "real op" is not called op, so the installed op cannot find it
    // on the PATH the check uses.
    let odd = sb.home.join("odd");
    fs::create_dir_all(&odd).unwrap();
    fs::copy(sb.realbin.join("op"), odd.join("op-real")).unwrap();
    let mut broken = omarchy_opts(&sb);
    broken.real_op = Some(odd.join("op-real"));
    broken.path = Some(format!("{}:{}", odd.display(), sb.home.join(".local/bin").display()).into());
    let mut console = ScriptedConsole::answering(&[true]);

    let code = install(&broken, &mut console);

    assert_eq!(code, 70, "{}", console.text());
    assert!(
        console.lines.last().unwrap().starts_with("sesam: the installed op did not answer like the real op"),
        "{}",
        console.text()
    );
    assert!(fs::symlink_metadata(own_op(&sb)).is_err(), "the link was left behind");
    assert!(!dropin(&sb).exists(), "the drop-in was left behind");
    assert!(!sb.home.join(".local/share/sesam").exists(), "an empty directory was left behind");
    assert!(!sb.home.join(".config/uwsm").exists(), "an empty directory was left behind");
    assert!(!skill_dir(&sb).exists(), "the skill was left behind");
    let original: Value = serde_json::from_str(SETTINGS).unwrap();
    assert_eq!(settings(&sb), original);
}

/// Root writes into a read-only directory anyway.
fn running_as_root() -> bool {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() == 0 }
}

/// Make ~/.claude read-only, so the settings can be read but not written.
fn settings_read_only(sb: &Sandbox, read_only: bool) {
    let mode = if read_only { 0o555 } else { 0o755 };
    fs::set_permissions(sb.home.join(".claude"), fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn settings_that_cannot_be_written_take_out_what_this_run_made() {
    if running_as_root() {
        return;
    }
    let sb = sandbox();
    write_settings(&sb, SETTINGS);
    settings_read_only(&sb, true);
    let mut console = ScriptedConsole::answering(&[true]);

    let code = install(&omarchy_opts(&sb), &mut console);

    settings_read_only(&sb, false);
    assert_eq!(code, 70, "{}", console.text());
    let last = console.lines.last().unwrap();
    assert!(last.starts_with("sesam: ~/.claude/settings.json could not be written: "), "{last}");
    assert!(last.ends_with(". The link and the drop-in were taken out again."), "{last}");
    assert!(fs::symlink_metadata(own_op(&sb)).is_err(), "the link was left behind");
    assert!(!dropin(&sb).exists(), "the drop-in was left behind");
    assert!(!sb.home.join(".local/share/sesam").exists(), "an empty directory was left behind");
    assert!(!sb.home.join(".config/uwsm").exists(), "an empty directory was left behind");
    let original: Value = serde_json::from_str(SETTINGS).unwrap();
    assert_eq!(settings(&sb), original);
}

#[test]
fn settings_that_cannot_be_written_keep_what_was_already_there() {
    if running_as_root() {
        return;
    }
    let sb = sandbox();
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&omarchy_opts(&sb), &mut console), 0, "{}", console.text());
    // The hook was taken out by hand since.
    write_settings(&sb, SETTINGS);
    settings_read_only(&sb, true);
    let mut console = ScriptedConsole::answering(&[true]);

    let code = install(&omarchy_opts(&sb), &mut console);

    settings_read_only(&sb, false);
    assert_eq!(code, 70, "{}", console.text());
    let last = console.lines.last().unwrap();
    assert!(last.starts_with("sesam: ~/.claude/settings.json could not be written: "), "{last}");
    assert!(!last.contains("taken out again"), "{last}");
    assert_eq!(fs::read_link(own_op(&sb)).unwrap(), sb.home.join(".local/bin/sesam"));
    assert_eq!(fs::read_to_string(dropin(&sb)).unwrap(), UWSM_DROPIN);
}

#[test]
fn uninstall_keeps_the_program_while_the_hook_cannot_be_removed() {
    // The hook runs ~/.local/bin/sesam. Without the program every new session
    // would run a command that is gone, and `sesam uninstall` could not be
    // run again to take the hook out.
    if running_as_root() {
        return;
    }
    let sb = sandbox();
    write_settings(&sb, SETTINGS);
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());
    settings_read_only(&sb, true);
    let mut console = ScriptedConsole::answering(&[true]);

    let code = uninstall(&sb.home, &sb.paths(), false, &mut console);

    settings_read_only(&sb, false);
    assert_eq!(code, 70, "{}", console.text());
    assert!(sb.home.join(".local/bin/sesam").exists(), "the program the hook runs was removed");
    assert_eq!(settings(&sb)["hooks"]["SessionStart"][1], our_entry(&sb));
    assert_eq!(
        console.lines.last().unwrap(),
        "sesam: not everything could be removed, so ~/.local/bin/sesam stays. \
         Run `sesam uninstall` again to see what is left."
    );
    // What could be removed is gone.
    assert!(fs::symlink_metadata(sb.home.join(".local/bin/op")).is_err(), "the link was left behind");
    assert!(!skill_dir(&sb).exists(), "the skill was left behind");

    // Once the settings can be written, uninstall finishes the job.
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(uninstall(&sb.home, &sb.paths(), false, &mut console), 0, "{}", console.text());
    assert!(nothing_installed(&sb));
    let original: Value = serde_json::from_str(SETTINGS).unwrap();
    assert_eq!(settings(&sb), original);
}

#[test]
fn uninstall_keeps_the_program_while_the_settings_cannot_be_read() {
    // A hand edit gone wrong: settings that are no longer JSON may still hold
    // the hook, which runs ~/.local/bin/sesam again once the file is mended.
    let sb = sandbox();
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());
    let installed = fs::read_to_string(settings_file(&sb)).unwrap();
    write_settings(&sb, &installed.replacen('{', "{\n  // my own note", 1));
    let mut console = ScriptedConsole::answering(&[true]);

    let code = uninstall(&sb.home, &sb.paths(), false, &mut console);

    assert_eq!(code, 70, "{}", console.text());
    assert!(sb.home.join(".local/bin/sesam").exists(), "the program the hook may run was removed");
    let text = console.text();
    assert!(
        text.contains(
            "\n  keep    ~/.local/bin/sesam, which the hook may still run: ~/.claude/settings.json is not valid JSON ("
        ),
        "{text}"
    );
    assert!(!text.contains("remove  ~/.local/bin/sesam"), "{text}");
    assert!(fs::symlink_metadata(sb.home.join(".local/bin/op")).is_err(), "the link was left behind");

    // Once the settings are mended, uninstall finishes the job.
    write_settings(&sb, &installed);
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(uninstall(&sb.home, &sb.paths(), false, &mut console), 0, "{}", console.text());
    assert!(nothing_installed(&sb));
    assert_eq!(settings(&sb), json!({}));
}

/// What uninstall shows, before it asks, when a background process may run.
const LOCK_LINE: &str = "  lock    what is unlocked, as `sesam lock` does";

/// What uninstall says when the background process does not confirm the lock.
const NOT_CONFIRMED: &str = "sesam: the background process did not confirm the lock. \
     It may hold values until the unlock ends; run `sesam lock`, or end the `sesam daemon` process.";

#[test]
fn uninstall_locks_what_is_unlocked() {
    // A background process that kept running would hold the values and
    // answer on its socket until the unlock ends, with sesam gone.
    let sb = sandbox();
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());
    sb.load(HOUR, fixture("p1"));
    let mut console = ScriptedConsole::answering(&[true]);

    assert_eq!(uninstall(&sb.home, &sb.paths(), false, &mut console), 0, "{}", console.text());

    // The owner is told before being asked.
    let lock = console.lines.iter().position(|line| line == LOCK_LINE);
    let ask = console.lines.iter().position(|line| line == "Proceed? [y/n]");
    assert!(lock.is_some() && lock < ask, "{}", console.text());
    // Once the values are wiped, the background process stops.
    let deadline = Instant::now() + Duration::from_secs(2);
    while sb.paths().socket().exists() {
        assert!(Instant::now() < deadline, "the background process still runs");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(sb.request(&Request::Status), Err(Code::Locked));
    assert!(nothing_installed(&sb));
}

/// A background process on the sandbox's socket that takes each request and
/// hangs up without confirming it.
fn background_process_that_does_not_confirm(sb: &Sandbox) {
    fs::create_dir_all(&sb.paths().state_dir).unwrap();
    let listener = UnixListener::bind(sb.paths().socket()).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = BufReader::new(&stream).read_line(&mut String::new());
        }
    });
}

#[test]
fn uninstall_keeps_the_program_while_the_lock_is_not_confirmed() {
    // The values may still be held, and `sesam lock` is how they go.
    let sb = sandbox();
    write_settings(&sb, SETTINGS);
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());
    background_process_that_does_not_confirm(&sb);
    let mut console = ScriptedConsole::answering(&[true]);

    let code = uninstall(&sb.home, &sb.paths(), false, &mut console);

    assert_eq!(code, 70, "{}", console.text());
    assert!(console.lines.iter().any(|line| line == LOCK_LINE), "{}", console.text());
    assert!(sb.home.join(".local/bin/sesam").exists(), "the program `sesam lock` needs was removed");
    assert_eq!(
        console.lines[console.lines.len() - 2..],
        [
            NOT_CONFIRMED,
            "sesam: ~/.local/bin/sesam stays, so that `sesam lock` can be run. \
             Once it is locked, run `sesam uninstall` again.",
        ]
    );
    // Everything else went: `op` is the real one again.
    assert!(fs::symlink_metadata(sb.home.join(".local/bin/op")).is_err(), "the link was left behind");
    assert!(!skill_dir(&sb).exists(), "the skill was left behind");
    let original: Value = serde_json::from_str(SETTINGS).unwrap();
    assert_eq!(settings(&sb), original);

    // Once nothing runs any more, uninstall finishes the job.
    fs::remove_file(sb.paths().socket()).unwrap();
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(uninstall(&sb.home, &sb.paths(), false, &mut console), 0, "{}", console.text());
    assert!(!console.lines.iter().any(|line| line == LOCK_LINE), "{}", console.text());
    assert!(nothing_installed(&sb));
}

#[test]
fn an_unconfirmed_lock_and_a_hook_that_cannot_be_removed_are_both_reported() {
    if running_as_root() {
        return;
    }
    let sb = sandbox();
    write_settings(&sb, SETTINGS);
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());
    background_process_that_does_not_confirm(&sb);
    settings_read_only(&sb, true);
    let mut console = ScriptedConsole::answering(&[true]);

    let code = uninstall(&sb.home, &sb.paths(), false, &mut console);

    settings_read_only(&sb, false);
    fs::remove_file(sb.paths().socket()).unwrap();
    assert_eq!(code, 70, "{}", console.text());
    assert!(sb.home.join(".local/bin/sesam").exists(), "the program the hook runs was removed");
    assert_eq!(
        console.lines[console.lines.len() - 2..],
        [
            NOT_CONFIRMED,
            "sesam: not everything could be removed, so ~/.local/bin/sesam stays. \
             Run `sesam uninstall` again to see what is left.",
        ]
    );
}

#[test]
fn an_unconfirmed_lock_is_reported_when_the_program_is_already_gone() {
    let sb = sandbox();
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());
    fs::remove_file(sb.home.join(".local/bin/sesam")).unwrap();
    background_process_that_does_not_confirm(&sb);
    let mut console = ScriptedConsole::answering(&[true]);

    let code = uninstall(&sb.home, &sb.paths(), false, &mut console);

    fs::remove_file(sb.paths().socket()).unwrap();
    assert_eq!(code, 70, "{}", console.text());
    assert_eq!(console.lines.last().unwrap(), NOT_CONFIRMED);
    assert!(nothing_installed(&sb));
}

#[test]
fn uninstall_finishes_where_no_socket_can_be() {
    // A state directory so deep that a socket path in it is too long: no
    // background process can listen there, so nothing is held, although the
    // connect fails for another reason than a missing socket.
    let sb = sandbox();
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());
    let deep = Paths::under(&sb.sesam_home.join("d".repeat(100)));
    let mut console = ScriptedConsole::answering(&[true]);

    assert_eq!(uninstall(&sb.home, &deep, false, &mut console), 0, "{}", console.text());

    assert!(!console.lines.iter().any(|line| line == LOCK_LINE), "{}", console.text());
    assert!(nothing_installed(&sb));
}

#[test]
fn uninstall_on_omarchy_removes_link_dropin_and_directory() {
    let sb = sandbox();
    let env_d = sb.home.join(".config/uwsm/env.d");
    fs::create_dir_all(&env_d).unwrap();
    fs::write(env_d.join("50-omarchy-language"), "export LANG=nl_NL.UTF-8\n").unwrap();
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&omarchy_opts(&sb), &mut console), 0, "{}", console.text());

    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(uninstall(&sb.home, &sb.paths(), false, &mut console), 0, "{}", console.text());

    let text = console.text();
    assert!(text.contains("\n  remove  ~/.local/share/sesam/bin/op (the link to sesam)\n"), "{text}");
    assert!(text.contains("\n  remove  ~/.config/uwsm/env.d/50-sesam\n"), "{text}");
    assert!(fs::symlink_metadata(own_op(&sb)).is_err());
    assert!(!dropin(&sb).exists());
    assert!(!sb.home.join(".local/share/sesam").exists());
    assert!(nothing_installed(&sb));
    assert_eq!(fs::read_to_string(env_d.join("50-omarchy-language")).unwrap(), "export LANG=nl_NL.UTF-8\n");
}

#[test]
fn without_uwsm_a_late_local_bin_only_gets_the_note() {
    let sb = sandbox();
    let mut plain = omarchy_opts(&sb);
    plain.uwsm = false;
    let mut console = ScriptedConsole::answering(&[true]);

    assert_eq!(install(&plain, &mut console), 0, "{}", console.text());

    assert_eq!(fs::read_link(sb.home.join(".local/bin/op")).unwrap(), PathBuf::from("sesam"));
    assert!(fs::symlink_metadata(own_op(&sb)).is_err());
    assert!(!dropin(&sb).exists());
    assert!(console.text().contains("is not ahead of"), "{}", console.text());
}

#[test]
fn uwsm_counts_only_when_it_runs_the_session() {
    let sb = sandbox();
    let dir = |name: &str, script: &str| {
        let dir = sb.home.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("uwsm"), script).unwrap();
        fs::set_permissions(dir.join("uwsm"), fs::Permissions::from_mode(0o755)).unwrap();
        dir
    };
    // uwsm answers `check is-active` with 0 while it runs the session.
    let running = dir("running", "#!/bin/sh\n[ \"$*\" = \"check is-active\" ]\n");
    let idle = dir("idle", "#!/bin/sh\nexit 1\n");
    let without = sb.home.join("without");
    fs::create_dir_all(&without).unwrap();

    assert!(uwsm_runs_the_session(&std::env::join_paths([&without, &running]).unwrap()));
    assert!(!uwsm_runs_the_session(idle.as_os_str()));
    // As a shell would: the first uwsm on the PATH answers.
    assert!(!uwsm_runs_the_session(&std::env::join_paths([&idle, &running]).unwrap()));
    assert!(!uwsm_runs_the_session(without.as_os_str()));
    fs::set_permissions(running.join("uwsm"), fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!uwsm_runs_the_session(&std::env::join_paths([&without, &running]).unwrap()));
}
