//! Outside an agent session, `op` is the owner's own command and must behave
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

    let myself = env::current_exe().ok().and_then(|p| p.canonicalize().ok());
    let path = env::var_os("PATH")?;
    choose(&path, myself.as_deref(), also_not)
}

/// The first executable `op` on `path` that leads neither to this program
/// (`myself`, already resolved) nor to `also_not`.
fn choose(path: &std::ffi::OsStr, myself: Option<&Path>, also_not: Option<&Path>) -> Option<PathBuf> {
    // sesam's own `op` is a link to this executable; resolving both sides
    // tells them apart from the real one whatever the link is called.
    // Without knowing itself it could pick its own link and hand over to
    // itself for ever, so then it picks nothing.
    let myself = Some(myself?.to_path_buf());
    let also_not = also_not.and_then(|p| p.canonicalize().ok());
    for dir in env::split_paths(path) {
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

pub(crate) fn is_executable(path: &Path) -> bool {
    match path.metadata() {
        Ok(meta) => meta.is_file() && meta.permissions().mode() & 0o111 != 0,
        Err(_) => false,
    }
}

/// Replace this process with the real `op`, passing `args` unchanged. The
/// environment and the standard streams are inherited as they are.
pub fn hand_over(args: Vec<OsString>) -> ! {
    let Some(op) = real_op() else {
        crate::output::stderr_line("sesam: real op not found");
        exit(127);
    };
    // `exec` only returns when it failed.
    let error = Command::new(&op).arg0("op").args(args).exec();
    crate::output::stderr_line(&format!("sesam: real op at {} could not be started: {error}", op.display()));
    exit(126);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Two directories that each hold an executable `op`, and their PATH.
    fn two_ops() -> (tempfile::TempDir, PathBuf, PathBuf, OsString) {
        let dir = tempfile::Builder::new().prefix("sesam").tempdir_in("/tmp").unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut ops = Vec::new();
        for name in ["first", "second"] {
            fs::create_dir(root.join(name)).unwrap();
            let op = root.join(name).join("op");
            fs::write(&op, "#!/bin/sh\n").unwrap();
            fs::set_permissions(&op, fs::Permissions::from_mode(0o755)).unwrap();
            ops.push(op);
        }
        let path = env::join_paths([root.join("first"), root.join("second")]).unwrap();
        (dir, ops.remove(0), ops.remove(0), path)
    }

    #[test]
    fn the_first_op_that_is_not_this_program_is_chosen() {
        let (_dir, first, second, path) = two_ops();
        let elsewhere = PathBuf::from("/usr/bin/true");

        assert_eq!(choose(&path, Some(&elsewhere), None), Some(first.clone()));
        assert_eq!(choose(&path, Some(&first), None), Some(second.clone()));
        assert_eq!(choose(&path, Some(&elsewhere), Some(&first)), Some(second.clone()));
        assert_eq!(choose(&path, Some(&first), Some(&second)), None);
    }

    #[test]
    fn without_knowing_itself_nothing_is_chosen() {
        // If this program cannot tell which `op` is its own link, picking
        // one could pick itself, and the hand-over would never end.
        let (_dir, _first, _second, path) = two_ops();
        assert_eq!(choose(&path, None, None), None);
    }

    #[test]
    fn what_cannot_be_run_is_passed_over() {
        let (_dir, first, second, path) = two_ops();
        fs::set_permissions(&first, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(choose(&path, Some(Path::new("/usr/bin/true")), None), Some(second));
    }
}
