//! Shared test sandbox: a private home, a private sesam directory, the built
//! binary reachable as `op` and `sesam`, and a stand-in for the real `op`.
//! Nothing here can reach the real `op` or 1Password.
#![allow(dead_code)]

use sesam::paths::Paths;
use sesam::protocol::{Code, Request, Response};
use sesam::vault::{Exact, Field, File, Item, ProjectSecrets, Secret};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

pub const SESAM_BIN: &str = env!("CARGO_BIN_EXE_sesam");
const FAKE_OP: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/fake-op.sh");

pub struct Sandbox {
    pub dir: tempfile::TempDir,
    /// HOME for spawned processes.
    pub home: PathBuf,
    /// SESAM_HOME for spawned processes: config and state live below it.
    pub sesam_home: PathBuf,
    /// Holds `op` and `sesam`, both symlinks to the built binary.
    pub bin: PathBuf,
    /// Holds the stand-in for the real `op`, also named `op`.
    pub realbin: PathBuf,
    /// Fixtures and the call log of the stand-in.
    pub fake: PathBuf,
}

impl Sandbox {
    pub fn new() -> Sandbox {
        // Under /tmp with a short name: a Unix socket path must stay under 104 bytes.
        let dir = tempfile::Builder::new()
            .prefix("sesam")
            .tempdir_in("/tmp")
            .expect("temp dir");
        let root = dir.path().canonicalize().expect("canonical temp dir");
        let home = root.join("home");
        let sesam_home = root.join("s");
        let bin = root.join("bin");
        let realbin = root.join("realbin");
        let fake = root.join("fake");
        for d in [&home, &sesam_home, &bin, &realbin, &fake] {
            fs::create_dir_all(d).expect("sandbox dir");
        }
        symlink(SESAM_BIN, bin.join("op")).expect("op symlink");
        symlink(SESAM_BIN, bin.join("sesam")).expect("sesam symlink");

        // The stand-in gets its own log and fixture paths baked in, so tests
        // running in parallel never share them through the environment.
        let wrapper = realbin.join("op");
        let script = format!(
            "#!/bin/sh\nexport FAKE_OP_DIR='{}'\nexport FAKE_OP_LOG='{}'\nexec '{}' \"$@\"\n",
            fake.display(),
            fake.join("calls.log").display(),
            FAKE_OP
        );
        fs::write(&wrapper, script).expect("stand-in wrapper");
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).expect("chmod wrapper");

        Sandbox { dir, home, sesam_home, bin, realbin, fake }
    }

    fn base(&self, program: PathBuf) -> Command {
        let mut cmd = Command::new(program);
        cmd.env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_CHILD_SESSION")
            .env_remove("CLAUDE_ENV_FILE")
            .env_remove("SESAM_REASON")
            .env_remove("SESAM_SESSION")
            .env_remove("FAKE_OP_ECHO")
            .env_remove("FAKE_OP_EXIT")
            .env("SESAM_HOME", &self.sesam_home)
            .env("SESAM_REAL_OP", self.realbin.join("op"))
            .env("HOME", &self.home);
        cmd
    }

    /// The binary called as `op`, outside Claude Code.
    pub fn op(&self) -> Command {
        self.base(self.bin.join("op"))
    }

    /// The binary called as `sesam`, outside Claude Code.
    pub fn sesam(&self) -> Command {
        self.base(self.bin.join("sesam"))
    }

    /// Every call the stand-in received, one line of arguments each.
    pub fn stub_calls(&self) -> Vec<String> {
        match fs::read_to_string(self.fake.join("calls.log")) {
            Ok(text) => text.lines().map(str::to_string).collect(),
            Err(_) => Vec::new(),
        }
    }
}

/// Run a command with the given bytes on its stdin and collect its output.
pub fn run_with_stdin(mut cmd: Command, input: &[u8]) -> Output {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    child.stdin.take().expect("stdin").write_all(input).expect("write stdin");
    child.wait_with_output().expect("wait")
}

pub fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Run git hermetically: no global or system config, no signing.
pub fn git(dir: &std::path::Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .args(["-c", "user.name=test", "-c", "user.email=test@example.invalid"])
        .args(["-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"])
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Write `.claude/vault.json` with these entries into a checkout.
pub fn write_manifest(checkout: &std::path::Path, entries: &[&str]) {
    let dir = checkout.join(".claude");
    fs::create_dir_all(&dir).expect("manifest dir");
    let list: Vec<String> = entries.iter().map(|e| format!("{e:?}")).collect();
    fs::write(dir.join("vault.json"), format!("{{\"secrets\": [{}]}}\n", list.join(", ")))
        .expect("write manifest");
}

impl Sandbox {
    /// A git repository with one commit, at `<sandbox>/projects/<name>`.
    pub fn git_project(&self, name: &str) -> PathBuf {
        let root = self.fake.parent().expect("sandbox root").join("projects").join(name);
        fs::create_dir_all(&root).expect("project dir");
        git(&root, &["init", "-q"]);
        git(&root, &["commit", "-q", "--allow-empty", "-m", "start"]);
        root
    }

    /// A linked worktree of `project`, next to it, on a new branch.
    pub fn worktree(&self, project: &std::path::Path, name: &str) -> PathBuf {
        let path = project.parent().expect("projects dir").join(name);
        let branch = name.replace(' ', "-");
        git(project, &["worktree", "add", "-q", "-b", &branch, path.to_str().expect("utf-8 path")]);
        path
    }

    /// The binary called as `op` by an agent's shell command inside Claude Code.
    pub fn op_inside(&self) -> Command {
        let mut cmd = self.op();
        cmd.env("CLAUDECODE", "1").env("CLAUDE_CODE_CHILD_SESSION", "1");
        cmd
    }

    /// The id sesam gives the project that `dir` belongs to.
    pub fn project_id(&self, dir: &std::path::Path) -> String {
        sesam::project::locate(dir).expect("a project").id
    }

    /// A git project whose manifest asks for the fixture's entries.
    pub fn project_with_manifest(&self, name: &str) -> PathBuf {
        let root = self.git_project(name);
        write_manifest(&root, &[TOKEN_REF, BLOB_REF, NUL_REF, "op://Private/App Store Connect"]);
        root
    }

    /// A git project with a manifest, unlocked for an hour with the fixture.
    pub fn loaded_project(&self, name: &str) -> PathBuf {
        let root = self.project_with_manifest(name);
        self.load(HOUR, fixture(&self.project_id(&root)));
        root
    }

    /// Where this sandbox's sesam keeps its files.
    pub fn paths(&self) -> Paths {
        Paths::under(&self.sesam_home)
    }

    /// Start the background process (if needed) and load these projects.
    pub fn load(&self, expires_in: Duration, projects: BTreeMap<String, ProjectSecrets>) {
        let paths = self.paths();
        sesam::daemon::spawn_detached(&paths, std::path::Path::new(SESAM_BIN))
            .expect("start the background process");
        let expires_at = sesam::log::now() + expires_in.as_secs();
        let answer = sesam::client::request(&paths, &Request::Load { expires_at, projects });
        assert_eq!(answer, Ok(Response::Ok));
    }

    /// One request to this sandbox's background process.
    pub fn request(&self, request: &Request) -> Result<Response, Code> {
        sesam::client::request(&self.paths(), request)
    }
}

impl Drop for Sandbox {
    /// Never leave a background process behind when a test ends.
    fn drop(&mut self) {
        if self.paths().socket().exists() {
            let _ = sesam::client::request(&self.paths(), &Request::Lock);
        }
    }
}

pub fn secret(text: &str) -> Secret {
    Secret::new(text.as_bytes().to_vec())
}

pub const HOUR: Duration = Duration::from_secs(3600);
pub const TOKEN_REF: &str = "op://Private/Cloudflare API/token";
pub const TOKEN_VALUE: &str = "tok-123";
pub const BLOB_REF: &str = "op://Private/Cloudflare API/blob";
pub const BLOB_VALUE: &[u8] = b"a\nb\n\xff";
/// A value with a NUL byte in it, which no environment variable can hold.
pub const NUL_REF: &str = "op://Private/Cloudflare API/nul";
pub const KEY_FILE_VALUE: &str = "-----BEGIN PRIVATE KEY-----\nabc\n";

/// What one project may use in most tests: two field entries of the item
/// "Cloudflare API" and the whole item "App Store Connect".
pub fn fixture_secrets() -> ProjectSecrets {
    let field = |id: &str, label: &str, section: Option<(&str, &str)>, value: &str| Field {
        id: id.to_string(),
        label: label.to_string(),
        section_id: section.map(|(id, _)| id.to_string()),
        section_label: section.map(|(_, label)| label.to_string()),
        value: secret(value),
    };
    ProjectSecrets {
        name: "bleep".to_string(),
        items: vec![
            Item {
                id: "itm1".to_string(),
                title: "Cloudflare API".to_string(),
                vault_id: "vlt1".to_string(),
                vault_name: "Private".to_string(),
                whole: false,
                fields: vec![],
                files: vec![],
                exact: vec![
                    Exact { key: "token".to_string(), value: secret(TOKEN_VALUE) },
                    Exact { key: "blob".to_string(), value: Secret::new(BLOB_VALUE.to_vec()) },
                    Exact { key: "nul".to_string(), value: Secret::new(b"a\0b".to_vec()) },
                ],
            },
            Item {
                id: "itm2".to_string(),
                title: "App Store Connect".to_string(),
                vault_id: "vlt1".to_string(),
                vault_name: "Private".to_string(),
                whole: true,
                fields: vec![
                    field("username", "username", None, "patrick"),
                    field("f-kid", "Key ID", Some(("sec1", "API")), "KID42"),
                ],
                files: vec![File {
                    id: "file1".to_string(),
                    name: "AuthKey_ABC.p8".to_string(),
                    section_id: None,
                    section_label: None,
                    content: secret(KEY_FILE_VALUE),
                }],
                exact: vec![],
            },
        ],
    }
}

/// The fixture loaded for one project id.
pub fn fixture(project_id: &str) -> BTreeMap<String, ProjectSecrets> {
    BTreeMap::from([(project_id.to_string(), fixture_secrets())])
}
