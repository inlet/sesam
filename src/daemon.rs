//! The background process: it holds the unlocked values in memory, answers
//! requests over a Unix socket, and wipes everything at expiry or lock.
//!
//! It is started by `sesam unlock` and stops by itself. There is no login
//! item: when it is not running, sesam is locked.

use crate::client::IO_TIMEOUT;
use crate::fsutil;
use crate::log::{self, Event};
use crate::notify;
use crate::paths::Paths;
use crate::protocol::{Code, ProjectStatus, Request, Response};
use crate::reference::Reference;
use crate::timefmt;
use crate::vault::{ProjectSecrets, Refusal};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::{exit, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// The longest an unlock can last. The owner chose this limit.
pub const MAX_UNLOCK: Duration = Duration::from_secs(12 * 60 * 60);

/// The owner is warned this long before an unlock in use runs out.
pub const WARN_BEFORE: Duration = Duration::from_secs(30 * 60);

/// "In use" means a request was served within this time.
pub const ACTIVE_WINDOW: Duration = Duration::from_secs(60 * 60);

/// Whether to warn the owner now that the unlock is about to end: once,
/// in the last half hour, and only when agents were using secrets lately.
pub fn should_warn(now: u64, expires_at: u64, last_served: Option<u64>, warned: bool) -> bool {
    let in_last_stretch = now < expires_at && now + WARN_BEFORE.as_secs() >= expires_at;
    let in_use = last_served.is_some_and(|served| now.saturating_sub(served) <= ACTIVE_WINDOW.as_secs());
    !warned && in_last_stretch && in_use
}

/// A background process that gets nothing to hold stops again after this.
const STARTUP_GRACE: Duration = Duration::from_secs(30);

/// How often expiry is checked.
const TICK: Duration = Duration::from_millis(250);

#[derive(Default)]
struct State {
    /// `None` until the first load.
    expires_at: Option<u64>,
    projects: BTreeMap<String, ProjectSecrets>,
    /// When a request last got its values.
    last_served: Option<u64>,
    /// Whether the owner was already warned about this unlock running out.
    warned: bool,
}

struct Shared {
    paths: Paths,
    state: Mutex<State>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        // A panic in one request must not lock everyone else out.
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Run the background process in the current process. Never returns.
pub fn run(paths: &Paths) -> ! {
    harden();
    let Ok(listener) = listen(paths) else { exit(1) };
    let shared = Arc::new(Shared { paths: paths.clone(), state: Mutex::new(State::default()) });

    let ticking = Arc::clone(&shared);
    thread::spawn(move || watch_the_clock(&ticking));

    for stream in listener.incoming().flatten() {
        // One thread per connection: a client that says nothing only keeps
        // its own thread waiting, never another request.
        let shared = Arc::clone(&shared);
        thread::spawn(move || serve(&shared, stream));
    }
    exit(0)
}

/// Best effort: no core dumps and no debugger, so the held values do not
/// leave this process's memory that way. macOS denies debuggers with
/// `PT_DENY_ATTACH`; Linux makes the process not dumpable, which also keeps
/// other processes of the same user out of its `/proc` memory and
/// environment.
fn harden() {
    let no_core = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: plain system calls with valid arguments; failure is ignored.
    unsafe {
        libc::setrlimit(libc::RLIMIT_CORE, &no_core);
        #[cfg(target_os = "macos")]
        libc::ptrace(libc::PT_DENY_ATTACH, 0, std::ptr::null_mut(), 0);
        // The kernel reads each argument as an unsigned long; a plain 0 is
        // an int, whose upper half a variadic call leaves undefined.
        #[cfg(target_os = "linux")]
        {
            let none: libc::c_ulong = 0;
            libc::prctl(libc::PR_SET_DUMPABLE, none, none, none, none);
        }
    }
}

fn listen(paths: &Paths) -> io::Result<UnixListener> {
    fsutil::private_dir(&paths.state_dir)?;
    let socket = paths.socket();
    if socket.exists() {
        if UnixStream::connect(&socket).is_ok() {
            // Another background process is already answering here.
            exit(0);
        }
        std::fs::remove_file(&socket)?;
    }
    let listener = UnixListener::bind(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn watch_the_clock(shared: &Shared) {
    let started = Instant::now();
    loop {
        thread::sleep(TICK);
        let now = log::now();
        let (expires_at, warn) = {
            let mut state = shared.state();
            let warn = state
                .expires_at
                .is_some_and(|expires_at| should_warn(now, expires_at, state.last_served, state.warned));
            if warn {
                state.warned = true;
            }
            (state.expires_at, warn)
        };
        if warn {
            if let Some(expires_at) = expires_at {
                notify::banner(&format!(
                    "Unlock ends at {} and agents are still using secrets. Run 'sesam unlock' to extend.",
                    timefmt::clock(expires_at)
                ));
            }
        }
        match expires_at {
            Some(expires_at) if log::now() >= expires_at => {
                stop(shared, "expire", true);
            }
            None if started.elapsed() > STARTUP_GRACE => {
                let _ = std::fs::remove_file(shared.paths.socket());
                exit(0);
            }
            _ => {}
        }
    }
}

/// Wipe everything and end the process. After an expiry the unlock state
/// stays behind, so clients can tell "expired" from "locked".
fn stop(shared: &Shared, event: &str, keep_state_file: bool) -> ! {
    // Dropping the values wipes their memory.
    shared.state().projects.clear();
    let _ = std::fs::remove_file(shared.paths.socket());
    if !keep_state_file {
        let _ = std::fs::remove_file(shared.paths.state_file());
    }
    log::append(&shared.paths, &Event { time: log::now(), event: event.to_string(), ..Event::default() });
    exit(0)
}

fn serve(shared: &Shared, mut stream: UnixStream) {
    if stream.set_read_timeout(Some(IO_TIMEOUT)).is_err() || stream.set_write_timeout(Some(IO_TIMEOUT)).is_err() {
        return;
    }
    if !same_user(&stream) {
        return;
    }

    // The line may carry values (a load), so wipe it after parsing.
    let mut line = Zeroizing::new(Vec::new());
    if BufReader::new(&stream).read_until(b'\n', &mut line).is_err() {
        return;
    }
    let Ok(request) = serde_json::from_slice::<Request>(&line) else { return };
    drop(line);

    let lock_after = matches!(request, Request::Lock);
    let response = answer(shared, request);
    if let Ok(mut reply) = serde_json::to_vec(&response).map(Zeroizing::new) {
        reply.push(b'\n');
        let _ = stream.write_all(&reply);
        let _ = stream.flush();
    }
    if lock_after {
        drop(stream);
        stop(shared, "lock", false);
    }
}

/// Only the owner's own processes may talk to the background process.
fn same_user(stream: &UnixStream) -> bool {
    // SAFETY: geteuid has no preconditions.
    peer_uid(stream) == Some(unsafe { libc::geteuid() })
}

/// The user id of the process at the other end of the socket.
#[cfg(target_os = "macos")]
fn peer_uid(stream: &UnixStream) -> Option<libc::uid_t> {
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    // SAFETY: the descriptor is open and both pointers are valid.
    let result = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
    (result == 0).then_some(uid)
}

/// The user id of the process at the other end of the socket.
#[cfg(target_os = "linux")]
fn peer_uid(stream: &UnixStream) -> Option<libc::uid_t> {
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let size = std::mem::size_of::<libc::ucred>();
    let mut len = size as libc::socklen_t;
    // SAFETY: the descriptor is open, `cred` is a ucred of `len` bytes and
    // `len` is valid for writing.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    // Only a call that filled the whole struct says who the peer is.
    (result == 0 && len as usize == size).then_some(cred.uid)
}

fn answer(shared: &Shared, request: Request) -> Response {
    let now = log::now();
    let mut state = shared.state();

    // After the first load, nothing is served past the expiry time, even
    // if the clock thread has not run yet.
    let expired = state.expires_at.is_some_and(|expires_at| now >= expires_at);

    match request {
        Request::Load { expires_at, projects } => {
            let expires_at = expires_at.min(now + MAX_UNLOCK.as_secs());
            // The old values are dropped here, which wipes them.
            state.projects = projects;
            state.expires_at = Some(expires_at);
            // A new unlock may be warned about again.
            state.warned = false;
            let unlock_state = serde_json::json!({ "unlocked_at": now, "expires_at": expires_at });
            let _ = fsutil::write_private(&shared.paths.state_file(), unlock_state.to_string().as_bytes());
            Response::Ok
        }
        Request::Resolve { project, refs } => {
            if state.expires_at.is_none() {
                return refused(Code::Locked, None);
            }
            if expired {
                return refused(Code::Expired, None);
            }
            let Some(secrets) = state.projects.get(&project) else {
                return refused(Code::NotApproved, refs.first().cloned());
            };
            let mut values = Vec::with_capacity(refs.len());
            for raw in &refs {
                let found = Reference::parse(raw).map_err(|_| Refusal::NotApproved).and_then(|r| secrets.lookup(&r));
                match found {
                    Ok(value) => values.push(value.clone()),
                    Err(Refusal::NotApproved) => return refused(Code::NotApproved, Some(raw.clone())),
                    Err(Refusal::NotFound) => return refused(Code::NotFound, Some(raw.clone())),
                }
            }
            state.last_served = Some(now);
            Response::Values { values }
        }
        Request::Item { project, item, vault } => {
            if state.expires_at.is_none() {
                return refused(Code::Locked, None);
            }
            if expired {
                return refused(Code::Expired, None);
            }
            let found = state.projects.get(&project).and_then(|secrets| secrets.item_info(&item, vault.as_deref()));
            match found {
                Some(found) => Response::Item {
                    id: found.id.clone(),
                    title: found.title.clone(),
                    vault_id: found.vault_id.clone(),
                    vault_name: found.vault_name.clone(),
                },
                None => {
                    let reference = match vault {
                        Some(vault) => format!("op://{vault}/{item}"),
                        None => item,
                    };
                    refused(Code::NotApproved, Some(reference))
                }
            }
        }
        Request::Status => Response::Status {
            expires_at: state.expires_at.unwrap_or(0),
            pid: std::process::id(),
            projects: state
                .projects
                .iter()
                .map(|(id, secrets)| ProjectStatus {
                    id: id.clone(),
                    name: secrets.name.clone(),
                    entries: secrets.entry_count(),
                })
                .collect(),
        },
        Request::Lock => Response::Ok,
        Request::Forget { project } => {
            // Dropping the values wipes their memory.
            state.projects.remove(&project);
            Response::Ok
        }
        // A client may only add what it would have written itself: a
        // request, never an unlock, approval or lock.
        Request::Record { event } | Request::RecordCall { event } if event.event == "request" => {
            log::append(&shared.paths, &event);
            Response::Ok
        }
        Request::Record { .. } | Request::RecordCall { .. } => refused(Code::Internal, None),
    }
}

fn refused(code: Code, reference: Option<String>) -> Response {
    Response::Refused { code, reference }
}

/// Become a background process: the caller gets control back at once, the
/// child leaves the terminal's session and runs until expiry or lock.
pub fn detach_and_run(paths: &Paths) -> ! {
    // SAFETY: called before this process starts any thread.
    match unsafe { libc::fork() } {
        -1 => exit(1),
        0 => {
            close_inherited_descriptors();
            // SAFETY: plain system call; the child leads its own session.
            unsafe { libc::setsid() };
            // Do not keep the directory it was started from in use.
            let _ = std::env::set_current_dir("/");
            run(paths)
        }
        _ => exit(0),
    }
}

/// Where the system lists the descriptors this process has open.
const OPEN_DESCRIPTORS: &str = if cfg!(target_os = "linux") { "/proc/self/fd" } else { "/dev/fd" };

/// Close every descriptor above stderr. Whatever the program that ran
/// `sesam unlock` left open without close-on-exec (a pipe, a file, a socket)
/// came along through `sesam unlock` and `sesam daemon`, and whoever holds
/// its other end would wait on this process for as long as the unlock lasts.
/// Stdin, stdout and stderr stay: `spawn_detached` points them at /dev/null.
///
/// The list is read rather than every number up to the limit tried, which
/// can be a million or unlimited. Without the list nothing is closed.
fn close_inherited_descriptors() {
    let Ok(entries) = std::fs::read_dir(OPEN_DESCRIPTORS) else { return };
    // Read the whole list, which closes it, before closing anything: closing
    // the listing's own descriptor while reading would end the list early.
    let open: Vec<libc::c_int> =
        entries.flatten().filter_map(|entry| entry.file_name().to_str()?.parse().ok()).collect();
    for fd in open.into_iter().filter(|&fd| fd > 2) {
        // SAFETY: the forked child has one thread, as the parent had when it
        // forked, so nothing opens or uses a descriptor while these close.
        // Neither sesam nor the Rust and C runtimes opened one before the
        // fork, and the listing's own is closed already (closing that number
        // again does nothing), so none is taken from code that still uses it.
        unsafe { libc::close(fd) };
    }
}

/// Start the background process with `exe` (the sesam executable) and
/// return once its socket answers, or after two seconds. Does nothing when
/// one is already answering.
pub fn spawn_detached(paths: &Paths, exe: &Path) -> io::Result<()> {
    let socket = paths.socket();
    if UnixStream::connect(&socket).is_ok() {
        return Ok(());
    }
    let status = Command::new(exe)
        .arg("daemon")
        .arg("--state-dir")
        .arg(&paths.state_dir)
        .arg("--config-dir")
        .arg(&paths.config_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(io::Error::other("the background process could not be started"));
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if UnixStream::connect(&socket).is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Err(io::Error::other("the background process did not answer"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_warn_truth_table() {
        assert!(should_warn(1000, 1000 + 1700, Some(900), false));
        assert!(should_warn(1000, 1000 + 1800, Some(1000), false));
        assert!(!should_warn(1000, 1000 + 1900, Some(900), false)); // more than 30 minutes left
        assert!(!should_warn(1000, 1000 + 1700, None, false)); // nobody used it
        assert!(!should_warn(5000, 5000 + 1700, Some(1000), false)); // last use over an hour ago
        assert!(!should_warn(1000, 1000 + 1700, Some(900), true)); // already warned
        assert!(!should_warn(3000, 3000, Some(2900), false)); // already over
    }

    #[test]
    fn a_peer_of_the_same_user_is_recognised() {
        let (ours, _theirs) = UnixStream::pair().unwrap();
        // SAFETY: geteuid has no preconditions.
        assert_eq!(peer_uid(&ours), Some(unsafe { libc::geteuid() }));
        assert!(same_user(&ours));
    }
}
