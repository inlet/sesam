//! `sesam install` and `sesam uninstall`, in a throwaway home directory with
//! the stand-in as the real `op`.

mod support;

use sesam::install::{add_hook, hook_command, install, remove_hook, uninstall, InstallOpts};
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use support::{run_with_stdin, stderr, stdout, Sandbox, ScriptedConsole, SESAM_BIN};

const SETTINGS: &str = r#"{
  "model": "fable",
  "permissions": { "allow": ["Bash(git status)"] },
  "hooks": {
    "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "type": "command", "command": "/usr/local/bin/guard" }] }],
    "SessionStart": [{ "hooks": [{ "type": "command", "command": "/usr/local/bin/greet" }] }]
  },
  "zzz_last": true
}"#;

fn opts(sb: &Sandbox) -> InstallOpts {
    let bin = sb.home.join(".local/bin");
    InstallOpts {
        home: sb.home.clone(),
        exe: PathBuf::from(SESAM_BIN),
        in_agent_session: false,
        real_op: Some(sb.realbin.join("op")),
        path: Some(format!("{}:{}", bin.display(), sb.realbin.display()).into()),
    }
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
    assert_eq!(empty, json!({ "hooks": { "SessionStart": [{ "hooks": [{ "type": "command", "command": "x hook session-start" }] }] } }));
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
    let sb = Sandbox::new();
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
    assert!(text.contains("\n  add   a SessionStart hook to ~/.claude/settings.json (copy kept as settings.json.sesam-backup)\n"), "{text}");
    assert!(text.contains(&format!("Outside an agent session it hands over to {}.", sb.realbin.join("op").display())), "{text}");
    assert_eq!(console.questions, ["Proceed? [y/n]"]);

    // Installing again is harmless and does not add a second hook.
    let mut again = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut again), 0, "{}", again.text());
    assert_eq!(settings(&sb)["hooks"]["SessionStart"].as_array().unwrap().len(), 2);
}

#[test]
fn install_works_without_an_existing_settings_file() {
    let sb = Sandbox::new();
    let mut console = ScriptedConsole::answering(&[true]);

    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());
    assert_eq!(settings(&sb)["hooks"]["SessionStart"][0], our_entry(&sb));
    assert!(!sb.home.join(".claude/settings.json.sesam-backup").exists());
}

#[test]
fn installed_op_outside_claude_code_answers_like_the_real_op() {
    let sb = Sandbox::new();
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
    let sb = Sandbox::new();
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
    let sb = Sandbox::new();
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
    let sb = Sandbox::new();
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
    let sb = Sandbox::new();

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
    assert_eq!(uninstall(&sb.home, true, &mut console), 64);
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
    let sb = Sandbox::new();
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
    let sb = Sandbox::new();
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
fn uninstall_removes_only_what_install_added() {
    let sb = Sandbox::new();
    write_settings(&sb, SETTINGS);
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut console), 0, "{}", console.text());
    fs::create_dir_all(sb.sesam_home.join("config")).unwrap();
    fs::write(sb.sesam_home.join("config/projects.json"), "{}").unwrap();

    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(uninstall(&sb.home, false, &mut console), 0, "{}", console.text());

    assert!(nothing_installed(&sb));
    let original: Value = serde_json::from_str(SETTINGS).unwrap();
    assert_eq!(settings(&sb), original);
    assert!(sb.sesam_home.join("config/projects.json").exists());

    // Someone else's op is not ours to remove.
    let bin = sb.home.join(".local/bin");
    fs::write(bin.join("op"), "not sesam").unwrap();
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(uninstall(&sb.home, false, &mut console), 0);
    assert_eq!(fs::read_to_string(bin.join("op")).unwrap(), "not sesam");

    // Answering no leaves an installation alone.
    fs::remove_file(bin.join("op")).unwrap();
    let mut console = ScriptedConsole::answering(&[true]);
    assert_eq!(install(&opts(&sb), &mut console), 0);
    let mut console = ScriptedConsole::answering(&[false]);
    assert_eq!(uninstall(&sb.home, false, &mut console), 0);
    assert!(bin.join("sesam").exists());
}

#[test]
fn a_reinstall_that_fails_the_check_takes_the_link_out() {
    // If op through sesam does not answer like the real op, the owner's op
    // is broken for as long as the link is there, whoever made the link.
    let sb = Sandbox::new();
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
    let sb = Sandbox::new();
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
    assert_eq!(uninstall(&sb.home, false, &mut console), 0, "{}", console.text());
    assert!(!skill_dir(&sb).exists());
    assert!(someone_elses.exists());
}

#[test]
fn a_reinstall_does_not_promise_a_hook_or_backup_it_will_not_make() {
    let sb = Sandbox::new();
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
