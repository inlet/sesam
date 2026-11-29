//! One request to the background process. It never waits long. For an
//! agent's request, nobody answering means sesam is locked or expired; the
//! owner's commands also learn whether one may still hold values.

use crate::log;
use crate::paths::Paths;
use crate::protocol::{Code, Request, Response};
use serde::Deserialize;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;
use zeroize::Zeroizing;

/// How long any single socket operation may take.
pub const IO_TIMEOUT: Duration = Duration::from_secs(2);

/// Send one request and return the answer. `Err(Locked)` or `Err(Expired)`
/// when no background process answers, `Err(Sandboxed)` when the caller may
/// not reach it.
pub fn request(paths: &Paths, request: &Request) -> Result<Response, Code> {
    let stream = match UnixStream::connect(paths.socket()) {
        Ok(stream) => stream,
        // A sandbox (Codex's, for one) denies the connect itself; a missing
        // or dead background process looks different.
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return Err(Code::Sandboxed),
        Err(_) => return Err(why_nobody_answers(paths)),
    };
    // A background process that stops answering halfway counts as locked.
    exchange(stream, request).ok_or(Code::Locked)
}

/// What became of a request, for a caller that must know whether values
/// may still be held.
#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    /// The background process answered.
    Answer(Response),
    /// None is running: there is no socket, or nobody listens on it. No
    /// values are held.
    NothingRuns,
    /// One may be running and hold values, but no answer came: it did not
    /// answer in time, hung up, said something unreadable, or could not be
    /// reached.
    NoAnswer,
}

/// Send one request and say what became of it. Unlike `request`, a
/// background process that does not answer is told apart from none at all.
///
/// One case passes for "nobody listens" while values are still held: on
/// macOS a connect is also refused when the queue of waiting connections
/// is full, which happens only when something stopped the whole process
/// (`kill -STOP`). A process that merely hangs on a request still takes
/// connections, and gets `NoAnswer`.
pub fn ask(paths: &Paths, request: &Request) -> Reply {
    match UnixStream::connect(paths.socket()) {
        Ok(stream) => exchange(stream, request).map_or(Reply::NoAnswer, Reply::Answer),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => Reply::NothingRuns,
        Err(_) => Reply::NoAnswer,
    }
}

/// Ask the background process to wipe everything and stop. True when no
/// values are held any more: it answered, or none is running. False when
/// one may still hold them: it did not answer, or answered something else.
/// See `ask` for the one case that passes for "none is running".
pub fn lock(paths: &Paths) -> bool {
    matches!(ask(paths, &Request::Lock), Reply::Answer(Response::Ok) | Reply::NothingRuns)
}

fn exchange(mut stream: UnixStream, request: &Request) -> Option<Response> {
    stream.set_read_timeout(Some(IO_TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(IO_TIMEOUT)).ok()?;

    // The line may carry values (a load), so wipe it after sending.
    let mut line = Zeroizing::new(serde_json::to_vec(request).ok()?);
    line.push(b'\n');
    stream.write_all(&line).ok()?;

    let mut answer = Zeroizing::new(Vec::new());
    BufReader::new(&stream).read_until(b'\n', &mut answer).ok()?;
    serde_json::from_slice(&answer).ok()
}

/// What the background process left behind when it loaded values.
#[derive(Deserialize)]
struct UnlockState {
    expires_at: u64,
}

/// Without a background process there are no values. If the last unlock ran
/// out, say so; in every other case (never unlocked, locked, crashed,
/// rebooted) it is simply locked.
fn why_nobody_answers(paths: &Paths) -> Code {
    let state =
        std::fs::read(paths.state_file()).ok().and_then(|bytes| serde_json::from_slice::<UnlockState>(&bytes).ok());
    match state {
        Some(state) if state.expires_at <= log::now() => Code::Expired,
        _ => Code::Locked,
    }
}
