//! Outside Claude Code, `op` must behave exactly like the real `op`.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use support::{run_with_stdin, stderr, stdout, Sandbox};

#[test]
fn outside_claude_code_runs_the_real_op_with_same_args_stdin_env_and_status() {
    let sb = Sandbox::new();
    let mut cmd = sb.op();
    cmd.args(["read", "op://a/b/c"])
        .env("FAKE_OP_ECHO", "1")
        .env("HANDOVER_PROBE", "x")
        .env("FAKE_OP_EXIT", "3");
    let out = run_with_stdin(cmd, b"hello");

    assert_eq!(stdout(&out), "args=read op://a/b/c\nvar=x\nhello");
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(sb.stub_calls(), ["read op://a/b/c"]);
}

#[test]
fn hand_over_needs_no_sesam_files() {
    let sb = Sandbox::new();
    let locked = sb.dir.path().join("locked-home");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

    let mut cmd = sb.op();
    cmd.arg("whoami")
        .env("SESAM_HOME", sb.dir.path().join("does/not/exist"))
        .env("HOME", &locked)
        .env("FAKE_OP_ECHO", "1");
    let out = run_with_stdin(cmd, b"");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();

    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "args=whoami\nvar=\n");
}

#[test]
fn path_search_skips_itself() {
    let sb = Sandbox::new();
    let mut cmd = sb.op();
    cmd.arg("vault")
        .env_remove("SESAM_REAL_OP")
        .env("PATH", format!("{}:{}", sb.bin.display(), sb.realbin.display()))
        .env("FAKE_OP_ECHO", "1");
    let out = run_with_stdin(cmd, b"");

    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "args=vault\nvar=\n");
}

#[test]
fn no_real_op_exits_127() {
    let sb = Sandbox::new();
    let mut cmd = sb.op();
    cmd.arg("vault")
        .env_remove("SESAM_REAL_OP")
        .env("PATH", sb.bin.display().to_string());
    let out = run_with_stdin(cmd, b"");

    assert_eq!(out.status.code(), Some(127));
    assert_eq!(stderr(&out), "sesam: real op not found\n");
}

#[test]
fn in_agent_session_never_runs_the_real_op() {
    let sb = Sandbox::new();
    let mut cmd = sb.op();
    cmd.args(["whoami"]).env("CLAUDECODE", "1");
    let out = run_with_stdin(cmd, b"");

    assert_eq!(out.status.code(), Some(64));
    assert!(sb.stub_calls().is_empty(), "the real op was run: {:?}", sb.stub_calls());
}

#[test]
fn the_agent_marker_counts_as_inside_an_agent_session() {
    // A program an agent starts outside Claude Code's own shell (another
    // terminal) does not carry CLAUDECODE; SESAM_AGENT marks it instead.
    let sb = Sandbox::new();
    let mut cmd = sb.op();
    cmd.args(["whoami"]).env("SESAM_AGENT", "1");
    let out = run_with_stdin(cmd, b"");

    assert_eq!(out.status.code(), Some(64));
    assert!(sb.stub_calls().is_empty(), "the real op was run: {:?}", sb.stub_calls());

    // And such a call must say why, like any agent's shell command.
    let mut cmd = sb.op();
    cmd.args(["read", "op://Private/A/token"]).env("SESAM_AGENT", "1");
    assert_eq!(run_with_stdin(cmd, b"").status.code(), Some(65));
    assert!(sb.stub_calls().is_empty());
}

/// How each supported agent marks the commands its shell tool runs.
const AGENT_MARKS: [(&str, &str); 5] = [
    ("CODEX_THREAD_ID", "019a1f2e-7c41-7b52-9e0d-3c5d1a2b4f60"),
    ("OPENCODE", "1"),
    ("GROK_AGENT", "1"),
    ("PI_CODING_AGENT", "true"),
    ("AI_AGENT", "some-agent"),
];

#[test]
fn every_supported_agent_mark_keeps_the_real_op_from_running() {
    for (name, value) in AGENT_MARKS {
        let sb = Sandbox::new();
        let mut cmd = sb.op();
        cmd.args(["whoami"]).env(name, value);
        let out = run_with_stdin(cmd, b"");

        assert_eq!(out.status.code(), Some(64), "{name}={value}: {}", stderr(&out));
        assert!(sb.stub_calls().is_empty(), "{name}={value}: the real op was run");
    }
}

#[test]
fn an_agent_shell_command_outside_claude_code_must_say_why() {
    for (name, value) in AGENT_MARKS {
        let sb = Sandbox::new();
        let mut cmd = sb.op();
        cmd.args(["read", "op://Private/A/token"]).env(name, value);
        let out = run_with_stdin(cmd, b"");

        assert_eq!(out.status.code(), Some(65), "{name}={value}: {}", stderr(&out));
        assert!(sb.stub_calls().is_empty());
    }
}

#[test]
fn a_grok_agent_profile_name_is_not_a_mark() {
    // People set GROK_AGENT to pick a profile; only grok's own value 1 marks
    // its shell tool. The owner's `op` must still reach 1Password.
    let sb = Sandbox::new();
    let mut cmd = sb.op();
    cmd.args(["whoami"]).env("GROK_AGENT", "reviewer").env("FAKE_OP_ECHO", "1");
    let out = run_with_stdin(cmd, b"");

    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(sb.stub_calls(), ["whoami"]);
}
