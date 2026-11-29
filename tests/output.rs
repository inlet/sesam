//! When nobody reads what sesam prints. The reader of `sesam status | true`
//! or `op read … | head -c 1` may be gone before sesam writes: that is not
//! a failure. Every command ends as it would have, with its usual exit code
//! and without a word about it. Output that cannot be written for another
//! reason is reported.

mod support;

use sesam::log::{self, Event};
use std::io::{ErrorKind, Write};
use std::process::{Command, Output, Stdio};
use support::{reader_gone, run_with_stdin, stderr, stdout, Sandbox, TOKEN_REF};

/// Run `cmd` with `input` on its stdin and stdout a pipe whose reader has
/// already gone.
fn nobody_reads(mut cmd: Command, input: &[u8]) -> Output {
    let mut child = cmd.stdin(Stdio::piped()).stdout(reader_gone()).stderr(Stdio::piped()).spawn().expect("spawn");
    match child.stdin.take().expect("stdin").write_all(input) {
        Err(error) if error.kind() == ErrorKind::BrokenPipe => {}
        written => written.expect("write stdin"),
    }
    child.wait_with_output().expect("wait")
}

/// The exit code of `cmd` when nobody reads its stderr.
fn nobody_reads_stderr(mut cmd: Command) -> Option<i32> {
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(reader_gone()).status().expect("run").code()
}

#[test]
fn sesam_ends_quietly_when_nobody_reads() {
    let sb = Sandbox::new();
    let unlock = Event { time: log::now(), event: "unlock".to_string(), ..Event::default() };
    assert!(log::append(&sb.paths(), &unlock));

    // Nothing runs, so `status` and `lock` both say "Locked.".
    for args in [&["--version"][..], &["-V"], &["--help"], &["-h"], &["status"], &["lock"], &["log"]] {
        let mut cmd = sb.sesam();
        cmd.current_dir(&sb.home).args(args);
        let out = nobody_reads(cmd, b"");
        assert_eq!(stderr(&out), "", "{args:?}");
        assert_eq!(out.status.code(), Some(0), "{args:?}");
    }
}

#[test]
fn status_and_check_end_quietly_when_nobody_reads() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");

    for command in ["status", "check"] {
        let mut cmd = sb.sesam();
        cmd.current_dir(&project).arg(command);
        let out = nobody_reads(cmd, b"");
        assert_eq!(stderr(&out), "", "{command}");
        assert_eq!(out.status.code(), Some(0), "{command}");
    }
}

#[test]
fn hook_ends_quietly_when_nobody_reads() {
    let sb = Sandbox::new();
    let project = sb.project_with_manifest("bleep");
    let input = serde_json::json!({ "session_id": "abc-123", "cwd": project, "source": "startup" }).to_string();
    let hook = || {
        let mut cmd = sb.sesam();
        cmd.args(["hook", "session-start"]).env("CLAUDECODE", "1");
        cmd
    };
    // There is text to write.
    assert!(stdout(&run_with_stdin(hook(), input.as_bytes())).starts_with("sesam: "));

    let out = nobody_reads(hook(), input.as_bytes());
    assert_eq!(stderr(&out), "");
    assert_eq!(out.status.code(), Some(0));
}

/// stderr has nobody to report to when it cannot be written: the exit code
/// still says what happened.
#[test]
fn sesam_keeps_its_exit_code_when_nobody_reads_stderr() {
    let sb = Sandbox::new();
    let mut unknown = sb.sesam();
    unknown.arg("bleep");
    assert_eq!(nobody_reads_stderr(unknown), Some(64));

    let both = sb.sesam().arg("--version").stdin(Stdio::null()).stdout(reader_gone()).stderr(reader_gone()).status();
    assert_eq!(both.expect("run").code(), Some(0));
}

/// A full disk is not a reader that went away: the owner must not take a
/// cut-off answer for the whole of it.
#[cfg(target_os = "linux")]
#[test]
fn sesam_reports_output_it_cannot_write() {
    let sb = Sandbox::new();
    let full = std::fs::OpenOptions::new().write(true).open("/dev/full").expect("open /dev/full");
    let out = sb.sesam().arg("--version").stdin(Stdio::null()).stdout(full).stderr(Stdio::piped()).output();
    let out = out.expect("run sesam --version");
    assert_eq!(stderr(&out), "sesam: the output could not be written: No space left on device (os error 28)\n");
    assert_eq!(out.status.code(), Some(70));
}

/// `op` in an agent session answers as the real `op` would have: with exit
/// code 0, as the real `op` nearly always does when what it prints fits in
/// the pipe. The value was handed out, so the log says `served`.
#[test]
fn op_answers_end_quietly_when_nobody_reads() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    let template = format!("token={{{{ {TOKEN_REF} }}}}\n");
    let calls: [(&[&str], &str); 4] = [
        (&["--version"], ""),
        (&["read", TOKEN_REF], ""),
        (&["item", "get", "App Store Connect", "--format", "json"], ""),
        (&["inject"], &template),
    ];

    for (args, input) in calls {
        let mut cmd = sb.op_inside();
        cmd.current_dir(&project).env("SESAM_REASON", "test").args(args);
        let out = nobody_reads(cmd, input.as_bytes());
        assert_eq!(stderr(&out), "", "{args:?}");
        assert_eq!(out.status.code(), Some(0), "{args:?}");
    }
    let logged: Vec<(Option<String>, Option<String>)> = log::read(&sb.paths())
        .into_iter()
        .filter(|event| event.event == "request")
        .map(|event| (event.kind, event.outcome))
        .collect();
    let served = |kind: &str| (Some(kind.to_string()), Some("served".to_string()));
    assert_eq!(logged, [served("read"), served("item"), served("inject")]);
}

/// `op run` passes the command's output on. When nobody reads it, the
/// command gets SIGPIPE as it would have when run by itself, and `op run`
/// ends with its exit code.
#[test]
fn op_run_ends_as_its_command_does_when_nobody_reads() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    let mut cmd = sb.op_inside();
    cmd.current_dir(&project).env("SESAM_REASON", "test").env("TOKEN", TOKEN_REF).args([
        "run",
        "--",
        "sh",
        "-c",
        "while :; do echo line; done",
    ]);

    let out = nobody_reads(cmd, b"");
    assert_eq!(stderr(&out), "");
    assert_eq!(out.status.code(), Some(128 + libc::SIGPIPE));
}

#[test]
fn op_keeps_its_exit_code_when_nobody_reads_stderr() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    for (args, code) in [(&["read", TOKEN_REF][..], 65), (&["bleep"], 64)] {
        let mut cmd = sb.op_inside();
        cmd.current_dir(&project).args(args);
        assert_eq!(nobody_reads_stderr(cmd), Some(code), "{args:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn op_reports_an_answer_it_cannot_write() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    let calls: [(&[&str], &str); 2] =
        [(&["read", TOKEN_REF], "value"), (&["item", "get", "App Store Connect", "--format", "json"], "item")];

    for (args, what) in calls {
        let full = std::fs::OpenOptions::new().write(true).open("/dev/full").expect("open /dev/full");
        let mut cmd = sb.op_inside();
        cmd.current_dir(&project).env("SESAM_REASON", "test").args(args);
        let out = cmd.stdin(Stdio::null()).stdout(full).stderr(Stdio::piped()).output().expect("run op");
        assert_eq!(
            stderr(&out),
            format!("sesam: internal: the {what} could not be written: No space left on device (os error 28)\n")
        );
        assert_eq!(out.status.code(), Some(70), "{args:?}");
    }
}
