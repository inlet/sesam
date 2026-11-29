//! `sesam --version` names the commit the program was built from, which
//! build.rs finds out. These tests build a small crate that holds a copy of
//! that build script, in throwaway git repositories, with the real cargo,
//! and check that an incremental build names the right commit after every
//! way a checkout changes, without rerunning the build script (and so
//! rebuilding) when nothing did.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use support::{git, git_command, git_out};

const BUILD_SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/build.rs");

/// The crate: it prints the commit its build script found.
fn write_crate(dir: &Path) {
    fs::create_dir_all(dir.join("src")).expect("src dir");
    fs::write(dir.join("Cargo.toml"), "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
        .expect("Cargo.toml");
    fs::write(dir.join("src/main.rs"), "fn main() {\n    print!(\"{}\", env!(\"SESAM_COMMIT\"));\n}\n")
        .expect("main.rs");
    fs::copy(BUILD_SCRIPT, dir.join("build.rs")).expect("copy build.rs");
    fs::write(dir.join("README.md"), "fixture\n").expect("README.md");
    let lock = cargo(dir).args(["generate-lockfile", "--offline"]).output().expect("run cargo");
    assert!(lock.status.success(), "{}", String::from_utf8_lossy(&lock.stderr));
}

/// A git repository with the crate in one commit, at `<root>/<name>`.
fn repo(root: &Path, name: &str) -> PathBuf {
    let dir = root.join(name);
    write_crate(&dir);
    git(&dir, &["init", "-q"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "start"]);
    dir
}

/// Cargo, as the tests run it, with git as hermetic as `support::git`.
fn cargo(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO"));
    cmd.current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE");
    cmd
}

struct Build {
    /// What the built program prints: the label build.rs made.
    label: String,
    /// Whether cargo ran the build script.
    ran_build_script: bool,
}

/// Build `checkout` into its own target directory, as `cargo build` does
/// after a change, and run the result.
fn build(checkout: &Path) -> Build {
    build_with(checkout, &[])
}

/// `build`, with these variables set for cargo and so for the build script.
fn build_with(checkout: &Path, vars: &[(&str, &Path)]) -> Build {
    let target = checkout.with_extension("target");
    let out = cargo(checkout)
        .args(["build", "--offline", "-v"])
        .env("CARGO_TARGET_DIR", &target)
        .envs(vars.iter().copied())
        .output()
        .expect("run cargo");
    let log = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "cargo build failed:\n{log}");
    let ran_build_script = log.lines().any(|line| line.contains("Running") && line.contains("build-script-build"));
    let run = Command::new(target.join("debug/fixture")).output().expect("run the fixture");
    Build { label: String::from_utf8(run.stdout).expect("utf-8 label"), ran_build_script }
}

fn head(dir: &Path) -> String {
    git_out(dir, &["rev-parse", "--short", "HEAD"])
}

fn commit_readme(dir: &Path, text: &str) {
    fs::write(dir.join("README.md"), text).expect("README.md");
    git(dir, &["commit", "-q", "-am", text]);
}

#[test]
fn labels_the_commit_and_leaves_an_unchanged_build_alone() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = repo(tmp.path(), "crate");

    let first = build(&dir);
    assert_eq!(first.label, head(&dir));
    let again = build(&dir);
    assert!(!again.ran_build_script, "nothing changed, yet the build script ran again");
    assert_eq!(again.label, first.label);
}

#[test]
fn a_commit_changes_the_label() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = repo(tmp.path(), "crate");
    let before = build(&dir).label;

    // Only the README changes: nothing the program is built from.
    commit_readme(&dir, "docs: say more");
    let after = build(&dir).label;
    assert_eq!(after, head(&dir));
    assert_ne!(after, before);
}

#[test]
fn uncommitted_changes_to_the_sources_make_it_dirty() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = repo(tmp.path(), "crate");
    let commit = head(&dir);
    build(&dir);

    // Not a build input: the program is that commit's.
    fs::write(dir.join("README.md"), "edited\n").expect("README.md");
    let readme = build(&dir);
    assert_eq!(readme.label, commit);
    assert!(!readme.ran_build_script, "a README edit ran the build script");

    let main = dir.join("src/main.rs");
    let original = fs::read_to_string(&main).expect("main.rs");
    fs::write(&main, format!("{original}// edited\n")).expect("main.rs");
    assert_eq!(build(&dir).label, format!("{commit}-dirty"));

    git(&dir, &["checkout", "-q", "--", "src/main.rs"]);
    assert_eq!(build(&dir).label, commit);

    // A new file in src is part of the build once a module names it.
    fs::write(dir.join("src/extra.rs"), "").expect("extra.rs");
    assert_eq!(build(&dir).label, format!("{commit}-dirty"));
    fs::remove_file(dir.join("src/extra.rs")).expect("remove extra.rs");
    assert_eq!(build(&dir).label, commit);
}

#[test]
fn checkout_and_rebase_change_the_label() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = repo(tmp.path(), "crate");
    let first = head(&dir);
    commit_readme(&dir, "docs: second");
    let second = head(&dir);
    assert_eq!(build(&dir).label, second);

    git(&dir, &["checkout", "-q", "--detach", &first]);
    assert_eq!(build(&dir).label, first);
    git(&dir, &["checkout", "-q", "main"]);
    assert_eq!(build(&dir).label, second);

    git(&dir, &["checkout", "-q", "-b", "side", &first]);
    fs::write(dir.join("notes.txt"), "side\n").expect("notes.txt");
    git(&dir, &["add", "notes.txt"]);
    git(&dir, &["commit", "-q", "-m", "docs: side"]);
    assert_eq!(build(&dir).label, head(&dir));
    git(&dir, &["rebase", "-q", "main"]);
    let rebased = build(&dir).label;
    assert_eq!(rebased, head(&dir));
    assert_ne!(rebased, second);
}

#[test]
fn packed_refs_neither_rebuild_every_time_nor_hide_the_next_commit() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = repo(tmp.path(), "crate");
    build(&dir);

    // As `git gc` does: the branch moves into packed-refs, its own file goes.
    git(&dir, &["pack-refs", "--all"]);
    assert!(!dir.join(".git/refs/heads/main").exists());
    assert_eq!(build(&dir).label, head(&dir));
    let again = build(&dir);
    assert!(!again.ran_build_script, "with the branch packed, every build runs the build script");

    commit_readme(&dir, "docs: after packing");
    assert_eq!(build(&dir).label, head(&dir));
}

#[test]
fn a_linked_worktree_follows_its_own_branch() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = repo(tmp.path(), "crate");
    let worktree = tmp.path().join("wt");
    git(&dir, &["worktree", "add", "-q", "-b", "wt", worktree.to_str().expect("utf-8 path")]);
    assert!(worktree.join(".git").is_file());

    assert_eq!(build(&worktree).label, head(&worktree));
    commit_readme(&worktree, "docs: in the worktree");
    let label = build(&worktree).label;
    assert_eq!(label, head(&worktree));

    // Another branch moving is none of this build's business.
    commit_readme(&dir, "docs: on main");
    let after_main = build(&worktree);
    assert!(!after_main.ran_build_script, "a commit on main ran the worktree's build script");
    assert_eq!(after_main.label, label);
}

#[test]
fn a_reftable_repository_is_followed_too() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("crate");
    write_crate(&dir);
    let init = git_command(&dir, &["init", "-q", "--ref-format=reftable"]).output().expect("run git");
    if !init.status.success() {
        eprintln!("skipped: this git cannot make a reftable repository");
        return;
    }
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "start"]);

    assert_eq!(build(&dir).label, head(&dir));
    assert!(!build(&dir).ran_build_script, "nothing changed, yet the build script ran again");
    commit_readme(&dir, "docs: reftable");
    assert_eq!(build(&dir).label, head(&dir));
}

#[test]
fn outside_a_checkout_there_is_no_commit() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("crate");
    write_crate(&dir);

    assert_eq!(build(&dir).label, "");
}

#[test]
fn a_crate_inside_another_repository_does_not_take_its_commit() {
    // A source archive unpacked in a home directory that is itself a repository.
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).expect("home");
    git(&home, &["init", "-q"]);
    git(&home, &["commit", "-q", "--allow-empty", "-m", "dotfiles"]);
    let dir = home.join("src/sesam");
    write_crate(&dir);

    assert_eq!(build(&dir).label, "");
}

#[test]
fn a_repository_named_in_the_environment_does_not_lend_its_commit() {
    // A git hook or alias of another repository that runs cargo exports
    // GIT_DIR, and some shells export it for a dotfiles repository.
    let tmp = tempfile::tempdir().expect("tempdir");
    let other = tmp.path().join("other");
    fs::create_dir_all(&other).expect("other");
    git(&other, &["init", "-q"]);
    git(&other, &["commit", "-q", "--allow-empty", "-m", "elsewhere"]);
    let archive = tmp.path().join("archive");
    write_crate(&archive);

    let other_git = other.join(".git");
    assert_eq!(build_with(&archive, &[("GIT_DIR", &other_git)]).label, "");

    // A hook of the crate's own repository sets the variables too, to that
    // same repository and its index.
    let dir = repo(tmp.path(), "crate");
    let own_git = dir.join(".git");
    let index = own_git.join("index");
    assert_eq!(build_with(&dir, &[("GIT_DIR", &own_git), ("GIT_INDEX_FILE", &index)]).label, head(&dir));
}
