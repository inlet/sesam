//! Shared test sandbox: a private home, a private sesam directory, the built
//! binary reachable as `op` and `sesam`, and a stand-in for the real `op`.
//! Nothing here can reach the real `op` or 1Password.
#![allow(dead_code)]

use sesam::paths::Paths;
use sesam::protocol::{Code, Request, Response};
use sesam::vault::{Exact, Field, File, Item, ProjectSecrets, Secret};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

pub const SESAM_BIN: &str = env!("CARGO_BIN_EXE_sesam");

/// Environment variables that carry an agent's session id.
const AGENT_SESSION_ENV: [&str; 2] = ["CODEX_SESSION_ID", "PI_SESSION_ID"];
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
        // Whatever starts a background process from this test process gets a
        // notifier that does nothing, so no test, not even an aborted one,
        // can put a real banner on the owner's screen later.
        static QUIET: std::sync::Once = std::sync::Once::new();
        QUIET.call_once(|| std::env::set_var("SESAM_NOTIFY_CMD", "/usr/bin/true"));

        // Under /tmp with a short name: a Unix socket path must stay under 104 bytes.
        let dir = tempfile::Builder::new().prefix("sesam").tempdir_in("/tmp").expect("temp dir");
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
        let script = format!(
            "#!/bin/sh\nexport FAKE_OP_DIR='{}'\nexport FAKE_OP_LOG='{}'\nexec '{}' \"$@\"\n",
            fake.display(),
            fake.join("calls.log").display(),
            FAKE_OP
        );
        write_program(&realbin.join("op"), &script);

        Sandbox { dir, home, sesam_home, bin, realbin, fake }
    }

    fn base(&self, program: PathBuf) -> Command {
        let mut cmd = Command::new(program);
        // The marks every supported agent puts on what it starts: a test
        // run inside one of them must not inherit its mark.
        for name in sesam::MARKS.iter().chain(&AGENT_SESSION_ENV) {
            cmd.env_remove(name);
        }
        cmd.env_remove("CLAUDE_ENV_FILE")
            .env_remove("SESAM_REASON")
            .env_remove("SESAM_SESSION")
            .env_remove("FAKE_OP_ECHO")
            .env_remove("FAKE_OP_EXIT")
            .env("SESAM_HOME", &self.sesam_home)
            .env("SESAM_REAL_OP", self.realbin.join("op"))
            .env("HOME", &self.home);
        cmd
    }

    /// Any program, with this sandbox's environment, outside Claude Code.
    pub fn command(&self, program: impl Into<PathBuf>) -> Command {
        self.base(program.into())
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

/// Write a program that a test runs, through a shell of its own.
///
/// Linux does not start a file that a process holds open for writing. Had
/// this test process written it, a process that another test thread starts
/// during the write would get the open file too and hold it until it runs
/// its own program, and starting the file could then fail with "Text file
/// busy". Written by a shell of its own, it is open for writing only in that
/// shell, which has ended when this returns. Write every program a test
/// starts this way, not with `fs::write`.
pub fn write_program(path: &Path, text: &str) {
    let written = Command::new("/bin/sh")
        .args(["-c", "printf '%s' \"$1\" > \"$2\"", "sh", text])
        .arg(path)
        .status()
        .expect("run sh");
    assert!(written.success(), "{} could not be written", path.display());
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("make it a program");
}

/// Run a command with the given bytes on its stdin and collect its output.
/// A command may exit without reading them; its own test judges whether
/// that is right, so a closed pipe is no failure here.
pub fn run_with_stdin(mut cmd: Command, input: &[u8]) -> Output {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("spawn");
    match child.stdin.take().expect("stdin").write_all(input) {
        Err(error) if error.kind() == ErrorKind::BrokenPipe => {}
        written => written.expect("write stdin"),
    }
    child.wait_with_output().expect("wait")
}

/// The write end of a pipe whose reader has already gone, as in
/// `(sleep 1; sesam status) | true`: everything written to it fails with
/// a broken pipe. The reader is a `true` that has exited.
///
/// On macOS a pipe is made first and marked close-on-exec after, so a
/// program that another test starts in between can keep its reading end.
/// Such a pipe takes a byte, and another one is made.
pub fn reader_gone() -> Stdio {
    for _ in 0..100 {
        let mut reader = Command::new("true").stdin(Stdio::piped()).spawn().expect("start true");
        let mut pipe = reader.stdin.take().expect("stdin of true");
        reader.wait().expect("wait for true");
        match pipe.write(b"x") {
            Err(error) if error.kind() == ErrorKind::BrokenPipe => return Stdio::from(pipe),
            _ => continue,
        }
    }
    panic!("no pipe without a reader");
}

pub fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Run git hermetically: no global or system config, no signing.
pub fn git(dir: &std::path::Path, args: &[&str]) {
    git_out(dir, args);
}

/// Run git as `git` does and return what it printed, without the newline
/// at the end.
pub fn git_out(dir: &std::path::Path, args: &[&str]) -> String {
    let out = git_command(dir, args).output().expect("run git");
    assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("utf-8 output").trim_end().to_owned()
}

/// A git command in `dir` without the owner's or the system's config, the
/// repository of a hook that runs the tests, or commit signing.
pub fn git_command(dir: &std::path::Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .args(["-c", "user.name=test", "-c", "user.email=test@example.invalid"])
        .args(["-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"])
        .args(args);
    cmd
}

/// Write `.agents/vault.json` with these entries into a checkout.
pub fn write_manifest(checkout: &std::path::Path, entries: &[&str]) {
    write_manifest_at(&checkout.join(".agents"), entries);
}

/// Write the manifest in its earlier place, `.claude/vault.json`.
pub fn write_old_manifest(checkout: &std::path::Path, entries: &[&str]) {
    write_manifest_at(&checkout.join(".claude"), entries);
}

fn write_manifest_at(dir: &std::path::Path, entries: &[&str]) {
    fs::create_dir_all(dir).expect("manifest dir");
    let list: Vec<String> = entries.iter().map(|e| format!("{e:?}")).collect();
    fs::write(dir.join("vault.json"), format!("{{\"secrets\": [{}]}}\n", list.join(", "))).expect("write manifest");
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
        if std::os::unix::net::UnixStream::connect(paths.socket()).is_err() {
            // Started here with a notifier that does nothing, so a test can
            // never put a real banner on the owner's screen.
            self.start_daemon(&[("SESAM_NOTIFY_CMD", std::ffi::OsStr::new("/usr/bin/true"))]);
        }
        sesam::daemon::spawn_detached(&paths, std::path::Path::new(SESAM_BIN)).expect("start the background process");
        let expires_at = sesam::log::now() + expires_in.as_secs();
        let answer = sesam::client::request(&paths, &Request::Load { expires_at, projects });
        assert_eq!(answer, Ok(Response::Ok));
    }

    /// Start the background process with extra environment variables, as
    /// `sesam unlock` would have passed them on from the owner's shell.
    pub fn start_daemon(&self, env: &[(&str, &std::ffi::OsStr)]) {
        let paths = self.paths();
        let mut cmd = Command::new(SESAM_BIN);
        cmd.arg("daemon")
            .arg("--state-dir")
            .arg(&paths.state_dir)
            .arg("--config-dir")
            .arg(&paths.config_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for (name, value) in env {
            cmd.env(name, value);
        }
        assert!(cmd.status().expect("start the background process").success());
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::os::unix::net::UnixStream::connect(paths.socket()).is_err() {
            assert!(std::time::Instant::now() < deadline, "the background process did not answer");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// One request to this sandbox's background process.
    pub fn request(&self, request: &Request) -> Result<Response, Code> {
        sesam::client::request(&self.paths(), request)
    }

    /// Put a stand-in background process on the sandbox's socket that never
    /// confirms a request. Replace or remove the socket before the sandbox
    /// is dropped: the drop sends a Lock, which a silent stand-in keeps
    /// waiting until the 2-second timeout.
    pub fn background_process_without_confirmation(&self, how: NoConfirmation) {
        let socket = self.paths().socket();
        fs::create_dir_all(&self.paths().state_dir).expect("state dir");
        let _ = fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).expect("bind the stand-in");
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for mut stream in listener.incoming().flatten() {
                let mut line = String::new();
                let _ = BufReader::new(&stream).read_line(&mut line);
                match how {
                    NoConfirmation::HangUp => {}
                    NoConfirmation::Silence => held.push(stream),
                    NoConfirmation::Refusal => {
                        let refusal = Response::Refused { code: Code::Internal, reference: None };
                        let mut reply = serde_json::to_vec(&refusal).expect("refusal");
                        reply.push(b'\n');
                        let _ = stream.write_all(&reply);
                    }
                }
            }
        });
    }

    /// Put a stand-in on the sandbox's socket for a background process of
    /// this build or an earlier one, and return every request it takes. It
    /// refuses `resolve` as locked and confirms `record`, and `record_call`
    /// when it is of this build. Every other request it hangs up on, as a
    /// background process does on a request it cannot parse.
    pub fn background_process_of(&self, build: Build) -> std::sync::mpsc::Receiver<serde_json::Value> {
        let socket = self.paths().socket();
        fs::create_dir_all(&self.paths().state_dir).expect("state dir");
        let _ = fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).expect("bind the stand-in");
        let (taken, requests) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut line = String::new();
                let _ = BufReader::new(&stream).read_line(&mut line);
                let Ok(request) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
                let reply = match (request["op"].as_str(), build) {
                    (Some("resolve"), _) => Some(Response::Refused { code: Code::Locked, reference: None }),
                    (Some("record"), _) | (Some("record_call"), Build::This) => Some(Response::Ok),
                    _ => None,
                };
                let _ = taken.send(request);
                if let Some(reply) = reply {
                    let mut reply = serde_json::to_vec(&reply).expect("reply");
                    reply.push(b'\n');
                    let _ = stream.write_all(&reply);
                }
            }
        });
        requests
    }

    /// A socket that nobody listens on any more, as a crash leaves it.
    pub fn stale_socket(&self) {
        let socket = self.paths().socket();
        fs::create_dir_all(&self.paths().state_dir).expect("state dir");
        let _ = fs::remove_file(&socket);
        drop(UnixListener::bind(&socket).expect("bind"));
    }
}

/// Which requests a stand-in background process knows.
#[derive(Clone, Copy, Debug)]
pub enum Build {
    /// This build: it knows `record_call`.
    This,
    /// A build from before `record_call`.
    Earlier,
}

/// What a stand-in background process does with each request it takes.
#[derive(Clone, Copy, Debug)]
pub enum NoConfirmation {
    /// Hangs up without a word.
    HangUp,
    /// Keeps the connection open and says nothing until the client stops waiting.
    Silence,
    /// Answers with a refusal.
    Refusal,
}

impl NoConfirmation {
    pub const ALL: [NoConfirmation; 3] = [NoConfirmation::HangUp, NoConfirmation::Silence, NoConfirmation::Refusal];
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

/// What the stand-in answers for `op item get "Cloudflare API"`.
pub const ITEM_CLOUDFLARE: &str = r#"{
  "id": "itm1", "title": "Cloudflare API", "vault": {"id": "vlt1", "name": "Private"},
  "fields": [
    {"id": "credential", "type": "CONCEALED", "label": "token", "value": "tok-123"},
    {"id": "f-zone", "section": {"id": "sec1", "label": "Zone"}, "type": "STRING", "label": "id", "value": "zone-9"}
  ]
}"#;

/// What the stand-in answers for `op item get "App Store Connect"`.
pub const ITEM_APP_STORE: &str = r#"{
  "id": "itm2", "title": "App Store Connect", "vault": {"id": "vlt1", "name": "Private"},
  "fields": [
    {"id": "username", "type": "STRING", "label": "username", "value": "patrick"},
    {"id": "f-kid", "section": {"id": "sec1", "label": "API"}, "type": "STRING", "label": "Key ID", "value": "KID42"}
  ],
  "files": [{"id": "file1", "name": "AuthKey_ABC.p8", "size": 32}]
}"#;

pub const APP_STORE_ENTRY: &str = "op://Private/App Store Connect";

impl Sandbox {
    /// Make the stand-in answer `op item get <spelling>` with this JSON.
    pub fn stub_item(&self, spelling: &str, json: &str) {
        fs::create_dir_all(self.fake.join("items")).expect("items dir");
        fs::write(self.fake.join("items").join(format!("{spelling}.json")), json).expect("item fixture");
    }

    /// Make the stand-in answer `op read --no-newline <reference>`.
    pub fn stub_read(&self, reference: &str, content: &[u8]) {
        fs::create_dir_all(self.fake.join("reads")).expect("reads dir");
        let name: String = reference
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' })
            .collect();
        fs::write(self.fake.join("reads").join(name), content).expect("read fixture");
    }

    /// The two items most unlock tests ask for, with the attached file.
    pub fn stub_usual_items(&self) {
        self.stub_item("Cloudflare API", ITEM_CLOUDFLARE);
        self.stub_item("App Store Connect", ITEM_APP_STORE);
        self.stub_read("op://vlt1/itm2/AuthKey_ABC.p8", KEY_FILE_VALUE.as_bytes());
    }

    /// As the stand-in would be after the owner dismissed 1Password's dialog.
    pub fn deny_authorization(&self) {
        fs::write(self.fake.join("unauthorized"), "").expect("unauthorized marker");
    }

    /// How a test runs `sesam unlock` through the library.
    pub fn unlock_opts(&self, cwd: &std::path::Path, duration: Duration) -> sesam::unlock::UnlockOpts {
        sesam::unlock::UnlockOpts {
            duration,
            in_agent_session: false,
            cwd: cwd.to_path_buf(),
            exe: PathBuf::from(SESAM_BIN),
            real_op: Some(self.realbin.join("op")),
        }
    }
}

/// A terminal that answers from a script and remembers what was said.
pub struct ScriptedConsole {
    pub terminal: bool,
    pub answers: std::collections::VecDeque<bool>,
    pub lines: Vec<String>,
    pub questions: Vec<String>,
}

impl ScriptedConsole {
    pub fn answering(answers: &[bool]) -> ScriptedConsole {
        ScriptedConsole {
            terminal: true,
            answers: answers.iter().copied().collect(),
            lines: Vec::new(),
            questions: Vec::new(),
        }
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }
}

impl sesam::unlock::Console for ScriptedConsole {
    fn is_terminal(&self) -> bool {
        self.terminal
    }

    fn say(&mut self, line: &str) {
        self.lines.push(line.to_string());
    }

    fn ask(&mut self, question: &str) -> bool {
        self.questions.push(question.to_string());
        self.lines.push(question.to_string());
        self.answers.pop_front().expect("an unexpected question was asked")
    }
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

/// What `--version` names after "sesam ": the version and, for a build
/// from a git checkout, the commit it was built from, as in `0.2.0 (560649b)`.
pub fn version_words() -> String {
    let commit = env!("SESAM_COMMIT");
    if commit.is_empty() {
        return env!("CARGO_PKG_VERSION").to_owned();
    }
    let hash = commit.strip_suffix("-dirty").unwrap_or(commit);
    assert!(
        hash.len() >= 7 && hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "not a short commit hash: {commit:?}"
    );
    format!("{} ({commit})", env!("CARGO_PKG_VERSION"))
}
