//! Finding the project of a directory, and reading its manifest.

mod support;

use sesam::manifest::{self, Manifest, ManifestError};
use sesam::paths::Paths;
use sesam::project::{checkouts, locate};
use std::fs;
use std::path::PathBuf;
use support::{write_manifest, write_old_manifest, Sandbox};

#[test]
fn worktree_and_main_checkout_are_one_project() {
    let sb = Sandbox::new();
    let main = sb.git_project("main");
    let wt = sb.worktree(&main, "wt");
    fs::create_dir_all(main.join("sub/deeper")).unwrap();

    let from_sub = locate(&main.join("sub/deeper")).expect("project from a subdirectory");
    let from_wt = locate(&wt).expect("project from a worktree");

    assert_eq!(from_sub.id, from_wt.id);
    assert_eq!(from_sub.name, "main");
    assert_eq!(from_sub.root, main);
    assert_eq!(from_wt.root, main);
    assert_eq!(checkouts(&from_wt), [main, wt]);
}

#[test]
fn directory_with_space_in_its_name_works() {
    let sb = Sandbox::new();
    let root = sb.git_project("my project");
    let wt = sb.worktree(&root, "other tree");

    let project = locate(&wt).expect("project");
    assert_eq!(project.name, "my project");
    assert_eq!(checkouts(&project), [root, wt]);
}

#[test]
fn outside_git_the_manifest_directory_is_the_project() {
    let sb = Sandbox::new();
    let dir = sb.home.join("plain");
    fs::create_dir_all(dir.join("a/b")).unwrap();
    write_manifest(&dir, &["op://v/i/f"]);

    let project = locate(&dir.join("a/b")).expect("project");
    assert_eq!(project.root, dir);
    assert_eq!(project.id, dir.to_str().unwrap());
    assert_eq!(project.name, "plain");
    assert_eq!(checkouts(&project), [dir]);
}

#[test]
fn outside_git_a_manifest_in_the_old_place_also_makes_a_project() {
    let sb = Sandbox::new();
    let dir = sb.home.join("plain");
    fs::create_dir_all(dir.join("a")).unwrap();
    write_old_manifest(&dir, &["op://v/i/f"]);

    let project = locate(&dir.join("a")).expect("project");
    assert_eq!(project.root, dir);
}

#[test]
fn the_old_place_is_read_until_the_new_one_exists() {
    let sb = Sandbox::new();
    let dir = sb.home.join("m");
    fs::create_dir_all(&dir).unwrap();

    write_old_manifest(&dir, &["op://a/old/x"]);
    assert_eq!(manifest::read(&dir), Ok(Some(Manifest { secrets: vec!["op://a/old/x".into()] })));

    write_manifest(&dir, &["op://a/new/x"]);
    assert_eq!(manifest::read(&dir), Ok(Some(Manifest { secrets: vec!["op://a/new/x".into()] })));
}

#[test]
fn nothing_to_find_is_none() {
    let sb = Sandbox::new();
    assert_eq!(locate(&sb.home), None);
    assert_eq!(locate(&sb.home.join("does/not/exist")), None);
}

#[test]
fn manifest_states() {
    let sb = Sandbox::new();
    let dir = sb.home.join("m");
    fs::create_dir_all(dir.join(".agents")).unwrap();
    let file = dir.join(".agents/vault.json");

    assert_eq!(manifest::read(&dir), Ok(None));

    fs::write(&file, r#"{"secrets": [" op://a/b/c ", "op://a/d"], "account": "x"}"#).unwrap();
    assert_eq!(
        manifest::read(&dir),
        Ok(Some(Manifest { secrets: vec!["op://a/b/c".into(), "op://a/d".into()] }))
    );

    fs::write(&file, "{nope").unwrap();
    assert!(matches!(manifest::read(&dir), Err(ManifestError::Invalid(_))));

    fs::write(&file, r#"{"secrets": "x"}"#).unwrap();
    assert!(matches!(manifest::read(&dir), Err(ManifestError::Invalid(_))));

    fs::write(&file, r#"{"secrets": ["op://a/b/c", 7]}"#).unwrap();
    assert!(matches!(manifest::read(&dir), Err(ManifestError::Invalid(_))));

    fs::write(&file, r#"{"other": []}"#).unwrap();
    assert!(matches!(manifest::read(&dir), Err(ManifestError::Invalid(_))));
}

#[test]
fn paths_follow_sesam_home() {
    let with = Paths::resolve(Some("/x/s".into()), Some("/home/u".into()));
    assert_eq!(with.config_dir, PathBuf::from("/x/s/config"));
    assert_eq!(with.state_dir, PathBuf::from("/x/s/state"));
    assert_eq!(with, Paths::under(&PathBuf::from("/x/s")));

    let without = Paths::resolve(None, Some("/home/u".into()));
    assert_eq!(without.config_dir, PathBuf::from("/home/u/.config/sesam"));
    assert_eq!(without.state_dir, PathBuf::from("/home/u/.local/state/sesam"));
    assert_eq!(without.socket(), PathBuf::from("/home/u/.local/state/sesam/daemon.sock"));
    assert_eq!(without.projects_file(), PathBuf::from("/home/u/.config/sesam/projects.json"));

    // An empty SESAM_HOME counts as not set.
    assert_eq!(Paths::resolve(Some("".into()), Some("/home/u".into())), without);
}
