//! `op read` and `op item get` inside Claude Code: answered from memory,
//! refused at once when that is not possible, and never by the real `op`.

mod support;

use sesam::log;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Output;
use std::thread::sleep;
use std::time::Duration;
use support::{fixture, stderr, stdout, version_words, Sandbox, BLOB_REF, BLOB_VALUE, TOKEN_REF};

const AVAILABLE: &str = "Available: read, run, inject, item get --format json.";

/// Run `op <args>` inside Claude Code, as an agent's shell command, in `dir`.
fn op(sb: &Sandbox, dir: &std::path::Path, reason: Option<&str>, args: &[&str]) -> Output {
    let mut cmd = sb.op_inside();
    cmd.current_dir(dir).args(args);
    if let Some(reason) = reason {
        cmd.env("SESAM_REASON", reason);
    }
    cmd.output().expect("run op")
}

#[test]
fn read_prints_the_value_and_a_newline() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");

    let out = op(&sb, &project, Some("run the tests"), &["read", TOKEN_REF]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "tok-123\n");
    assert_eq!(stderr(&out), "");
}

#[test]
fn value_with_trailing_newline_is_served_byte_for_byte() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");

    let exact = op(&sb, &project, Some("check bytes"), &["read", "-n", BLOB_REF]);
    assert_eq!(exact.stdout, BLOB_VALUE);
    let long_flag = op(&sb, &project, Some("check bytes"), &["read", "--no-newline", BLOB_REF]);
    assert_eq!(long_flag.stdout, BLOB_VALUE);

    let with_newline = op(&sb, &project, Some("check bytes"), &["read", BLOB_REF]);
    assert_eq!(with_newline.stdout, [BLOB_VALUE, b"\n"].concat());
}

#[test]
fn out_file_gets_the_value_with_private_mode() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    let target = sb.home.join("token.txt");

    let out = op(&sb, &project, Some("write it"), &["read", "--out-file", target.to_str().unwrap(), TOKEN_REF]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "");
    assert_eq!(fs::read_to_string(&target).unwrap(), "tok-123");
    assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn read_from_a_worktree_of_the_project_works() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    let worktree = sb.worktree(&project, "feature");
    fs::create_dir_all(worktree.join("deep/inside")).unwrap();

    let out = op(&sb, &worktree.join("deep/inside"), Some("from a worktree"), &["read", TOKEN_REF]);
    assert_eq!(stdout(&out), "tok-123\n", "stderr: {}", stderr(&out));
}

#[test]
fn shell_call_without_reason_exits_65() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");

    let out = op(&sb, &project, None, &["read", TOKEN_REF]);
    assert_eq!(out.status.code(), Some(65));
    assert_eq!(stdout(&out), "");
    assert_eq!(stderr(&out), "sesam: no_reason: say why you need this: SESAM_REASON=\"...\" <command>\n");

    let empty = op(&sb, &project, Some("  "), &["read", TOKEN_REF]);
    assert_eq!(empty.status.code(), Some(65));
}

#[test]
fn call_started_by_claude_code_needs_no_reason() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");

    // Claude Code starts an MCP server itself: no CLAUDE_CODE_CHILD_SESSION.
    let mut cmd = sb.op_inside();
    cmd.current_dir(&project).env_remove("CLAUDE_CODE_CHILD_SESSION").args(["read", TOKEN_REF]);
    let out = cmd.output().unwrap();

    assert_eq!(stdout(&out), "tok-123\n", "stderr: {}", stderr(&out));
    let events = log::read(&sb.paths());
    let request = events.iter().find(|e| e.event == "request").expect("a logged request");
    assert_eq!(request.reason.as_deref(), Some("(started by Claude Code)"));
    assert_eq!(request.outcome.as_deref(), Some("served"));
}

#[test]
fn locked_exits_69_and_expired_exits_75() {
    let sb = Sandbox::new();
    let project = sb.project_with_manifest("bleep");

    let locked = op(&sb, &project, Some("try"), &["read", TOKEN_REF]);
    assert_eq!(locked.status.code(), Some(69));
    assert_eq!(
        stderr(&locked),
        "sesam: locked: no secrets are unlocked. Do not wait or retry; the owner must run 'sesam unlock'.\n"
    );

    sb.load(Duration::from_secs(1), fixture(&sb.project_id(&project)));
    sleep(Duration::from_millis(1700));
    let expired = op(&sb, &project, Some("try"), &["read", TOKEN_REF]);
    assert_eq!(expired.status.code(), Some(75));
    assert_eq!(
        stderr(&expired),
        "sesam: expired: the unlock has ended. Do not wait or retry; the owner must run 'sesam unlock'.\n"
    );
    assert_eq!(stdout(&expired), "");
}

#[test]
fn unapproved_reference_exits_77_and_is_logged_with_its_reason() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    let other = "op://Private/Cloudflare API/other";

    let out = op(&sb, &project, Some("need the other one"), &["read", other]);
    assert_eq!(out.status.code(), Some(77));
    assert_eq!(
        stderr(&out),
        format!(
            "sesam: not_approved: {other} is not approved for this project. Add it to .agents/vault.json; \
             the owner approves it at the next 'sesam unlock'.\n"
        )
    );

    let events = log::read(&sb.paths());
    let refused = events.iter().find(|e| e.outcome.as_deref() == Some("not_approved")).expect("logged");
    assert_eq!(refused.event, "request");
    assert_eq!(refused.project.as_deref(), Some("bleep"));
    assert_eq!(refused.kind.as_deref(), Some("read"));
    assert_eq!(refused.reference.as_deref(), Some(other));
    assert_eq!(refused.reason.as_deref(), Some("need the other one"));
    assert!(!refused.processes.is_empty());

    let missing = op(&sb, &project, Some("typo"), &["read", "op://Private/App Store Connect/nope"]);
    assert_eq!(missing.status.code(), Some(67));
    assert_eq!(
        stderr(&missing),
        "sesam: not_found: op://Private/App Store Connect/nope does not exist in the approved item.\n"
    );
}

/// A refusal is one line that starts with `sesam: <code>:`, and it names
/// what the agent asked for. A line break, an escape sequence or a
/// right-to-left override in that cannot add a line, rewrite one or turn
/// one around.
#[test]
fn a_refusal_shows_the_reference_on_one_line_without_control_or_format_characters() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");

    let broken = op(&sb, &project, Some("test"), &["read", "op://Private/A/b\u{1b}[2K\nsesam: locked: x"]);
    assert_eq!(broken.status.code(), Some(70));
    assert_eq!(
        stderr(&broken),
        "sesam: internal: 'op://Private/A/b\u{FFFD}[2K\u{FFFD}sesam: locked: x' \
         is not a usable secret reference: it contains a control character\n"
    );

    let reversed = op(&sb, &project, Some("test"), &["read", "op://Private/Cloudflare API/to\u{202E}ken"]);
    assert_eq!(reversed.status.code(), Some(77));
    assert_eq!(
        stderr(&reversed),
        "sesam: not_approved: op://Private/Cloudflare API/to\u{FFFD}ken is not approved for this project. \
         Add it to .agents/vault.json; the owner approves it at the next 'sesam unlock'.\n"
    );
}

#[test]
fn project_without_manifest_exits_66() {
    let sb = Sandbox::new();
    let _loaded = sb.loaded_project("bleep");
    let bare = sb.git_project("no-manifest");

    let out = op(&sb, &bare, Some("try"), &["read", TOKEN_REF]);
    assert_eq!(out.status.code(), Some(66));
    assert_eq!(
        stderr(&out),
        "sesam: no_manifest: this project has no .agents/vault.json, so no secrets are available here.\n"
    );
}

#[test]
fn directory_outside_any_project_exits_66() {
    let sb = Sandbox::new();
    let _loaded = sb.loaded_project("bleep");

    let out = op(&sb, &sb.home, Some("try"), &["read", TOKEN_REF]);
    assert_eq!(out.status.code(), Some(66));
}

#[test]
fn item_get_prints_id_and_vault_only() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    let expected: serde_json::Value = serde_json::json!({
        "id": "itm2", "title": "App Store Connect", "vault": { "id": "vlt1", "name": "Private" }
    });

    let by_title =
        op(&sb, &project, Some("build a reference"), &["item", "get", "App Store Connect", "--format", "json"]);
    assert_eq!(by_title.status.code(), Some(0), "stderr: {}", stderr(&by_title));
    assert_eq!(serde_json::from_str::<serde_json::Value>(&stdout(&by_title)).unwrap(), expected);

    let by_id =
        op(&sb, &project, Some("build a reference"), &["item", "get", "itm2", "--vault", "Private", "--format=json"]);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&stdout(&by_id)).unwrap(), expected);

    let unknown = op(&sb, &project, Some("build a reference"), &["item", "get", "Nope", "--format", "json"]);
    assert_eq!(unknown.status.code(), Some(77));

    let no_reason = op(&sb, &project, None, &["item", "get", "itm2", "--format", "json"]);
    assert_eq!(no_reason.status.code(), Some(65));
}

#[test]
fn other_commands_exit_64_and_name_what_is_available() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");

    for args in [
        &["whoami"][..],
        &["item", "list"],
        &["item", "get", "itm2"],
        &["item", "get", "itm2", "--format", "json", "--reveal"],
        &["read"],
        &["read", TOKEN_REF, "--file-mode", "0644"],
        &["signin"],
        &[],
    ] {
        let out = op(&sb, &project, Some("try"), args);
        assert_eq!(out.status.code(), Some(64), "args {args:?}");
        assert!(stderr(&out).starts_with("sesam: unsupported: 'op"), "args {args:?}: {}", stderr(&out));
        assert!(stderr(&out).trim_end().ends_with(AVAILABLE), "args {args:?}: {}", stderr(&out));
        assert_eq!(stdout(&out), "");
    }

    let whoami = op(&sb, &project, Some("try"), &["whoami"]);
    assert_eq!(stderr(&whoami), format!("sesam: unsupported: 'op whoami' is not available to agents. {AVAILABLE}\n"));
    // Arguments are never echoed back: they could hold a value.
    let edit = op(&sb, &project, Some("try"), &["item", "edit", "itm2", "password=hunter2"]);
    assert!(!stderr(&edit).contains("hunter2"));
    assert!(stderr(&edit).contains("'op item edit'"));

    let version = op(&sb, &project, None, &["--version"]);
    assert_eq!(version.status.code(), Some(0));
    assert_eq!(stdout(&version), format!("sesam {} (answering op for agents)\n", version_words()));
}

#[test]
fn nothing_here_ever_runs_the_real_op() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");

    op(&sb, &project, Some("served"), &["read", TOKEN_REF]);
    op(&sb, &project, Some("refused"), &["read", "op://Private/Unknown/x"]);
    op(&sb, &project, None, &["read", TOKEN_REF]);
    op(&sb, &project, Some("unsupported"), &["vault", "list"]);
    op(&sb, &project, Some("item"), &["item", "get", "itm2", "--format", "json"]);
    op(&sb, &sb.home, Some("no project"), &["read", TOKEN_REF]);

    assert!(sb.stub_calls().is_empty(), "the real op was run: {:?}", sb.stub_calls());
}

#[test]
fn a_served_request_is_logged_without_the_value() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");

    let mut cmd = sb.op_inside();
    cmd.current_dir(&project)
        .env("SESAM_REASON", "run the tests")
        .env("SESAM_SESSION", "abc-123")
        .args(["read", TOKEN_REF]);
    assert!(cmd.output().unwrap().status.success());

    let text = fs::read_to_string(sb.paths().log_file()).unwrap();
    assert!(!text.contains("tok-123"), "the value is in the log");
    let events = log::read(&sb.paths());
    let served = events.iter().find(|e| e.outcome.as_deref() == Some("served")).expect("logged");
    assert_eq!(served.reference.as_deref(), Some(TOKEN_REF));
    assert_eq!(served.reason.as_deref(), Some("run the tests"));
    assert_eq!(served.session.as_deref(), Some("abc-123"));
    assert_eq!(served.cwd.as_deref(), project.to_str());
    assert!(served.time > 0);
}

/// The environment an agent gives a command, the agent the log should name,
/// and the session it should record.
type AgentCase<'a> = (&'a [(&'a str, &'a str)], &'a str, Option<&'a str>);

#[test]
fn the_log_names_the_agent_and_its_session() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    let cases: [AgentCase; 5] = [
        (&[("CODEX_THREAD_ID", "thread-2"), ("CODEX_SESSION_ID", "codex-root")], "Codex", Some("codex-root")),
        (&[("CODEX_THREAD_ID", "thread-only")], "Codex", Some("thread-only")),
        (&[("PI_CODING_AGENT", "true"), ("PI_SESSION_ID", "pi-session")], "pi", Some("pi-session")),
        (&[("OPENCODE", "1")], "OpenCode", None),
        (
            &[("CLAUDECODE", "1"), ("CLAUDE_CODE_CHILD_SESSION", "1"), ("SESAM_SESSION", "claude-session")],
            "Claude Code",
            Some("claude-session"),
        ),
    ];
    for (env, agent, session) in cases {
        let mut cmd = sb.op();
        cmd.current_dir(&project).envs(env.iter().copied()).env("SESAM_REASON", "why").args(["read", TOKEN_REF]);
        let out = cmd.output().unwrap();
        assert_eq!(stdout(&out), "tok-123\n", "{agent}: {}", stderr(&out));

        let events = log::read(&sb.paths());
        let request = events.iter().rev().find(|e| e.event == "request").expect("a logged request");
        assert_eq!(request.agent.as_deref(), Some(agent));
        assert_eq!(request.session.as_deref(), session, "{agent}");
    }
}

#[test]
fn a_project_with_its_manifest_in_the_old_place_is_served() {
    let sb = Sandbox::new();
    let project = sb.git_project("bleep");
    support::write_old_manifest(&project, &[TOKEN_REF]);
    sb.load(support::HOUR, fixture(&sb.project_id(&project)));

    let out = op(&sb, &project, Some("old place"), &["read", TOKEN_REF]);
    assert_eq!(stdout(&out), "tok-123\n", "stderr: {}", stderr(&out));
}

/// What Codex's sandbox does to a shell command: no Unix socket connects.
/// `sandbox-exec`, the tool these tests use to build one, is macOS's own.
#[cfg(target_os = "macos")]
const NO_SOCKETS: &str = "(version 1)(allow default)(deny network-outbound (remote unix-socket))";

#[cfg(target_os = "macos")]
#[test]
fn a_sandbox_that_blocks_sesam_is_named_and_not_taken_for_locked() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");

    let mut cmd = sb.command("/usr/bin/sandbox-exec");
    cmd.args(["-p", NO_SOCKETS])
        .arg(sb.bin.join("op"))
        .args(["read", TOKEN_REF])
        .current_dir(&project)
        .env("CODEX_THREAD_ID", "thread-1")
        .env("SESAM_REASON", "deploy");
    let out = cmd.output().unwrap();

    assert_eq!(out.status.code(), Some(78), "stderr: {}", stderr(&out));
    assert!(stderr(&out).starts_with("sesam: sandboxed: "), "{}", stderr(&out));
    assert_eq!(stdout(&out), "");
}

#[cfg(target_os = "macos")]
#[test]
fn a_sandbox_that_keeps_sesam_from_its_log_still_gets_the_request_logged() {
    // Codex with network access: the socket is reachable, but the shell
    // command may not write outside the workspace.
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    let state_dir = sb.paths().state_dir;
    let no_writes = format!("(version 1)(allow default)(deny file-write* (subpath {:?}))", state_dir.to_str().unwrap());

    let mut cmd = sb.command("/usr/bin/sandbox-exec");
    cmd.args(["-p", &no_writes])
        .arg(sb.bin.join("op"))
        .args(["read", TOKEN_REF])
        .current_dir(&project)
        .env("CODEX_THREAD_ID", "thread-1")
        .env("SESAM_REASON", "deploy");
    let out = cmd.output().unwrap();
    assert_eq!(stdout(&out), "tok-123\n", "stderr: {}", stderr(&out));

    let events = log::read(&sb.paths());
    let request = events.iter().find(|e| e.event == "request").expect("the request was logged");
    assert_eq!(request.outcome.as_deref(), Some("served"));
    assert_eq!(request.reason.as_deref(), Some("deploy"));
    assert_eq!(request.agent.as_deref(), Some("Codex"));
}

#[cfg(target_os = "linux")]
#[test]
fn a_command_that_may_not_reach_the_socket_is_named_sandboxed() {
    // Linux sandboxes refuse the connect with EPERM (seccomp) or EACCES;
    // both arrive as PermissionDenied. A directory nobody may enter gives the same.
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        return; // root enters every directory; run the suite as a user
    }
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    let state_dir = sb.paths().state_dir;
    fs::set_permissions(&state_dir, fs::Permissions::from_mode(0o000)).unwrap();
    let out = op(&sb, &project, Some("deploy"), &["read", TOKEN_REF]);
    fs::set_permissions(&state_dir, fs::Permissions::from_mode(0o700)).unwrap();

    assert_eq!(out.status.code(), Some(78), "stderr: {}", stderr(&out));
    assert!(stderr(&out).starts_with("sesam: sandboxed: "), "{}", stderr(&out));
}
