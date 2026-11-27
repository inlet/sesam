//! Outside Claude Code, `op` is the owner's own command and must behave
//! exactly as before sesam was installed. This module finds the real `op`
//! and replaces the current process with it. It reads no sesam file, writes
//! no log and opens no socket, so sesam's own state can never break it.

use std::env;
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{exit, Command};

/// The real `op`: `SESAM_REAL_OP` when set, otherwise the first executable
/// `op` on `PATH` that is not this program.
pub fn real_op() -> Option<PathBuf> {
    find(None)
}

/// As `real_op`, but also passing over an `op` that leads to `also_not`.
/// `sesam install` uses this so that an already installed sesam, a copy of
/// the program in another place, is not taken for the real `op`.
pub fn real_op_other_than(also_not: &Path) -> Option<PathBuf> {
    find(Some(also_not))
}

fn find(also_not: Option<&Path>) -> Option<PathBuf> {
    if let Some(explicit) = env::var_os("SESAM_REAL_OP") {
        if !explicit.is_empty() {
            return Some(PathBuf::from(explicit));
        }
    }

    // sesam's own `op` is a link to this executable; resolving both sides
    // tells them apart from the real one whatever the link is called.
    let myself = env::current_exe().ok().and_then(|p| p.canonicalize().ok());
    let also_not = also_not.and_then(|p| p.canonicalize().ok());
    let path = env::var_os("PATH")?;
    for dir in env::split_paths(&path) {
        let candidate = dir.join("op");
        if !is_executable(&candidate) {
            continue;
        }
        let resolved = candidate.canonicalize().ok();
        if resolved.is_some() && (resolved == myself || resolved == also_not) {
            continue;
        }
        return Some(candidate);
    }
    None
}

fn is_executable(path: &Path) -> bool {
    match path.metadata() {
        Ok(meta) => meta.is_file() && meta.permissions().mode() & 0o111 != 0,
        Err(_) => false,
    }
}

/// Replace this process with the real `op`, passing `args` unchanged. The
/// environment and the standard streams are inherited as they are.
pub fn hand_over(args: Vec<OsString>) -> ! {
    let Some(op) = real_op() else {
        eprintln!("sesam: real op not found");
        exit(127);
    };
    // `exec` only returns when it failed.
    let error = Command::new(&op).arg0("op").args(args).exec();
    eprintln!("sesam: real op at {} could not be started: {error}", op.display());
    exit(126);
}
