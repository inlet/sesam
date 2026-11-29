//! The `sesam` command as the owner and an agent run it.

mod support;

use sesam::log::{self, Event, Proc};
use sesam::timefmt;
use sesam::vault::ProjectSecrets;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Output, Stdio};
use std::thread::sleep;
use std::time::Duration;
use support::{fixture, fixture_secrets, stderr, stdout, version_words, NoConfirmation, Sandbox, HOUR};

fn sesam(sb: &Sandbox, dir: &Path, in_agent_session: bool, args: &[&str]) -> Output {
    let mut cmd = sb.sesam();
    cmd.current_dir(dir).args(args).stdin(Stdio::null());
    if in_agent_session {
        cmd.env("CLAUDECODE", "1").env("CLAUDE_CODE_CHILD_SESSION", "1");
    }
    cmd.output().expect("run sesam")
}

fn is_clock(text: &str) -> bool {
    text.len() == 5 && text.as_bytes()[2] == b':'
}

#[test]
fn check_exit_codes_follow_the_state() {
    let sb = Sandbox::new();
    let project = sb.project_with_manifest("bleep");

    // Locked: nothing is running.
    let locked = sesam(&sb, &project, true, &["check"]);
    assert_eq!(locked.status.code(), Some(69));
    assert!(stderr(&locked).starts_with("sesam: locked: "));
    assert_eq!(stdout(&locked), "");

    // Unlocked for another project only.
    sb.load(HOUR, fixture("some-other-project"));
    let not_loaded = sesam(&sb, &project, true, &["check"]);
    assert_eq!(not_loaded.status.code(), Some(77));
    assert_eq!(stderr(&not_loaded), "sesam: not_approved: nothing is approved for this project yet.\n");

    // No manifest, and outside any project.
    let bare = sb.git_project("bare");
    assert_eq!(sesam(&sb, &bare, true, &["check"]).status.code(), Some(66));
    assert_eq!(sesam(&sb, &sb.home, true, &["check"]).status.code(), Some(66));

    // Unlocked for this project: no reason is needed to ask.
    sb.load(HOUR, fixture(&sb.project_id(&project)));
    let available = sesam(&sb, &project, true, &["check"]);
    assert_eq!(available.status.code(), Some(0), "stderr: {}", stderr(&available));
    let line = stdout(&available);
    let time =
        line.strip_prefix("sesam: available until ").and_then(|rest| rest.strip_suffix(" (4 entries for bleep)\n"));
    assert!(time.is_some_and(is_clock), "{line:?}");

    // Expired.
    sb.load(Duration::from_secs(1), fixture(&sb.project_id(&project)));
    sleep(Duration::from_millis(1700));
    let expired = sesam(&sb, &project, true, &["check"]);
    assert_eq!(expired.status.code(), Some(75));
    assert!(stderr(&expired).starts_with("sesam: expired: "));
}

#[test]
fn status_lists_projects_and_expiry() {
    let sb = Sandbox::new();

    let locked = sesam(&sb, &sb.home, false, &["status"]);
    assert_eq!(locked.status.code(), Some(0));
    assert_eq!(stdout(&locked), "Locked.\n");

    // A background process that answers but holds nothing: started and
    // not loaded yet, or at the end of its unlock.
    sb.start_daemon(&[("SESAM_NOTIFY_CMD", std::ffi::OsStr::new("/usr/bin/true"))]);
    let empty = sesam(&sb, &sb.home, false, &["status"]);
    assert_eq!(empty.status.code(), Some(0), "stderr: {}", stderr(&empty));
    assert_eq!(stdout(&empty), "Locked.\n");

    sb.load(HOUR, fixture("p1"));
    let unlocked = sesam(&sb, &sb.home, false, &["status"]);
    assert_eq!(unlocked.status.code(), Some(0));
    let text = stdout(&unlocked);
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].strip_prefix("Unlocked until ").is_some_and(is_clock), "{text}");
    assert_eq!(lines[1..], ["  bleep  4 entries"]);
}

/// A project's name is its directory's name, which an agent can choose. An
/// escape sequence or a right-to-left override in it must not rewrite or
/// turn around the list the owner checks, and the columns stay aligned.
#[test]
fn status_shows_names_with_control_and_format_characters_replaced() {
    let sb = Sandbox::new();
    let odd = ProjectSecrets { name: "ok\u{1b}[2K\u{202E}x".to_string(), ..fixture_secrets() };
    sb.load(HOUR, BTreeMap::from([("a".to_string(), odd), ("b".to_string(), fixture_secrets())]));

    let out = sesam(&sb, &sb.home, false, &["status"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[1..], ["  ok\u{FFFD}[2K\u{FFFD}x  4 entries", "  bleep     4 entries"], "{text:?}");
    assert!(!text.contains(['\u{1b}', '\u{202E}']), "{text:?}");
}

/// A terminal gives a CJK character or an emoji two columns, an emoji
/// built with a zero-width joiner two for the whole of it, and a combining
/// accent none. The entries start in one column all the same.
#[test]
fn status_lines_up_wide_zero_width_and_emoji_names() {
    let sb = Sandbox::new();
    let names = ["bleep", "日本", "cafe\u{301}", "🚀-app", "\u{1F469}\u{200D}\u{1F4BB}"];
    let projects = ["a", "b", "c", "d", "e"]
        .into_iter()
        .zip(names)
        .map(|(id, name)| (id.to_string(), ProjectSecrets { name: name.to_string(), ..fixture_secrets() }));
    sb.load(HOUR, projects.collect());

    let out = sesam(&sb, &sb.home, false, &["status"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[1..],
        [
            "  bleep   4 entries",
            "  日本    4 entries",
            "  cafe\u{301}    4 entries",
            "  🚀-app  4 entries",
            "  \u{1F469}\u{200D}\u{1F4BB}      4 entries",
        ],
        "{text:?}"
    );
}

/// `sesam check` names the project it runs in, by its directory's name.
#[test]
fn check_shows_the_name_with_control_and_format_characters_replaced() {
    let sb = Sandbox::new();
    let project = sb.project_with_manifest("ok\u{1b}[2K\u{202E}x");
    sb.load(HOUR, fixture(&sb.project_id(&project)));

    let out = sesam(&sb, &project, true, &["check"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let line = stdout(&out);
    assert!(line.ends_with(" (4 entries for ok\u{FFFD}[2K\u{FFFD}x)\n"), "{line:?}");
    assert!(!line.contains(['\u{1b}', '\u{202E}']), "{line:?}");
}

const STATUS_NOT_CONFIRMED: &str = "sesam: the background process did not confirm whether sesam is locked. \
     It may hold values until the unlock ends; run `sesam lock`, or end the `sesam daemon` process.\n";

#[test]
fn a_status_that_is_not_answered_is_reported() {
    let sb = Sandbox::new();

    // The owner runs `sesam status` to check that everything is closed. A
    // background process that does not answer may still hold values.
    for how in NoConfirmation::ALL {
        sb.background_process_without_confirmation(how);
        let out = sesam(&sb, &sb.home, false, &["status"]);
        assert_eq!(out.status.code(), Some(70), "{how:?}");
        assert_eq!(stdout(&out), "", "{how:?}");
        assert_eq!(stderr(&out), STATUS_NOT_CONFIRMED, "{how:?}");
    }

    // A background process that may not be reached, as from a sandbox.
    // Root passes every permission check, so this part needs another user.
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        let state_dir = &sb.paths().state_dir;
        std::fs::set_permissions(state_dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        let out = sesam(&sb, &sb.home, false, &["status"]);
        std::fs::set_permissions(state_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(out.status.code(), Some(70), "stdout: {}", stdout(&out));
        assert_eq!(stderr(&out), STATUS_NOT_CONFIRMED);
    }

    // A socket that nobody listens on any more, as a crash leaves it:
    // nothing runs, so nothing is held.
    sb.stale_socket();
    let stale = sesam(&sb, &sb.home, false, &["status"]);
    assert_eq!(stale.status.code(), Some(0), "stderr: {}", stderr(&stale));
    assert_eq!(stdout(&stale), "Locked.\n");
}

#[test]
fn lock_is_harmless_when_nothing_is_unlocked() {
    let sb = Sandbox::new();
    let project = sb.project_with_manifest("bleep");

    let nothing = sesam(&sb, &project, false, &["lock"]);
    assert_eq!(nothing.status.code(), Some(0));
    assert_eq!(stdout(&nothing), "Locked.\n");

    sb.load(HOUR, fixture(&sb.project_id(&project)));
    assert_eq!(sesam(&sb, &project, true, &["check"]).status.code(), Some(0));
    let locked = sesam(&sb, &project, false, &["lock"]);
    assert_eq!(locked.status.code(), Some(0));
    assert_eq!(stdout(&locked), "Locked.\n");
    sleep(Duration::from_millis(300));
    assert_eq!(sesam(&sb, &project, true, &["check"]).status.code(), Some(69));

    // A socket that nobody listens on any more, as a crash leaves it.
    drop(UnixListener::bind(sb.paths().socket()).unwrap());
    let stale = sesam(&sb, &project, false, &["lock"]);
    assert_eq!(stale.status.code(), Some(0), "stderr: {}", stderr(&stale));
    assert_eq!(stdout(&stale), "Locked.\n");
}

#[test]
fn lock_refuses_in_agent_session_but_needs_no_terminal() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");

    // An agent, by mistake or told so by what it read, would end every
    // session's access.
    let inside = sesam(&sb, &project, true, &["lock"]);
    assert_eq!(inside.status.code(), Some(64));
    assert_eq!(stdout(&inside), "");
    assert_eq!(stderr(&inside), "sesam: lock must be run by the owner, outside an agent session.\n");
    assert_eq!(sesam(&sb, &project, true, &["check"]).status.code(), Some(0));

    // The owner may lock from a script, a shortcut or when the screen
    // locks: stdin is not a terminal here.
    let owner = sesam(&sb, &project, false, &["lock"]);
    assert_eq!(owner.status.code(), Some(0), "stderr: {}", stderr(&owner));
    assert_eq!(stdout(&owner), "Locked.\n");
    sleep(Duration::from_millis(300));
    assert_eq!(sesam(&sb, &project, true, &["check"]).status.code(), Some(69));
}

const NOT_CONFIRMED: &str = "sesam: the background process did not confirm the lock. \
     It may hold values until the unlock ends; run `sesam lock` again, or end the `sesam daemon` process.\n";

#[test]
fn a_lock_that_is_not_confirmed_is_reported() {
    let sb = Sandbox::new();

    for how in NoConfirmation::ALL {
        sb.background_process_without_confirmation(how);
        let out = sesam(&sb, &sb.home, false, &["lock"]);
        assert_eq!(out.status.code(), Some(70), "{how:?}");
        assert_eq!(stdout(&out), "", "{how:?}");
        assert_eq!(stderr(&out), NOT_CONFIRMED, "{how:?}");
    }

    // A background process that may not be reached, as from a sandbox.
    // Root passes every permission check, so this part needs another user.
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        let state_dir = &sb.paths().state_dir;
        std::fs::set_permissions(state_dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        let out = sesam(&sb, &sb.home, false, &["lock"]);
        std::fs::set_permissions(state_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(out.status.code(), Some(70), "stderr: {}", stderr(&out));
        assert_eq!(stderr(&out), NOT_CONFIRMED);
    }

    // Leave nothing for the sandbox to lock when it is dropped.
    std::fs::remove_file(sb.paths().socket()).unwrap();
}

#[test]
fn log_filters_refusals() {
    let sb = Sandbox::new();
    let request = |time: u64, project: &str, outcome: &str, reason: &str| Event {
        time,
        event: "request".to_string(),
        project: Some(project.to_string()),
        kind: Some("read".to_string()),
        reference: Some("op://Private/A/token".to_string()),
        reason: Some(reason.to_string()),
        outcome: Some(outcome.to_string()),
        ..Event::default()
    };
    let now = log::now();
    let paths = sb.paths();
    log::append(&paths, &request(now - 7200, "bleep", "locked", "two hours ago"));
    log::append(&paths, &request(now - 60, "bleep", "served", "run the tests"));
    log::append(&paths, &request(now - 30, "other", "not_approved", "try it"));
    log::append(&paths, &Event { time: now - 10, event: "unlock".to_string(), ..Event::default() });

    let lines = |args: &[&str]| -> Vec<String> {
        let out = sesam(&sb, &sb.home, false, args);
        assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
        stdout(&out).lines().map(str::to_string).collect()
    };

    let all = lines(&["log"]);
    assert_eq!(all.len(), 4);
    assert!(all[1].contains("bleep") && all[1].contains("request/served") && all[1].contains("read"));
    assert!(all[1].contains("op://Private/A/token") && all[1].ends_with("\"run the tests\""), "{}", all[1]);
    assert!(all[3].contains("unlock"));

    let refused = lines(&["log", "--refused"]);
    assert_eq!(refused.len(), 2);
    assert!(refused[0].contains("request/locked") && refused[1].contains("request/not_approved"));

    assert_eq!(lines(&["log", "--project", "other"]).len(), 1);
    assert_eq!(lines(&["log", "--since", "1h"]).len(), 3);
    assert_eq!(lines(&["log", "--project=bleep", "--since=1h", "--refused"]).len(), 0);
}

/// `--verbose` adds, under each event, what it holds of the agent, its
/// session, the directory and the processes, also with the filters.
#[test]
// The first event names every field there is now; `..Event::default()`
// keeps it compiling when `Event` gets one more.
#[allow(clippy::needless_update)]
fn log_verbose_shows_who_asked_from_where() {
    let sb = Sandbox::new();
    let now = log::now();
    let (first, second, third) = (now - 300, now - 200, now - 100);
    let proc = |pid: i32, exe: &str| Proc { pid, exe: exe.to_string() };
    let paths = sb.paths();
    log::append(
        &paths,
        &Event {
            time: first,
            event: "request".to_string(),
            project: Some("bleep".to_string()),
            cwd: Some("/work/bleep".to_string()),
            session: Some("5c1d2e3f".to_string()),
            agent: Some("Claude Code".to_string()),
            kind: Some("read".to_string()),
            reference: Some("op://Private/A/token".to_string()),
            reason: Some("run the tests".to_string()),
            outcome: Some("served".to_string()),
            processes: vec![proc(81234, "/bin/zsh"), proc(900, "/Applications/Ghostty.app/Contents/MacOS/ghostty")],
            ..Event::default()
        },
    );
    // No session, an executable that was not found, and a directory an
    // agent named with an escape sequence in it.
    log::append(
        &paths,
        &Event {
            time: second,
            event: "request".to_string(),
            project: Some("other".to_string()),
            cwd: Some("/work/other\u{1b}[2K".to_string()),
            agent: Some("Codex".to_string()),
            kind: Some("run".to_string()),
            reference: Some("op://Private/B/key".to_string()),
            reason: Some("deploy".to_string()),
            outcome: Some("locked".to_string()),
            processes: vec![proc(4242, "")],
            ..Event::default()
        },
    );
    log::append(&paths, &Event { time: third, event: "unlock".to_string(), ..Event::default() });

    let first_block = format!(
        "{}  bleep  request/served  read  op://Private/A/token  \"run the tests\"\n\
         \x20   agent      Claude Code\n\
         \x20   session    5c1d2e3f\n\
         \x20   directory  /work/bleep\n\
         \x20   processes  81234  /bin/zsh\n\
         \x20                900  /Applications/Ghostty.app/Contents/MacOS/ghostty\n",
        timefmt::date_clock(first)
    );
    let second_block = format!(
        "{}  other  request/locked  run  op://Private/B/key  \"deploy\"\n\
         \x20   agent      Codex\n\
         \x20   directory  /work/other\u{FFFD}[2K\n\
         \x20   processes  4242\n",
        timefmt::date_clock(second)
    );
    let third_block = format!("{}  -  unlock\n", timefmt::date_clock(third));

    let output = |args: &[&str]| -> String {
        let out = sesam(&sb, &sb.home, false, args);
        assert_eq!(out.status.code(), Some(0), "{args:?}: {}", stderr(&out));
        stdout(&out)
    };

    assert_eq!(output(&["log", "--verbose"]), format!("{first_block}{second_block}{third_block}"));
    assert_eq!(output(&["log", "--verbose", "--since", "1h"]), format!("{first_block}{second_block}{third_block}"));
    assert_eq!(output(&["log", "--verbose", "--refused"]), second_block);
    assert_eq!(output(&["log", "--project", "bleep", "--verbose"]), first_block);
    // Without the flag, only the first line of each.
    let first_lines: String = [&first_block, &second_block, &third_block]
        .iter()
        .map(|block| block.split_inclusive('\n').next().unwrap())
        .collect();
    assert_eq!(output(&["log"]), first_lines);
}

/// The reason is the agent's own text. An escape sequence in it must not
/// rewrite the lines the owner reads, as it must not in `sesam unlock`.
#[test]
fn log_shows_no_control_characters() {
    let sb = Sandbox::new();
    let event = Event {
        time: log::now(),
        event: "request".to_string(),
        project: Some("bleep".to_string()),
        kind: Some("read".to_string()),
        reference: Some("op://Private/A/token".to_string()),
        reason: Some("run\u{1b}[2K\rfake".to_string()),
        outcome: Some("served".to_string()),
        ..Event::default()
    };
    log::append(&sb.paths(), &event);

    let out = sesam(&sb, &sb.home, false, &["log"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    assert!(text.ends_with("\"run\u{FFFD}[2K\u{FFFD}fake\"\n"), "{text:?}");
    assert!(!text.contains(['\u{1b}', '\r']), "{text:?}");
}

/// Nor can a format character, such as a right-to-left override in a
/// project name or a zero-width space in a reference, change how the line
/// reads.
#[test]
fn log_shows_no_format_characters() {
    let sb = Sandbox::new();
    let time = log::now();
    let event = Event {
        time,
        event: "request".to_string(),
        project: Some("ok\u{202E}evil".to_string()),
        cwd: Some("/work/ok\u{202E}evil".to_string()),
        kind: Some("read".to_string()),
        reference: Some("op://Private/Cloudflare API/to\u{200B}ken".to_string()),
        reason: Some("\u{1F469}\u{200D}\u{1F4BB} run the tests\u{2028}\u{2066}hidden\u{2069}".to_string()),
        outcome: Some("locked".to_string()),
        ..Event::default()
    };
    log::append(&sb.paths(), &event);

    let out = sesam(&sb, &sb.home, false, &["log", "--verbose"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out),
        format!(
            "{}  ok\u{FFFD}evil  request/locked  read  op://Private/Cloudflare API/to\u{FFFD}ken  \
             \"\u{1F469}\u{200D}\u{1F4BB} run the tests\u{FFFD}\u{FFFD}hidden\u{FFFD}\"\n\
             \x20   directory  /work/ok\u{FFFD}evil\n",
            timefmt::date_clock(time)
        )
    );
}

#[test]
fn log_shows_a_call_with_several_references_on_one_line() {
    let sb = Sandbox::new();
    let call = |time: u64, kind: &str, refs: &[&str], outcome: &str, reason: &str| {
        let refs: Vec<String> = refs.iter().map(|reference| format!("op://Private/{reference}/token")).collect();
        let (reference, references) = match refs.as_slice() {
            [one] => (Some(one.clone()), Vec::new()),
            several => (None, several.to_vec()),
        };
        Event {
            time,
            event: "request".to_string(),
            project: Some("bleep".to_string()),
            kind: Some(kind.to_string()),
            reference,
            references,
            reason: Some(reason.to_string()),
            outcome: Some(outcome.to_string()),
            ..Event::default()
        }
    };
    let now = log::now();
    let paths = sb.paths();
    // A line from before calls were logged as one request.
    log::append(&paths, &call(now - 100, "read", &["A"], "served", "run the tests"));
    log::append(&paths, &call(now - 60, "run", &["A", "B", "C"], "served", "start the dashboard"));
    log::append(&paths, &call(now - 30, "run", &["A", "B"], "locked", "try it"));

    let lines = |args: &[&str]| -> Vec<String> {
        let out = sesam(&sb, &sb.home, false, args);
        assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
        stdout(&out).lines().map(str::to_string).collect()
    };

    let all = lines(&["log"]);
    assert_eq!(all.len(), 3, "{all:?}");
    assert!(all[0].ends_with("  request/served  read  op://Private/A/token  \"run the tests\""), "{}", all[0]);
    assert!(
        all[1].ends_with("  request/served  run  op://Private/A/token (and 2 more)  \"start the dashboard\""),
        "{}",
        all[1]
    );
    let refused = lines(&["log", "--refused"]);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0].ends_with("  request/locked  run  op://Private/A/token (and 1 more)  \"try it\""),
        "{}",
        refused[0]
    );

    // `--verbose` lists every reference of a call that asked for several.
    let verbose = lines(&["log", "--verbose", "--refused"]);
    assert_eq!(verbose[0], refused[0]);
    assert_eq!(verbose[1..], ["    asked for  op://Private/A/token", "               op://Private/B/token"]);
    let verbose = lines(&["log", "--verbose"]);
    assert_eq!(verbose.len(), 3 + 3 + 2, "{verbose:#?}");
    assert_eq!(
        verbose[2..5],
        [
            "    asked for  op://Private/A/token",
            "               op://Private/B/token",
            "               op://Private/C/token"
        ],
        "{verbose:#?}"
    );
}

/// `sesam log | head -3` stops reading once it has its lines. The output is
/// far longer than a pipe holds, so sesam is still writing when the reader
/// goes away. Nobody reads any more, which is what the owner asked for: no
/// message, no failure. The first event holds so many processes that under
/// `--verbose` every write after the first line is one of its details.
#[test]
fn log_stops_quietly_when_the_reader_goes_away() {
    let sb = Sandbox::new();
    let paths = sb.paths();
    let start = log::now() - 5000;
    for number in 1..=5000 {
        let processes = match number {
            1 => (1..=5000).map(|pid| Proc { pid, exe: "/bin/zsh".to_string() }).collect(),
            _ => Vec::new(),
        };
        let event = Event {
            time: start + number,
            event: "request".to_string(),
            project: Some("bleep".to_string()),
            kind: Some("read".to_string()),
            reference: Some("op://Private/A/token".to_string()),
            reason: Some(format!("line {number}")),
            outcome: Some("served".to_string()),
            processes,
            ..Event::default()
        };
        assert!(log::append(&paths, &event));
    }

    for args in [&["log"][..], &["log", "--verbose"]] {
        let mut child = sb
            .sesam()
            .current_dir(&sb.home)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start sesam log");
        let mut reader = BufReader::new(child.stdout.take().expect("stdout"));
        let first: Vec<String> = (0..3)
            .map(|_| {
                let mut line = String::new();
                reader.read_line(&mut line).expect("read a line");
                line
            })
            .collect();
        drop(reader);
        let out = child.wait_with_output().expect("wait for sesam log");

        assert_eq!(stderr(&out), "", "{args:?}");
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        if args.len() == 1 {
            assert!(first[0].ends_with("  \"line 1\"\n"), "{first:?}");
            assert!(first[1].ends_with("  \"line 2\"\n"), "{first:?}");
            assert!(first[2].ends_with("  \"line 3\"\n"), "{first:?}");
        } else {
            assert!(first[0].ends_with("  \"line 1\"\n"), "{first:?}");
            assert_eq!(first[1], "    processes     1  /bin/zsh\n");
            assert_eq!(first[2], format!("{}2  /bin/zsh\n", " ".repeat(18)));
        }
    }
}

/// Output that cannot be written for another reason than a reader that
/// went away is reported, here a full disk: the owner must not take a cut
/// off log for the whole of it.
#[cfg(target_os = "linux")]
#[test]
fn log_reports_output_it_cannot_write() {
    let sb = Sandbox::new();
    assert!(log::append(&sb.paths(), &Event { time: log::now(), event: "unlock".to_string(), ..Event::default() }));
    let full = std::fs::OpenOptions::new().write(true).open("/dev/full").expect("open /dev/full");

    let out = sb
        .sesam()
        .current_dir(&sb.home)
        .arg("log")
        .stdin(Stdio::null())
        .stdout(full)
        .stderr(Stdio::piped())
        .output()
        .expect("run sesam log");

    assert_eq!(out.status.code(), Some(70), "stderr: {}", stderr(&out));
    let text = stderr(&out);
    assert!(text.starts_with("sesam: ") && text.contains("No space left on device"), "{text:?}");
    assert_eq!(text.lines().count(), 1, "{text:?}");
}

#[test]
fn unlock_refuses_in_agent_session_and_without_a_terminal() {
    let sb = Sandbox::new();
    let project = sb.project_with_manifest("bleep");

    let inside = sesam(&sb, &project, true, &["unlock"]);
    assert_eq!(inside.status.code(), Some(64));
    assert_eq!(stderr(&inside), "sesam: unlock must be run by the owner, outside an agent session.\n");

    // Outside Claude Code, but stdin is not a terminal here.
    let no_terminal = sesam(&sb, &project, false, &["unlock"]);
    assert_eq!(no_terminal.status.code(), Some(64));
    assert_eq!(stderr(&no_terminal), "sesam: unlock needs an interactive terminal.\n");

    let bad_duration = sesam(&sb, &project, false, &["unlock", "--for", "soon"]);
    assert_eq!(bad_duration.status.code(), Some(64));
    assert!(stderr(&bad_duration).starts_with("sesam: "), "{}", stderr(&bad_duration));

    assert!(sb.stub_calls().is_empty(), "op was run: {:?}", sb.stub_calls());
}

#[test]
fn forget_through_the_binary() {
    let sb = Sandbox::new();
    let project = sb.project_with_manifest("bleep");

    let inside = sesam(&sb, &project, true, &["forget"]);
    assert_eq!(inside.status.code(), Some(64));
    assert_eq!(stderr(&inside), "sesam: forget must be run by the owner, outside an agent session.\n");

    // Outside Claude Code, but stdin is not a terminal here.
    let no_terminal = sesam(&sb, &project, false, &["forget", "--project", "bleep"]);
    assert_eq!(no_terminal.status.code(), Some(64));
    assert_eq!(stderr(&no_terminal), "sesam: forget needs an interactive terminal.\n");

    for wrong in [&["forget", "--project"][..], &["forget", "bleep"], &["forget", "--refused"]] {
        let out = sesam(&sb, &project, false, wrong);
        assert_eq!(out.status.code(), Some(64), "{wrong:?}");
        assert!(stderr(&out).contains("usage"), "{wrong:?}: {}", stderr(&out));
    }
}

#[test]
fn usage_and_version() {
    let sb = Sandbox::new();

    let version = sesam(&sb, &sb.home, false, &["--version"]);
    assert_eq!(stdout(&version), format!("sesam {}\n", version_words()));

    let help = sesam(&sb, &sb.home, false, &["--help"]);
    assert_eq!(help.status.code(), Some(0));
    for word in ["unlock", "lock", "status", "check", "log", "forget"] {
        assert!(stdout(&help).contains(word), "usage misses {word}");
    }

    let nothing = sesam(&sb, &sb.home, false, &[]);
    assert_eq!(nothing.status.code(), Some(64));
    let unknown = sesam(&sb, &sb.home, false, &["frobnicate"]);
    assert_eq!(unknown.status.code(), Some(64));
    assert!(stderr(&unknown).contains("usage"), "{}", stderr(&unknown));
}

#[test]
fn unlock_through_the_binary_in_a_terminal() {
    // The whole path the owner takes: the real terminal console, the real
    // op as the binary finds it, the background process, and an agent's
    // check afterwards. `script` gives the command a terminal.
    use support::{write_manifest, APP_STORE_ENTRY, TOKEN_REF};
    let sb = Sandbox::new();
    sb.stub_usual_items();
    let project = sb.git_project("bleep");
    write_manifest(&project, &[TOKEN_REF, APP_STORE_ENTRY]);

    let mut cmd = sb.command("/usr/bin/script");
    // BSD `script` (macOS) takes the command after the file; util-linux
    // `script` (Linux) takes it as one line with -c.
    #[cfg(target_os = "macos")]
    cmd.args(["-q", "/dev/null"]).arg(sb.bin.join("sesam")).args(["unlock", "--for", "1h"]);
    #[cfg(target_os = "linux")]
    cmd.args(["-q", "-e", "-c"]).arg(format!("{} unlock --for 1h", sb.bin.join("sesam").display())).arg("/dev/null");
    cmd.current_dir(&project).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("run script");

    // Collect what appears on the terminal while the command runs.
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let collector = {
        use std::io::Read;
        let seen = std::sync::Arc::clone(&seen);
        let mut screen = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            while let Ok(count) = screen.read(&mut buffer) {
                if count == 0 {
                    break;
                }
                seen.lock().unwrap().extend_from_slice(&buffer[..count]);
            }
        })
    };
    let on_screen = || String::from_utf8_lossy(&seen.lock().unwrap()).into_owned();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let wait_until = |what: &str, done: &mut dyn FnMut() -> bool| {
        while !done() {
            assert!(std::time::Instant::now() < deadline, "no {what} within 20 seconds:\n{}", on_screen());
            sleep(Duration::from_millis(50));
        }
    };

    // Answer the question only once it has been asked, as a person would.
    let mut keyboard = child.stdin.take().unwrap();
    wait_until("question", &mut || on_screen().contains("Approve? [y/n]"));
    {
        use std::io::Write;
        keyboard.write_all(b"y\n").unwrap();
        keyboard.flush().unwrap();
    }
    wait_until("end of the command", &mut || child.try_wait().unwrap().is_some());
    drop(keyboard);
    collector.join().unwrap();
    let text = on_screen();

    assert!(text.contains("bleep  2 secrets, 2 new:"), "{text}");
    assert!(text.contains("Unlocked until "), "{text}");
    assert_eq!(sesam(&sb, &project, true, &["check"]).status.code(), Some(0));
    assert_eq!(sb.stub_calls()[0], "vault list --format json");
}
