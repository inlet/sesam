//! `op run` inside Claude Code: the command gets the values, the output
//! does not show them, and the command behaves as if run directly.

mod support;

use sesam::log::{self, Event};
use sesam::protocol::Request;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use support::{stderr, stdout, Build, Sandbox, NUL_REF, TOKEN_REF};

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

/// The requests in the sandbox's log, oldest first.
fn requests(sb: &Sandbox) -> Vec<Event> {
    log::read(&sb.paths()).into_iter().filter(|event| event.event == "request").collect()
}

const USER_REF: &str = "op://Private/App Store Connect/username";

#[test]
fn a_call_is_logged_once_with_all_its_references() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    write_env(&project, &format!("TOKEN={TOKEN_REF}\nUSER_NAME={USER_REF}\n"));
    // The same reference from the environment is asked, and listed, once.
    let mut cmd = op_run(&sb, &project, &["--env-file=.env", "--", "true"]);
    cmd.env("DIRECT", TOKEN_REF);
    let out = output(cmd);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));

    let logged = requests(&sb);
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(logged[0].kind.as_deref(), Some("run"));
    assert_eq!(logged[0].outcome.as_deref(), Some("served"));
    assert_eq!(logged[0].reason.as_deref(), Some("run the command"));
    assert_eq!(logged[0].reference, None);
    assert_eq!(logged[0].references, [TOKEN_REF, USER_REF]);

    // Refused for the whole call: still one request, with every reference.
    let locked = Sandbox::new();
    let project = locked.project_with_manifest("bleep");
    write_env(&project, &format!("TOKEN={TOKEN_REF}\nUSER_NAME={USER_REF}\n"));
    let out = output(op_run(&locked, &project, &["--env-file=.env", "--", "true"]));
    assert_eq!(out.status.code(), Some(69), "stderr: {}", stderr(&out));

    let logged = requests(&locked);
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(logged[0].outcome.as_deref(), Some("locked"));
    assert_eq!(logged[0].references, [TOKEN_REF, USER_REF]);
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

    let script = "printf '%s|%s|%s' \"$TOKEN\" \"$PLAIN\" \"$USER_NAME\"";
    let out = output(op_run(&sb, &project, &["--env-file=.env", "--no-masking", "--", "sh", "-c", script]));
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "tok-123|hello|patrick");
}

/// The requests that reach a stand-in background process of this `build`
/// when an `op run` with two references may reach the socket but not write
/// the log, as in Codex's sandbox with network access. The stand-in refuses
/// the call as locked.
fn requests_from_a_call_that_cannot_log_itself(build: Build) -> Vec<serde_json::Value> {
    let sb = Sandbox::new();
    let project = sb.project_with_manifest("bleep");
    write_env(&project, &format!("TOKEN={TOKEN_REF}\nUSER_NAME={USER_REF}\n"));
    let paths = sb.paths();
    fs::create_dir_all(&paths.state_dir).unwrap();
    fs::write(paths.log_file(), "").unwrap();
    fs::set_permissions(paths.log_file(), fs::Permissions::from_mode(0o400)).unwrap();
    let taken = sb.background_process_of(build);

    let out = output(op_run(&sb, &project, &["--env-file=.env", "--", "true"]));
    assert_eq!(out.status.code(), Some(69), "stderr: {}", stderr(&out));
    // Leave nothing for the sandbox to lock when it is dropped.
    fs::remove_file(paths.socket()).unwrap();
    taken.try_iter().collect()
}

fn ops(requests: &[serde_json::Value]) -> Vec<&str> {
    requests.iter().map(|request| request["op"].as_str().unwrap_or("?")).collect()
}

#[test]
fn a_call_the_client_cannot_log_itself_is_handed_over_whole() {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        return; // root writes to a read-only file; run the suite as a user
    }
    let requests = requests_from_a_call_that_cannot_log_itself(Build::This);

    // Confirmed at once: no line per reference after it.
    assert_eq!(ops(&requests), ["resolve", "record_call"], "{requests:?}");
    assert_eq!(requests[1]["event"]["references"], serde_json::json!([TOKEN_REF, USER_REF]));
    assert_eq!(requests[1]["event"]["outcome"], "locked");
}

#[test]
fn an_earlier_background_process_gets_one_record_per_reference() {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        return; // root writes to a read-only file; run the suite as a user
    }
    let requests = requests_from_a_call_that_cannot_log_itself(Build::Earlier);

    assert_eq!(ops(&requests), ["resolve", "record_call", "record", "record"], "{requests:?}");
    assert_eq!(requests[1]["event"]["references"], serde_json::json!([TOKEN_REF, USER_REF]));
    // What that build writes in full: one line per reference.
    for (request, reference) in requests[2..].iter().zip([TOKEN_REF, USER_REF]) {
        let event = &request["event"];
        assert_eq!(event["reference"], reference, "{request}");
        assert!(event.get("references").is_none(), "{request}");
        assert_eq!(event["outcome"], "locked", "{request}");
        assert_eq!(event["reason"], "run the command", "{request}");
    }
}

#[test]
fn env_file_wins_over_the_existing_environment() {
    // As the real op does: environment files take precedence over the
    // shell, and the last file wins among files.
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    write_env(&project, "PLAIN=from-file\nOTHER=from-file\nTOKEN=op://Private/Cloudflare API/token\n");
    fs::write(project.join(".env.local"), "OTHER=from-local\n").unwrap();

    let script = "printf '%s|%s|%s|%s|%s' \"$PLAIN\" \"$OTHER\" \"$TOKEN\" \"$DIRECT\" \"$UNTOUCHED\"";
    let args = ["--env-file", ".env", "--env-file=.env.local", "--no-masking", "--", "sh", "-c", script];
    let mut cmd = op_run(&sb, &project, &args);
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

/// `op run` started in a process group of its own. Unless the test saw it
/// end as it should, the whole group is killed when this is dropped, so a
/// failing test leaves no command or `sleep` behind.
struct Group {
    child: Child,
    done: bool,
}

impl Group {
    /// Start it with SIGINT, SIGTERM and SIGHUP at their default action,
    /// except those in `ignored`, so what runs the tests (`nohup`, a
    /// background job) does not decide what the command gets.
    fn spawn(mut cmd: Command, ignored: &[libc::c_int]) -> Group {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let ignored = ignored.to_vec();
        // SAFETY: between fork and exec only signal(), which is async-signal-safe.
        unsafe {
            cmd.pre_exec(move || {
                for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                    libc::signal(signal, if ignored.contains(&signal) { libc::SIG_IGN } else { libc::SIG_DFL });
                }
                Ok(())
            });
        }
        Group { child: cmd.spawn().expect("start op run"), done: false }
    }

    /// Wait until the command prints `ready`: from then on it runs and has
    /// set up what it does with a signal.
    #[track_caller]
    fn ready(&mut self, case: &str) {
        let mut lines = BufReader::new(self.child.stdout.take().expect("stdout of op run")).lines();
        let (send, receive) = mpsc::channel();
        std::thread::spawn(move || {
            while let Some(Ok(line)) = lines.next() {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        match receive.recv_timeout(Duration::from_secs(10)) {
            Ok(line) if line == "ready" => {}
            other => self.fail(&format!("{case}: the command did not say ready (waited up to 10 s): {other:?}")),
        }
    }

    /// Send a signal to `op run` itself, not to its group: only sesam can
    /// pass it on to the command.
    fn signal(&self, signal: libc::c_int) {
        // SAFETY: sending a signal to our own child.
        unsafe { libc::kill(self.child.id() as i32, signal) };
    }

    /// How `op run` ended, or None while it still runs after `limit`.
    fn wait_for(&mut self, limit: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = self.child.try_wait().expect("wait for op run") {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn kill(&mut self) {
        // SAFETY: signalling the process group that `spawn` made.
        unsafe { libc::killpg(self.child.id() as i32, libc::SIGKILL) };
        let _ = self.child.wait();
        self.done = true;
    }

    /// Send the signal to `op run` and expect it to end with `code` within
    /// 5 s: the command got that signal and its exit code was passed on.
    #[track_caller]
    fn ends_with(&mut self, case: &str, signal: libc::c_int, code: i32) {
        self.signal(signal);
        let Some(status) = self.wait_for(Duration::from_secs(5)) else {
            self.fail(&format!("{case}: op run was still running 5 s after the signal"));
        };
        if status.code() != Some(code) {
            self.fail(&format!("{case}: op run ended with {status}, not with the command's exit code {code}"));
        }
        self.done = true;
    }

    /// Kill everything in the group and fail the test, with what `op run`
    /// wrote on stderr.
    #[track_caller]
    fn fail(&mut self, what: &str) -> ! {
        self.kill();
        let mut stderr = String::new();
        if let Some(mut from) = self.child.stderr.take() {
            let _ = from.read_to_string(&mut stderr);
        }
        panic!("{what}; stderr of op run: {stderr:?}");
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if !self.done {
            self.kill();
        }
    }
}

#[test]
fn a_signal_reaches_a_command_that_is_still_running() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    write_env(&project, "TOKEN=op://Private/Cloudflare API/token\n");

    // Each signal has an exit code of its own, so the code tells which one
    // the command got. The trap also ends the `sleep`, which holds the
    // output open, with TERM: a shell may start a background job with INT
    // ignored.
    let script = "sleep 30 & pid=$!\n\
                  trap 'kill $pid; exit 41' INT\n\
                  trap 'kill $pid; exit 42' TERM\n\
                  trap 'kill $pid; exit 43' HUP\n\
                  echo ready\n\
                  wait\n";
    let signals = [("SIGINT", libc::SIGINT, 41), ("SIGTERM", libc::SIGTERM, 42), ("SIGHUP", libc::SIGHUP, 43)];
    for masking in [&["--env-file=.env"][..], &["--env-file=.env", "--no-masking"]] {
        for (name, signal, code) in signals {
            let case = format!("{name} with {masking:?}");
            let mut args = masking.to_vec();
            args.extend(["--", "sh", "-c", script]);
            let mut run = Group::spawn(op_run(&sb, &project, &args), &[]);
            run.ready(&case);
            run.ends_with(&case, signal, code);
        }
    }
}

#[test]
fn a_signal_ignored_when_op_run_starts_still_reaches_a_command_that_handles_it() {
    // A program may set its own handler for a signal it was started with
    // ignored, as Node, Go and perl programs do. Run directly, it gets that
    // signal; under op run as well. A shell cannot do that, so perl here.
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    write_env(&project, "TOKEN=op://Private/Cloudflare API/token\n");

    let script = "$SIG{INT} = sub { exit 41 }; $SIG{TERM} = sub { exit 42 }; $SIG{HUP} = sub { exit 43 };\n\
                  $| = 1; print \"ready\\n\"; sleep 30;\n";
    let signals = [("SIGINT", libc::SIGINT, 41), ("SIGTERM", libc::SIGTERM, 42), ("SIGHUP", libc::SIGHUP, 43)];
    for masking in [&["--env-file=.env"][..], &["--env-file=.env", "--no-masking"]] {
        for (name, signal, code) in signals {
            let case = format!("{name} ignored, handled by the command, with {masking:?}");
            let mut args = masking.to_vec();
            args.extend(["--", "perl", "-e", script]);
            let mut run = Group::spawn(op_run(&sb, &project, &args), &[signal]);
            run.ready(&case);
            run.ends_with(&case, signal, code);
        }
    }
}

#[test]
fn a_signal_ignored_when_op_run_starts_stays_ignored() {
    // As `nohup op run …` starts it, or `op run … &` in a script, which
    // ignores SIGINT: a signal ignored there does not end the command when
    // it runs directly, so it must not end it under op run either.
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    write_env(&project, "TOKEN=op://Private/Cloudflare API/token\n");

    for masking in [&["--env-file=.env"][..], &["--env-file=.env", "--no-masking"]] {
        for (name, signal) in [("SIGINT", libc::SIGINT), ("SIGTERM", libc::SIGTERM), ("SIGHUP", libc::SIGHUP)] {
            let case = format!("{name} ignored, with {masking:?}");
            let mut args = masking.to_vec();
            args.extend(["--", "sh", "-c", "echo ready; exec sleep 30"]);
            let mut run = Group::spawn(op_run(&sb, &project, &args), &[signal]);
            run.ready(&case);

            run.signal(signal);
            // Nothing is to happen, so a fixed wait: a signal that is passed
            // on ends the command in milliseconds.
            if let Some(status) = run.wait_for(Duration::from_millis(500)) {
                run.fail(&format!("{case}: op run ended with {status} on a signal it was started with ignored"));
            }
            // Dropping `run` ends the command.
        }
    }
}

#[test]
fn a_signal_ignored_when_op_run_starts_stays_ignored_after_the_command_ends() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    write_env(&project, "TOKEN=op://Private/Cloudflare API/token\n");

    // The command ends at once, but leaves a child holding its output, so
    // op run keeps passing that on.
    let case = "SIGHUP ignored, after the command ended";
    let args = ["--env-file=.env", "--", "sh", "-c", "sleep 30 & echo ready"];
    let mut run = Group::spawn(op_run(&sb, &project, &args), &[libc::SIGHUP]);
    run.ready(case);
    // Time for op run to see the command end, as in
    // a_finished_command_with_a_background_child_can_still_be_terminated.
    std::thread::sleep(Duration::from_millis(400));

    run.signal(libc::SIGHUP);
    if let Some(status) = run.wait_for(Duration::from_millis(500)) {
        run.fail(&format!("{case}: op run ended with {status} on a signal it was started with ignored"));
    }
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
    // The log names the reference that was refused, and only that one: the
    // other one is approved.
    let logged = requests(&sb);
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(logged[0].outcome.as_deref(), Some("not_approved"));
    assert_eq!(logged[0].reference.as_deref(), Some("op://Private/Cloudflare API/other"));
    assert!(logged[0].references.is_empty(), "{logged:?}");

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

    let script = "head -c 5000000 /dev/zero | tr '\\0' 'a'; printf '%s' \"$TOKEN\"; exit 3";
    let out = output(op_run(&sb, &project, &["--env-file=.env", "--", "sh", "-c", script]));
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

    let mut cmd =
        op_run(&sb, &project, &["--env-file=.env", "--", "sh", "-c", "read line; printf 'still have %s' \"$TOKEN\""]);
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

/// Codex with network access: the socket is reachable, but the command may
/// not write outside the workspace. `sandbox-exec` is macOS's own.
#[cfg(target_os = "macos")]
#[test]
fn a_sandboxed_call_with_several_references_is_logged_whole() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    write_env(&project, &format!("TOKEN={TOKEN_REF}\nUSER_NAME={USER_REF}\n"));
    let state_dir = sb.paths().state_dir;
    let no_writes = format!("(version 1)(allow default)(deny file-write* (subpath {:?}))", state_dir.to_str().unwrap());

    let mut cmd = sb.command("/usr/bin/sandbox-exec");
    cmd.args(["-p", &no_writes])
        .arg(sb.bin.join("op"))
        .args(["run", "--env-file=.env", "--", "true"])
        .current_dir(&project)
        .env("CODEX_THREAD_ID", "thread-1")
        .env("SESAM_REASON", "deploy");
    let out = output(cmd);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));

    let logged = requests(&sb);
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(logged[0].outcome.as_deref(), Some("served"));
    assert_eq!(logged[0].agent.as_deref(), Some("Codex"));
    assert_eq!(logged[0].references, [TOKEN_REF, USER_REF]);
}
