//! When nobody reads what sesam prints. The reader of `sesam status | true`
//! or `op read … | head -c 1` may be gone before sesam writes: that is not
//! a failure. Every command ends as it would have, with its usual exit code
//! and without a word about it. Output that cannot be written for another
//! reason is reported.

mod support;

use sesam::log::{self, Event};
use sesam::store::Store;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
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

/// A terminal: the side that shows and types, and the side a program uses.
fn terminal() -> (OwnedFd, OwnedFd) {
    let (mut outer, mut inner) = (0, 0);
    use std::ptr::null_mut;
    // SAFETY: openpty fills in two new descriptors; name, settings and size may be null.
    let made = unsafe { libc::openpty(&mut outer, &mut inner, null_mut(), null_mut(), null_mut()) };
    assert_eq!(made, 0, "openpty: {}", std::io::Error::last_os_error());
    for fd in [outer, inner] {
        // SAFETY: fcntl on a descriptor of our own. Programs that other
        // tests start must not keep it.
        assert_eq!(unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) }, 0);
    }
    // SAFETY: both descriptors are new and nobody else owns them.
    unsafe { (OwnedFd::from_raw_fd(outer), OwnedFd::from_raw_fd(inner)) }
}

/// A terminal that takes no more output: its output is stopped, as with
/// Ctrl-S, and another program left it non-blocking, so a write fails with
/// EAGAIN while it is still a terminal. Linux refuses every write to a
/// stopped terminal; macOS takes writes until its queue is full.
fn terminal_that_takes_no_output() -> (OwnedFd, OwnedFd) {
    let (screen, program) = terminal();
    // SAFETY: tcflow and fcntl on a descriptor of our own.
    assert_eq!(unsafe { libc::tcflow(program.as_raw_fd(), libc::TCOOFF) }, 0);
    assert_eq!(unsafe { libc::fcntl(program.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) }, 0);
    let mut writer = File::from(program.try_clone().expect("dup"));
    for _ in 0..1_000_000 {
        match writer.write(&[b'x'; 1024]) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => return (screen, program),
            Err(error) => panic!("fill the terminal: {error}"),
        }
    }
    panic!("the terminal never filled up");
}

/// A question whose lines could not all be shown is answered no, whatever
/// the owner types: they may not have seen what it is about. Here the
/// terminal takes no output while the owner's "y" waits on stdin.
#[test]
fn a_question_whose_lines_could_not_be_shown_is_answered_no() {
    let sb = Sandbox::new();
    let project = sb.project_with_manifest("bleep");
    let mut store = Store::load(&sb.paths()).unwrap();
    store.remember(&sesam::project::locate(&project).unwrap());
    store.projects.get_mut(&sb.project_id(&project)).unwrap().approved = vec![TOKEN_REF.to_string()];
    store.save(&sb.paths()).unwrap();

    let (_screen, full) = terminal_that_takes_no_output();
    let (keyboard, owner) = terminal();
    let mut keyboard = File::from(keyboard);
    keyboard.write_all(b"y\n").expect("type y");
    let out = sb
        .sesam()
        .current_dir(&project)
        .arg("forget")
        .stdin(Stdio::from(owner))
        .stdout(Stdio::from(full))
        .stderr(Stdio::piped())
        .output()
        .expect("run sesam forget");

    assert_eq!(stderr(&out), "");
    assert_eq!(out.status.code(), Some(0));
    let approved = &Store::load(&sb.paths()).unwrap().projects[&sb.project_id(&project)].approved;
    assert_eq!(approved, &[TOKEN_REF.to_string()]);
    drop(keyboard);
}

/// `sesam check` speaks to agents, so it fails in their format.
#[cfg(target_os = "linux")]
#[test]
fn check_reports_output_it_cannot_write_as_agents_expect() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    let full = std::fs::OpenOptions::new().write(true).open("/dev/full").expect("open /dev/full");
    let mut cmd = sb.sesam();
    cmd.current_dir(&project).arg("check");
    let out = cmd.stdin(Stdio::null()).stdout(full).stderr(Stdio::piped()).output().expect("run sesam check");
    assert_eq!(
        stderr(&out),
        "sesam: internal: the output could not be written: No space left on device (os error 28)\n"
    );
    assert_eq!(out.status.code(), Some(70));
}
