//! The record of what was asked and why. One JSON line per event, appended
//! to a file only the owner can read. A value is never written here.

use crate::paths::Paths;
use serde::{Deserialize, Serialize};

/// One line of the log. `event` is `request`, `unlock`, `approve`, `lock` or
/// `expire`. For a request, `outcome` is `served` or a refusal code.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// Seconds since the Unix epoch.
    pub time: u64,
    pub event: String,
    /// The project's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The agent that asked: `Claude Code`, `Codex`, `OpenCode`, `Grok`,
    /// `pi` or `agent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// `read`, `run`, `inject` or `item`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    /// The requesting process's parents, nearest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub processes: Vec<Proc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proc {
    pub pid: i32,
    pub exe: String,
}

/// Seconds since the Unix epoch, now.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// Append one event and say whether it was written. Logging must never
/// break the caller: every error is dropped.
pub fn append(paths: &Paths, event: &Event) -> bool {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let Ok(mut line) = serde_json::to_vec(event) else { return false };
    line.push(b'\n');
    if crate::fsutil::private_dir(&paths.state_dir).is_err() {
        return false;
    }
    // O_APPEND keeps whole lines from different processes apart.
    let file = std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(paths.log_file());
    match file {
        Ok(mut file) => file.write_all(&line).is_ok(),
        Err(_) => false,
    }
}

/// All events in the order they were written. Lines that do not parse are
/// skipped.
pub fn read(paths: &Paths) -> Vec<Event> {
    let Ok(text) = std::fs::read_to_string(paths.log_file()) else {
        return Vec::new();
    };
    text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

/// This process's parents, nearest first, at most `max` of them.
pub fn ancestry(max: usize) -> Vec<Proc> {
    let mut parents = Vec::new();
    let mut pid = std::os::unix::process::parent_id() as i32;
    while pid > 1 && parents.len() < max {
        parents.push(Proc { pid, exe: executable_of(pid).unwrap_or_default() });
        match parent_of(pid) {
            Some(parent) if parent != pid => pid = parent,
            _ => break,
        }
    }
    parents
}

#[cfg(target_os = "macos")]
fn parent_of(pid: i32) -> Option<i32> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: the buffer is a zeroed proc_bsdinfo of exactly `size` bytes,
    // which the kernel fills for this flavor.
    let written = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size) };
    if written != size {
        return None;
    }
    // SAFETY: the call reported that it filled the whole struct.
    Some(unsafe { info.assume_init() }.pbi_ppid as i32)
}

#[cfg(target_os = "macos")]
fn executable_of(pid: i32) -> Option<String> {
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is valid for `buffer.len()` bytes.
    let length = unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    if length <= 0 {
        return None;
    }
    buffer.truncate(length as usize);
    String::from_utf8(buffer).ok()
}

#[cfg(target_os = "linux")]
fn parent_of(pid: i32) -> Option<i32> {
    // Not always UTF-8: the kernel cuts the command name at 15 bytes.
    ppid_from_stat(&String::from_utf8_lossy(&std::fs::read(format!("/proc/{pid}/stat")).ok()?))
}

#[cfg(target_os = "linux")]
fn executable_of(pid: i32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()?.into_os_string().into_string().ok()
}

/// The parent pid in a line of `/proc/<pid>/stat`. The command name, in
/// parentheses, comes second and may itself hold spaces and parentheses,
/// so the fields are read from after its last `)`: the state, then the
/// parent pid.
#[cfg(any(target_os = "linux", test))]
fn ppid_from_stat(stat: &str) -> Option<i32> {
    let (_, after_name) = stat.rsplit_once(')')?;
    after_name.split_whitespace().nth(1)?.parse().ok()
}

#[derive(Debug, Clone, Default)]
pub struct Filter {
    /// Only this project, by name.
    pub project: Option<String>,
    /// Only events at or after this time.
    pub since: Option<u64>,
    /// Only requests that were refused.
    pub refused_only: bool,
}

pub fn select<'a>(events: &'a [Event], filter: &Filter) -> Vec<&'a Event> {
    events
        .iter()
        .filter(|event| match &filter.project {
            Some(project) => event.project.as_deref() == Some(project.as_str()),
            None => true,
        })
        .filter(|event| filter.since.is_none_or(|since| event.time >= since))
        .filter(|event| {
            !filter.refused_only
                || (event.event == "request" && event.outcome.as_deref() != Some("served"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn temp_paths() -> (tempfile::TempDir, Paths) {
        let dir = tempfile::Builder::new().prefix("sesam").tempdir_in("/tmp").unwrap();
        let paths = Paths::under(dir.path());
        (dir, paths)
    }

    fn request(time: u64, project: &str, outcome: &str) -> Event {
        Event {
            time,
            event: "request".to_string(),
            project: Some(project.to_string()),
            kind: Some("read".to_string()),
            reference: Some("op://Private/A/token".to_string()),
            reason: Some("run the tests".to_string()),
            outcome: Some(outcome.to_string()),
            processes: vec![Proc { pid: 42, exe: "/bin/zsh".to_string() }],
            ..Event::default()
        }
    }

    #[test]
    fn append_then_read_keeps_order_and_fields() {
        let (_dir, paths) = temp_paths();
        let first = request(100, "bleep", "served");
        let second = Event { time: 200, event: "lock".to_string(), ..Event::default() };

        append(&paths, &first);
        append(&paths, &second);

        assert_eq!(read(&paths), [first, second]);
        let text = fs::read_to_string(paths.log_file()).unwrap();
        assert_eq!(text.lines().count(), 2);
        let mode = fs::metadata(paths.log_file()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn append_into_a_missing_directory_creates_it() {
        let (_dir, paths) = temp_paths();
        assert!(!paths.state_dir.exists());
        append(&paths, &request(1, "bleep", "served"));
        assert_eq!(read(&paths).len(), 1);
    }

    #[test]
    fn append_never_fails_loudly() {
        let (dir, _) = temp_paths();
        // The state directory is a file, so nothing can be written below it.
        let blocker = dir.path().join("state");
        fs::write(&blocker, "in the way").unwrap();
        let paths = Paths::under(dir.path());

        append(&paths, &request(1, "bleep", "served"));
        assert_eq!(read(&paths), []);
    }

    #[test]
    fn a_broken_line_is_skipped() {
        let (_dir, paths) = temp_paths();
        append(&paths, &request(1, "bleep", "served"));
        let mut text = fs::read_to_string(paths.log_file()).unwrap();
        text.push_str("{broken\n\n");
        fs::write(paths.log_file(), text).unwrap();
        append(&paths, &request(2, "bleep", "locked"));

        let times: Vec<u64> = read(&paths).iter().map(|e| e.time).collect();
        assert_eq!(times, [1, 2]);
    }

    #[test]
    fn ancestry_starts_with_the_parent() {
        let parents = ancestry(8);
        assert!(!parents.is_empty());
        assert_eq!(parents[0].pid as u32, std::os::unix::process::parent_id());
        assert!(parents[0].exe.starts_with('/'), "exe was {:?}", parents[0].exe);
        assert!(parents.len() <= 8);
        assert_eq!(ancestry(1).len(), 1);
    }

    /// The kernel cuts a command name at 15 bytes, also inside a character,
    /// so the stat line need not be UTF-8.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_command_name_cut_inside_a_character_still_has_its_parent() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("é".repeat(9));
        std::os::unix::fs::symlink("/bin/sleep", &program).unwrap();
        let mut child = std::process::Command::new(&program).arg("5").spawn().unwrap();

        let parent = parent_of(child.id() as i32);

        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(parent, Some(std::process::id() as i32));
    }

    #[test]
    fn the_parent_pid_is_read_after_the_command_name() {
        assert_eq!(ppid_from_stat("1234 (bash) S 1200 1234 1234 0 -1 4194560"), Some(1200));
        assert_eq!(ppid_from_stat("88 (two words) S 7 88 88"), Some(7));
        assert_eq!(ppid_from_stat("77 (a) b (c)) R 42 77 77"), Some(42));
    }

    #[test]
    fn a_stat_line_that_makes_no_sense_gives_no_parent() {
        assert_eq!(ppid_from_stat(""), None);
        assert_eq!(ppid_from_stat("12 (cut"), None);
        assert_eq!(ppid_from_stat("12 (x) S"), None);
        assert_eq!(ppid_from_stat("12 (x) S notanumber"), None);
    }

    #[test]
    fn a_process_that_is_gone_has_no_parent_and_no_executable() {
        assert_eq!(parent_of(i32::MAX), None);
        assert_eq!(executable_of(i32::MAX), None);
    }

    #[test]
    fn select_filters_by_project_period_and_refusal() {
        let events = vec![
            request(100, "bleep", "served"),
            request(200, "bleep", "not_approved"),
            request(300, "other", "locked"),
            Event { time: 400, event: "unlock".to_string(), ..Event::default() },
        ];
        let times = |filter: Filter| -> Vec<u64> { select(&events, &filter).iter().map(|e| e.time).collect() };

        assert_eq!(times(Filter::default()), [100, 200, 300, 400]);
        assert_eq!(times(Filter { project: Some("bleep".into()), ..Filter::default() }), [100, 200]);
        assert_eq!(times(Filter { since: Some(200), ..Filter::default() }), [200, 300, 400]);
        assert_eq!(times(Filter { refused_only: true, ..Filter::default() }), [200, 300]);
        assert_eq!(
            times(Filter { project: Some("bleep".into()), since: Some(150), refused_only: true }),
            [200]
        );
    }
}
