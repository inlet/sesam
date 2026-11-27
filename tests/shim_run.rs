//! `op run` inside Claude Code: the command gets the values, the output
//! does not show them, and the command behaves as if run directly.

mod support;

use sesam::protocol::Request;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;
use support::{stderr, stdout, Sandbox, NUL_REF, TOKEN_REF};

const CONCEALED: &str = "<concealed by sesam>";

fn op_run(sb: &Sandbox, dir: &Path, args: &[&str]) -> Command {
    let mut cmd = sb.op_inside();
    cmd.current_dir(dir).env("SESAM_REASON", "run the command").arg("run").args(args);
    cmd
}

fn output(mut cmd: Command) -> Output {
    cmd.stdin(Stdio::null()).output().expect("run op")
}

fn write_env(dir: &Path, text: &str) {
    fs::write(dir.join(".env"), text).unwrap();
}

#[test]
fn env_file_references_reach_the_command() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    write_env(
        &project,
        "# for local runs\nTOKEN=op://Private/Cloudflare API/token\nPLAIN=hello\n\
         export USER_NAME=\"op://Private/App Store Connect/username\"\n",
    );

    let out = output(op_run(
        &sb,
        &project,
        &["--env-file=.env", "--no-masking", "--", "sh", "-c", "printf '%s|%s|%s' \"$TOKEN\" \"$PLAIN\" \"$USER_NAME\""],
    ));
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "tok-123|hello|patrick");
}

#[test]
fn env_file_wins_over_the_existing_environment() {
    // As the real op does: environment files take precedence over the
    // shell, and the last file wins among files.
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    write_env(&project, "PLAIN=from-file\nOTHER=from-file\nTOKEN=op://Private/Cloudflare API/token\n");
    fs::write(project.join(".env.local"), "OTHER=from-local\n").unwrap();

    let mut cmd = op_run(
        &sb,
        &project,
        &[
            "--env-file", ".env", "--env-file=.env.local", "--no-masking", "--", "sh", "-c",
            "printf '%s|%s|%s|%s|%s' \"$PLAIN\" \"$OTHER\" \"$TOKEN\" \"$DIRECT\" \"$UNTOUCHED\"",
        ],
    );
    // A stale plain value in the session must not hide the file's reference,
    // and a reference that is only in the environment is resolved as well.
    cmd.env("PLAIN", "from-env").env("TOKEN", "stale").env("DIRECT", TOKEN_REF).env("UNTOUCHED", "kept");
    let out = output(cmd);
    assert_eq!(stdout(&out), "from-file|from-local|tok-123|tok-123|kept", "stderr: {}", stderr(&out));
}

#[test]
fn a_finished_command_with_a_background_child_can_still_be_terminated() {
    use std::os::unix::process::ExitStatusExt;
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    write_env(&project, "TOKEN=op://Private/Cloudflare API/token\n");

    // The command itself ends at once, but leaves a child holding its output.
    let mut cmd = op_run(&sb, &project, &["--env-file=.env", "--", "sh", "-c", "sleep 6 & echo started"]);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let mut first = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut first).unwrap();
    assert_eq!(first, "started\n");
    std::thread::sleep(Duration::from_millis(400));

    // SAFETY: sending a signal to our own child.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let asked = std::time::Instant::now();
    let status = child.wait().unwrap();

    assert!(asked.elapsed() < Duration::from_secs(2), "still running {:?} after SIGTERM", asked.elapsed());
    assert_eq!(status.signal(), Some(libc::SIGTERM));
}

#[test]
fn output_is_masked_by_default() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    write_env(&project, "TOKEN=op://Private/Cloudflare API/token\n");

    let out = output(op_run(
        &sb,
        &project,
        &["--env-file=.env", "--", "sh", "-c", "printf 'out=%s' \"$TOKEN\"; printf 'err=%s' \"$TOKEN\" >&2"],
    ));
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), format!("out={CONCEALED}"));
    assert_eq!(stderr(&out), format!("err={CONCEALED}"));
}

#[test]
fn refusal_stops_before_the_command_starts() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    write_env(&project, "TOKEN=op://Private/Cloudflare API/token\nOTHER=op://Private/Cloudflare API/other\n");
    let marker = project.join("marker");

    let out = output(op_run(&sb, &project, &["--env-file=.env", "--", "touch", marker.to_str().unwrap()]));
    assert_eq!(out.status.code(), Some(77));
    assert!(stderr(&out).starts_with("sesam: not_approved: op://Private/Cloudflare API/other "));
    assert!(!marker.exists(), "the command ran although a reference was refused");

    // Without a reason nothing runs either.
    let mut cmd = op_run(&sb, &project, &["--", "touch", marker.to_str().unwrap()]);
    cmd.env_remove("SESAM_REASON").env("TOKEN", TOKEN_REF);
    assert_eq!(output(cmd).status.code(), Some(65));
    assert!(!marker.exists());
}

#[test]
fn exit_status_and_signal_are_passed_on() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    write_env(&project, "TOKEN=op://Private/Cloudflare API/token\n");

    for masking in [&["--env-file=.env"][..], &["--env-file=.env", "--no-masking"]] {
        let mut args = masking.to_vec();
        args.extend(["--", "sh", "-c", "exit 7"]);
        assert_eq!(output(op_run(&sb, &project, &args)).status.code(), Some(7), "{masking:?}");
    }

    let killed = output(op_run(&sb, &project, &["--env-file=.env", "--", "sh", "-c", "kill -TERM $$"]));
    assert_eq!(killed.status.code(), Some(143));
}

#[test]
fn run_refuses_value_with_nul() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    let marker = project.join("marker");

    let mut cmd = op_run(&sb, &project, &["--", "touch", marker.to_str().unwrap()]);
    cmd.env("BINARY_THING", NUL_REF);
    let out = output(cmd);
    assert_eq!(out.status.code(), Some(70));
    assert!(stderr(&out).starts_with("sesam: internal: "), "{}", stderr(&out));
    assert!(stderr(&out).contains("BINARY_THING"));
    assert!(!marker.exists());
}

#[test]
fn long_running_stdio_program_answers_line_by_line() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");

    // Like an MCP server: started by Claude Code itself, talks over stdio,
    // with a reference in its configured environment and nobody to give a reason.
    let mut cmd = sb.op_inside();
    cmd.current_dir(&project)
        .env_remove("CLAUDE_CODE_CHILD_SESSION")
        .env("API_TOKEN", TOKEN_REF)
        .args(["run", "--", "sh", "-c", "while IFS= read -r line; do printf 'got %s\\n' \"$line\"; done"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        while let Some(Ok(line)) = lines.next() {
            if send.send(line).is_err() {
                break;
            }
        }
    });

    for word in ["ping", "pong"] {
        stdin.write_all(format!("{word}\n").as_bytes()).unwrap();
        stdin.flush().unwrap();
        let answer = receive.recv_timeout(Duration::from_secs(2)).expect("an answer within two seconds");
        assert_eq!(answer, format!("got {word}"));
    }
    drop(stdin);
    assert_eq!(child.wait().unwrap().code(), Some(0));
}

#[test]
fn large_fast_output_is_complete_and_exit_status_kept() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    write_env(&project, "TOKEN=op://Private/Cloudflare API/token\n");

    let out = output(op_run(
        &sb,
        &project,
        &["--env-file=.env", "--", "sh", "-c", "head -c 5000000 /dev/zero | tr '\\0' 'a'; printf '%s' \"$TOKEN\"; exit 3"],
    ));
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(out.stdout.len(), 5_000_000 + CONCEALED.len());
    assert!(out.stdout[..5_000_000].iter().all(|byte| *byte == b'a'));
    assert!(out.stdout.ends_with(CONCEALED.as_bytes()));
}

#[test]
fn child_keeps_running_after_lock() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    write_env(&project, "TOKEN=op://Private/Cloudflare API/token\n");

    let mut cmd = op_run(&sb, &project, &["--env-file=.env", "--", "sh", "-c", "read line; printf 'still have %s' \"$TOKEN\""]);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    std::thread::sleep(Duration::from_millis(400));

    sb.request(&Request::Lock).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let locked = output(op_run(&sb, &project, &["--env-file=.env", "--", "true"]));
    assert_eq!(locked.status.code(), Some(69));

    child.stdin.take().unwrap().write_all(b"go\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), format!("still have {CONCEALED}"));
}

#[test]
fn forms_that_are_not_answered_are_refused() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");

    for args in [&["sh", "-c", "true"][..], &["--"], &["--environment", "abc", "--", "true"], &[]] {
        let out = output(op_run(&sb, &project, args));
        assert_eq!(out.status.code(), Some(64), "args {args:?}: {}", stderr(&out));
    }

    let mut cmd = op_run(&sb, &project, &["--", "true"]);
    cmd.env("EXPANDED", "op://Private/$ITEM/token");
    let out = output(cmd);
    assert_eq!(out.status.code(), Some(64), "{}", stderr(&out));

    let missing = output(op_run(&sb, &project, &["--env-file=nope.env", "--", "true"]));
    assert_eq!(missing.status.code(), Some(70));
    assert!(stderr(&missing).contains("nope.env"));
}
