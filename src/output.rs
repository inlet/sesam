//! Everything sesam and `op` in an agent session print goes through here.
//!
//! A reader that goes away is the end of the output, not a failure:
//! `sesam log | head` stops reading once it has its lines, and the reader of
//! `sesam status | true` or `op read … | head -c 1` may be gone before
//! anything is written. The command then ends as it would have, with its
//! usual exit code and without a word about it. A Unix tool dies by SIGPIPE
//! at that point; sesam does not, because Rust ignores SIGPIPE and the write
//! fails instead. It stays ignored for the whole program: `sesam daemon` is
//! the same program and must outlive a client that hangs up, and a client
//! that writes to the socket of a background process that is gone must get
//! an error, not end.

use std::io::{self, ErrorKind, Write};

/// Write to stdout with `write`, and flush. A reader that went away is no
/// error; every other failure, such as a full disk, is returned.
pub fn stdout(write: impl FnOnce(&mut dyn Write) -> io::Result<()>) -> io::Result<()> {
    let mut out = io::stdout().lock();
    match write(&mut out).and_then(|()| out.flush()) {
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
        written => written,
    }
}

/// Write one line to stderr. When stderr cannot be written either, there
/// is nobody left to tell: the exit code still says what happened.
pub fn stderr_line(line: &str) {
    let _ = stderr(line);
}

/// Write one line to stderr, and say whether it could be.
pub fn stderr(line: &str) -> io::Result<()> {
    io::stderr().lock().write_all(format!("{line}\n").as_bytes())
}
