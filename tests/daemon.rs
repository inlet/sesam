//! The background process: it serves what was loaded, and nothing after
//! expiry or lock.

mod support;

use sesam::log;
use sesam::protocol::{Code, ProjectStatus, Request, Response};
use std::os::unix::net::{UnixListener, UnixStream};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{fixture, secret, Sandbox, TOKEN_REF, TOKEN_VALUE};

const HOUR: Duration = Duration::from_secs(3600);

fn resolve(project: &str, refs: &[&str]) -> Request {
    Request::Resolve { project: project.to_string(), refs: refs.iter().map(|r| r.to_string()).collect() }
}

fn status(sb: &Sandbox) -> (u64, u32, Vec<ProjectStatus>) {
    match sb.request(&Request::Status) {
        Ok(Response::Status { expires_at, pid, projects }) => (expires_at, pid, projects),
        other => panic!("no status: {other:?}"),
    }
}

fn process_exists(pid: u32) -> bool {
    // SAFETY: signal 0 only checks whether the process exists.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

#[test]
fn load_then_resolve_returns_the_values() {
    let sb = Sandbox::new();
    sb.load(HOUR, fixture("p1"));

    let answer = sb.request(&resolve("p1", &[TOKEN_REF, "op://vlt1/itm2/username"]));
    assert_eq!(answer, Ok(Response::Values { values: vec![secret(TOKEN_VALUE), secret("patrick")] }));

    let (_, _, projects) = status(&sb);
    assert_eq!(projects, [ProjectStatus { id: "p1".into(), name: "bleep".into(), entries: 4 }]);
}

#[test]
fn resolve_is_all_or_nothing_and_names_the_failing_reference() {
    let sb = Sandbox::new();
    sb.load(HOUR, fixture("p1"));

    let other = "op://Private/Cloudflare API/other";
    assert_eq!(
        sb.request(&resolve("p1", &[TOKEN_REF, other])),
        Ok(Response::Refused { code: Code::NotApproved, reference: Some(other.to_string()) })
    );

    let missing = "op://Private/App Store Connect/nope";
    assert_eq!(
        sb.request(&resolve("p1", &[missing])),
        Ok(Response::Refused { code: Code::NotFound, reference: Some(missing.to_string()) })
    );

    assert_eq!(
        sb.request(&resolve("p1", &["not a reference"])),
        Ok(Response::Refused { code: Code::NotApproved, reference: Some("not a reference".to_string()) })
    );
}

#[test]
fn unknown_project_is_not_approved() {
    let sb = Sandbox::new();
    sb.load(HOUR, fixture("p1"));

    assert_eq!(
        sb.request(&resolve("other", &[TOKEN_REF])),
        Ok(Response::Refused { code: Code::NotApproved, reference: Some(TOKEN_REF.to_string()) })
    );
}

#[test]
fn no_daemon_is_locked() {
    let sb = Sandbox::new();
    let started = Instant::now();
    assert_eq!(sb.request(&Request::Status), Err(Code::Locked));
    assert!(started.elapsed() < Duration::from_millis(500));
}

#[test]
fn expiry_wipes_and_reports_expired() {
    let sb = Sandbox::new();
    sb.load(Duration::from_secs(2), fixture("p1"));
    let (_, pid, _) = status(&sb);
    assert!(process_exists(pid));

    sleep(Duration::from_millis(3200));

    assert_eq!(sb.request(&resolve("p1", &[TOKEN_REF])), Err(Code::Expired));
    assert!(!sb.paths().socket().exists(), "the socket file is still there");
    assert!(!process_exists(pid), "the background process is still running");
    assert!(log::read(&sb.paths()).iter().any(|e| e.event == "expire"));
}

#[test]
fn stale_socket_reports_locked_at_once() {
    let sb = Sandbox::new();
    let paths = sb.paths();
    std::fs::create_dir_all(&paths.state_dir).unwrap();
    drop(UnixListener::bind(paths.socket()).unwrap());
    assert!(paths.socket().exists());

    let started = Instant::now();
    assert_eq!(sb.request(&Request::Status), Err(Code::Locked));
    assert!(started.elapsed() < Duration::from_millis(500));
}

#[test]
fn second_load_replaces_values_and_restarts_the_clock() {
    let sb = Sandbox::new();
    sb.load(Duration::from_secs(60), fixture("p1"));
    let (first_expiry, first_pid, _) = status(&sb);

    sb.load(HOUR, fixture("p2"));
    let (second_expiry, second_pid, projects) = status(&sb);

    assert_eq!(second_pid, first_pid, "a second background process was started");
    assert!(second_expiry >= first_expiry + 3000);
    assert_eq!(projects.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["p2"]);
    assert_eq!(
        sb.request(&resolve("p1", &[TOKEN_REF])),
        Ok(Response::Refused { code: Code::NotApproved, reference: Some(TOKEN_REF.to_string()) })
    );
    assert_eq!(sb.request(&resolve("p2", &[TOKEN_REF])), Ok(Response::Values { values: vec![secret(TOKEN_VALUE)] }));
}

#[test]
fn expiry_is_capped_at_twelve_hours() {
    let sb = Sandbox::new();
    sb.load(Duration::from_secs(100 * 3600), fixture("p1"));
    let (expires_at, _, _) = status(&sb);
    assert!(expires_at <= log::now() + 12 * 3600 + 5);
    assert!(expires_at >= log::now() + 12 * 3600 - 5);
}

#[test]
fn lock_wipes_and_then_reports_locked() {
    let sb = Sandbox::new();
    sb.load(HOUR, fixture("p1"));
    let (_, pid, _) = status(&sb);
    assert!(sb.paths().state_file().exists());

    assert_eq!(sb.request(&Request::Lock), Ok(Response::Ok));
    sleep(Duration::from_millis(300));

    assert_eq!(sb.request(&resolve("p1", &[TOKEN_REF])), Err(Code::Locked));
    assert!(!sb.paths().state_file().exists());
    assert!(!sb.paths().socket().exists());
    assert!(!process_exists(pid));
    assert!(log::read(&sb.paths()).iter().any(|e| e.event == "lock"));
}

#[test]
fn forget_drops_one_project_and_keeps_the_others_unlocked() {
    let sb = Sandbox::new();
    let mut projects = fixture("p1");
    projects.extend(fixture("p2"));
    sb.load(HOUR, projects);

    assert_eq!(sb.request(&Request::Forget { project: "p1".into() }), Ok(Response::Ok));

    let refused = Response::Refused { code: Code::NotApproved, reference: Some(TOKEN_REF.into()) };
    assert_eq!(sb.request(&resolve("p1", &[TOKEN_REF])), Ok(refused));
    assert_eq!(sb.request(&resolve("p2", &[TOKEN_REF])), Ok(Response::Values { values: vec![secret(TOKEN_VALUE)] }));
    let (_, _, projects) = status(&sb);
    assert_eq!(projects.iter().map(|project| project.id.as_str()).collect::<Vec<_>>(), ["p2"]);
    // A project that holds nothing has nothing to drop.
    assert_eq!(sb.request(&Request::Forget { project: "p1".into() }), Ok(Response::Ok));
}

#[test]
fn silent_client_does_not_block_others() {
    let sb = Sandbox::new();
    sb.load(HOUR, fixture("p1"));

    let _silent = UnixStream::connect(sb.paths().socket()).unwrap();
    let started = Instant::now();
    assert!(matches!(sb.request(&resolve("p1", &[TOKEN_REF])), Ok(Response::Values { .. })));
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn item_request_returns_ids_and_names_only() {
    let sb = Sandbox::new();
    sb.load(HOUR, fixture("p1"));

    let item = |name: &str, vault: Option<&str>| {
        sb.request(&Request::Item {
            project: "p1".to_string(),
            item: name.to_string(),
            vault: vault.map(str::to_string),
        })
    };
    assert_eq!(
        item("App Store Connect", None),
        Ok(Response::Item {
            id: "itm2".into(),
            title: "App Store Connect".into(),
            vault_id: "vlt1".into(),
            vault_name: "Private".into(),
        })
    );
    assert!(matches!(item("itm1", Some("Private")), Ok(Response::Item { .. })));
    assert_eq!(
        item("Unknown", Some("Private")),
        Ok(Response::Refused { code: Code::NotApproved, reference: Some("op://Private/Unknown".into()) })
    );
}

#[test]
fn codes_have_distinct_exit_codes() {
    let expected = [
        (Code::Unsupported, 64, "unsupported"),
        (Code::NoReason, 65, "no_reason"),
        (Code::NoManifest, 66, "no_manifest"),
        (Code::NotFound, 67, "not_found"),
        (Code::Locked, 69, "locked"),
        (Code::Internal, 70, "internal"),
        (Code::Expired, 75, "expired"),
        (Code::NotApproved, 77, "not_approved"),
        (Code::Sandboxed, 78, "sandboxed"),
    ];
    assert_eq!(Code::ALL.len(), expected.len());
    for (code, exit, word) in expected {
        assert_eq!(code.exit_code(), exit);
        assert_eq!(code.as_str(), word);
        assert_eq!(serde_json::to_string(&code).unwrap(), format!("\"{word}\""));
    }
}

/// A stand-in for the notification command: it appends its argument to a
/// file. Returns the command and the file.
fn notify_stub(sb: &Sandbox) -> (std::path::PathBuf, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let script = sb.home.join("notify.sh");
    let record = sb.home.join("notified.txt");
    std::fs::write(&script, format!("#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{}'\n", record.display())).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    (script, record)
}

fn notified(record: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(record).unwrap_or_default().lines().map(str::to_string).collect()
}

#[test]
fn warning_fires_once_when_secrets_were_used() {
    let sb = Sandbox::new();
    let (script, record) = notify_stub(&sb);
    sb.start_daemon(&[("SESAM_NOTIFY_CMD", script.as_os_str())]);

    // Twenty seconds is already inside the last half hour.
    sb.load(Duration::from_secs(20), fixture("p1"));
    sleep(Duration::from_millis(900));
    assert!(notified(&record).is_empty(), "warned although nothing was served");

    assert!(matches!(sb.request(&resolve("p1", &[TOKEN_REF])), Ok(Response::Values { .. })));
    sleep(Duration::from_millis(1500));
    let lines = notified(&record);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("Unlock ends at "), "{}", lines[0]);
    assert!(lines[0].ends_with(" and agents are still using secrets. Run 'sesam unlock' to extend."), "{}", lines[0]);

    // Unlocking again makes a later warning possible again.
    sb.load(Duration::from_secs(20), fixture("p1"));
    sleep(Duration::from_millis(1500));
    assert_eq!(notified(&record).len(), 2);
}

#[test]
fn no_warning_when_nothing_was_served() {
    let sb = Sandbox::new();
    let (script, record) = notify_stub(&sb);
    sb.start_daemon(&[("SESAM_NOTIFY_CMD", script.as_os_str())]);

    sb.load(Duration::from_secs(20), fixture("p1"));
    // A refused request is not use.
    assert!(matches!(sb.request(&resolve("p1", &["op://Private/Cloudflare API/other"])), Ok(Response::Refused { .. })));
    assert!(matches!(sb.request(&Request::Status), Ok(Response::Status { .. })));
    sleep(Duration::from_millis(1500));

    assert!(notified(&record).is_empty(), "{:?}", notified(&record));
}

#[test]
fn only_requests_are_logged_on_a_clients_behalf() {
    let sb = Sandbox::new();
    sb.load(HOUR, fixture("p1"));
    let event = |kind: &str| sesam::log::Event {
        time: 10,
        event: kind.to_string(),
        reference: Some("op://Private/A/token".to_string()),
        outcome: Some("served".to_string()),
        ..sesam::log::Event::default()
    };

    let call = |kind: &str| sesam::log::Event {
        reference: None,
        references: vec!["op://Private/A/token".to_string(), "op://Private/B/token".to_string()],
        ..event(kind)
    };

    assert_eq!(sb.request(&Request::Record { event: event("request") }), Ok(Response::Ok));
    assert!(matches!(sb.request(&Request::Record { event: event("approve") }), Ok(Response::Refused { .. })));
    assert_eq!(sb.request(&Request::RecordCall { event: call("request") }), Ok(Response::Ok));
    assert!(matches!(sb.request(&Request::RecordCall { event: call("approve") }), Ok(Response::Refused { .. })));

    let logged: Vec<sesam::log::Event> = log::read(&sb.paths()).into_iter().filter(|e| e.event != "unlock").collect();
    assert_eq!(logged, [event("request"), call("request")]);
}

#[cfg(target_os = "linux")]
#[test]
fn the_background_process_is_closed_to_other_processes_of_the_owner() {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        return; // root reads every /proc file; run the suite as a user
    }
    let sb = Sandbox::new();
    sb.loaded_project("bleep");
    let (_, pid, _) = status(&sb);

    let environ = std::fs::read(format!("/proc/{pid}/environ"));
    assert!(
        matches!(&environ, Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied),
        "another process of the owner could read the environment of the background process"
    );
    let limits = std::fs::read_to_string(format!("/proc/{pid}/limits")).unwrap();
    let core = limits.lines().find(|line| line.starts_with("Max core file size")).unwrap();
    assert_eq!(core.split_whitespace().skip(4).take(2).collect::<Vec<_>>(), ["0", "0"]);
}
