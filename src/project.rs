//! Which project a directory belongs to. Access is granted per project, so
//! every checkout and worktree of one repository must resolve to the same id.

use crate::manifest::MANIFEST_PATH;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// Stable identity: the repository's common git directory, or outside
    /// git the directory that holds the manifest.
    pub id: String,
    /// Shown to the owner: the name of the root directory.
    pub name: String,
    /// The main checkout.
    pub root: PathBuf,
}

/// The project that `cwd` belongs to, if any.
pub fn locate(cwd: &Path) -> Option<Project> {
    if !cwd.is_dir() {
        return None;
    }
    if let Some(common_dir) = git_common_dir(cwd) {
        // `<root>/.git` for an ordinary repository, also when asked from a
        // linked worktree. A bare repository is its own root.
        let root = match common_dir.file_name() {
            Some(name) if name == ".git" => common_dir.parent()?.to_path_buf(),
            _ => common_dir.clone(),
        };
        return Some(Project { id: common_dir.to_str()?.to_string(), name: name_of(&root), root });
    }

    // Outside git: the nearest directory that holds a manifest.
    let cwd = cwd.canonicalize().ok()?;
    let root = cwd.ancestors().find(|dir| dir.join(MANIFEST_PATH).is_file())?.to_path_buf();
    Some(Project { id: root.to_str()?.to_string(), name: name_of(&root), root })
}

/// The top directory of the checkout that `cwd` is in: the main checkout or
/// a linked worktree. Outside git, the directory that holds the manifest.
pub fn checkout_top(cwd: &Path) -> Option<PathBuf> {
    let cwd = cwd.canonicalize().ok()?;
    cwd.ancestors()
        .find(|dir| dir.join(".git").exists() || dir.join(MANIFEST_PATH).is_file())
        .map(Path::to_path_buf)
}

fn name_of(root: &Path) -> String {
    root.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "/".to_string())
}

/// Run git in `dir`, driven by the directory alone, and return its stdout.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn git_common_dir(cwd: &Path) -> Option<PathBuf> {
    let printed = git(cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    let path = printed.strip_suffix('\n').unwrap_or(&printed);
    if path.is_empty() {
        return None;
    }
    Path::new(path).canonicalize().ok()
}

/// The main checkout and every linked worktree of a project.
pub fn checkouts(project: &Project) -> Vec<PathBuf> {
    let mut found = vec![project.root.clone()];
    let Some(listing) = git(&project.root, &["worktree", "list", "--porcelain"]) else {
        return found;
    };
    for line in listing.lines() {
        let Some(path) = line.strip_prefix("worktree ") else { continue };
        // A worktree whose directory was removed is still listed; skip it.
        let Ok(path) = Path::new(path).canonicalize() else { continue };
        if !found.contains(&path) {
            found.push(path);
        }
    }
    found
}
