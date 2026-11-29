// Tells sesam which commit it is built from, for `sesam --version`.
//
// SESAM_COMMIT is the short hash of HEAD, with "-dirty" when the files the
// program is built from differ from that commit, or empty when this crate
// is not the top of a git checkout (a source archive) or git cannot be run.
//
// Cargo reruns this script only when a path it names below changes, so
// those paths cover every way the label can change. None of them may be
// missing: cargo takes a missing path as changed, and would then rerun this
// script, and rebuild sesam, on every build.

use std::path::{Path, PathBuf};
use std::process::Command;

/// What the program is built from. Uncommitted changes here, untracked
/// files included, make the build "-dirty"; elsewhere (README, tests) they
/// do not, since the program is the commit's all the same.
const BUILD_INPUTS: [&str; 4] = ["src", "build.rs", "Cargo.toml", "Cargo.lock"];

/// What `git rev-parse --local-env-vars` lists: variables that send git to
/// a repository, index or object store other than the one it would find
/// from this crate. A hook or alias of another repository that runs cargo
/// sets some of them, and sesam must not take that repository's commit.
const REPOSITORY_VARIABLES: [&str; 15] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
];

fn main() {
    let dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    for input in BUILD_INPUTS {
        println!("cargo:rerun-if-changed={input}");
    }

    let mut label = String::new();
    if is_top_of_checkout(&dir) {
        for path in git_files_to_watch(&dir) {
            println!("cargo:rerun-if-changed={}", path.display());
        }
        if let Some(hash) = git(&dir, &["rev-parse", "--short", "HEAD"]) {
            label = hash;
            if dirty(&dir) {
                label.push_str("-dirty");
            }
        }
    }
    println!("cargo:rustc-env=SESAM_COMMIT={label}");
}

/// What a git command in `dir` printed, without the newline at the end, or
/// None when git cannot be run or fails. git finds the repository from
/// `dir` alone.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    for variable in REPOSITORY_VARIABLES {
        command.env_remove(variable);
    }
    let out = command.current_dir(dir).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8(out.stdout).ok()?.trim_end().to_owned())
}

/// Whether `dir` is the top of a git work tree, and does not merely lie
/// inside one, like a source archive unpacked in a home directory that is
/// itself a repository.
fn is_top_of_checkout(dir: &Path) -> bool {
    let Some(top) = git(dir, &["rev-parse", "--show-toplevel"]) else {
        return false;
    };
    match (std::fs::canonicalize(top), std::fs::canonicalize(dir)) {
        (Ok(top), Ok(dir)) => top == dir,
        _ => false,
    }
}

/// Whether the build inputs differ from HEAD. When git cannot tell, the
/// build does not claim to be the commit.
fn dirty(dir: &Path) -> bool {
    // Without optional locks git status leaves the index alone, so it never
    // holds index.lock while the owner runs git commands of their own.
    let mut args = vec!["--no-optional-locks", "status", "--porcelain", "--untracked-files=normal", "--"];
    args.extend(BUILD_INPUTS);
    git(dir, &args).is_none_or(|changes| !changes.is_empty())
}

/// The files git changes when HEAD moves: HEAD itself (a checkout, a
/// detached HEAD, the steps of a rebase) and the branch it is on (a commit,
/// a reset, the end of a rebase). In a linked worktree HEAD lives in the
/// worktree's own git directory and the branches in the shared one.
fn git_files_to_watch(dir: &Path) -> Vec<PathBuf> {
    let Some(dirs) = git(dir, &["rev-parse", "--git-dir", "--git-common-dir"]) else {
        return Vec::new();
    };
    // Both may be relative to `dir`.
    let mut dirs = dirs.lines().map(|line| dir.join(line));
    let (Some(git_dir), Some(common_dir)) = (dirs.next(), dirs.next()) else {
        return Vec::new();
    };

    let mut watched = vec![git_dir.join("HEAD")];
    if git_dir.join("reftable").is_dir() {
        // A reftable repository keeps every ref, HEAD included, in these
        // directories, and HEAD the file never changes.
        watched.push(git_dir.join("reftable"));
        if common_dir != git_dir {
            watched.push(common_dir.join("reftable"));
        }
    } else if let Some(branch) = git(dir, &["symbolic-ref", "-q", "HEAD"]) {
        // The branch's own file, or, while it is packed into packed-refs
        // (as `git gc` does), the nearest directory there is: the next
        // commit writes the file again below it.
        let mut path = common_dir.join(branch);
        while !path.exists() && path.starts_with(&common_dir) && path.pop() {}
        if path.exists() && path.starts_with(&common_dir) {
            watched.push(path);
        }
    }
    watched
}
