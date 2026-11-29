//! `op` in an agent session. The real `op` is never run from here: a call is
//! answered from the background process or refused at once.

pub mod inject;
pub mod item;
pub mod mask;
pub mod read;
pub mod run;

use crate::client;
use crate::log::{self, Event};
use crate::manifest::{self, MANIFEST_PATH};
use crate::output;
use crate::paths::Paths;
use crate::project::{self, Project};
use crate::protocol::{Code, Request, Response};
use crate::unlock::printable;
use crate::vault::Secret;
use std::env;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;

/// Logged as the reason when Claude Code itself started the program (an MCP
/// server) and nobody could give one.
pub const STARTED_BY_CLAUDE: &str = "(started by Claude Code)";

/// Who is asking. An agent's shell command must say why; a program that
/// Claude Code starts itself has nobody to say it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Shell,
    Claude,
}

/// Everything a request needs to know about where it comes from.
pub struct Context {
    pub paths: Paths,
    pub cwd: PathBuf,
    pub project: Option<Project>,
    pub reason: Option<String>,
    pub session: Option<String>,
    pub agent: Option<crate::Agent>,
    pub origin: Origin,
}

impl Context {
    pub fn from_env() -> Context {
        let text = |name: &str| env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        // Claude Code marks commands run by its Bash tool and hooks; an MCP
        // server it starts itself does not carry that mark and has nobody to
        // give a reason. Every other agent's call, and a program an agent
        // marked itself (SESAM_AGENT), is an agent's command.
        let set = |name: &str| env::var_os(name).is_some_and(|v| !v.is_empty());
        let agent = crate::Agent::from_env();
        let started_by_claude =
            agent == Some(crate::Agent::ClaudeCode) && !set("CLAUDE_CODE_CHILD_SESSION") && !set("SESAM_AGENT");
        let from_shell = !started_by_claude;
        Context {
            paths: Paths::from_env(),
            project: project::locate(&cwd),
            cwd,
            reason: text("SESAM_REASON"),
            // Claude Code's hook exports SESAM_SESSION; Codex and pi pass
            // their own session id to every shell command.
            session: text("SESAM_SESSION")
                .or_else(|| text("CODEX_SESSION_ID"))
                .or_else(|| text("CODEX_THREAD_ID"))
                .or_else(|| text("PI_SESSION_ID")),
            agent,
            origin: if from_shell { Origin::Shell } else { Origin::Claude },
        }
    }

    /// The project this request may be answered for, or why not. Checked
    /// before the background process is asked anything.
    pub fn ready(&self) -> Result<&Project, Code> {
        if self.origin == Origin::Shell && self.reason.is_none() {
            return Err(Code::NoReason);
        }
        self.project_here()
    }

    /// The project of the current directory, when it has a manifest.
    pub fn project_here(&self) -> Result<&Project, Code> {
        let Some(project) = &self.project else {
            return Err(Code::NoManifest);
        };
        if !self.has_manifest(project) {
            return Err(Code::NoManifest);
        }
        Ok(project)
    }

    /// A manifest in the main checkout or in the checkout this request
    /// comes from.
    fn has_manifest(&self, project: &Project) -> bool {
        if manifest::file_in(&project.root).is_some() {
            return true;
        }
        for dir in self.cwd.ancestors() {
            if manifest::file_in(dir).is_some() {
                return true;
            }
            // The top of this checkout: do not look further up.
            if dir.join(".git").exists() {
                break;
            }
        }
        false
    }

    /// Write one request to the log, naming the references it asked for.
    /// Never a value.
    pub fn record(&self, kind: &str, refs: &[String], outcome: &str) {
        let reason = match (&self.reason, self.origin) {
            (Some(reason), _) => Some(reason.clone()),
            (None, Origin::Claude) => Some(STARTED_BY_CLAUDE.to_string()),
            (None, Origin::Shell) => None,
        };
        let (reference, references) = match refs {
            [one] => (Some(one.clone()), Vec::new()),
            several => (None, several.to_vec()),
        };
        let event = Event {
            time: log::now(),
            event: "request".to_string(),
            project: self.project.as_ref().map(|project| project.name.clone()),
            cwd: Some(self.cwd.to_string_lossy().into_owned()),
            session: self.session.clone(),
            agent: self.agent.map(|agent| agent.name().to_string()),
            kind: Some(kind.to_string()),
            reference,
            references,
            reason,
            outcome: Some(outcome.to_string()),
            processes: log::ancestry(8),
        };
        // In a sandbox that keeps this command out of sesam's folder, the
        // background process writes the line instead.
        if !log::append(&self.paths, &event) {
            record_through_background_process(&self.paths, event);
        }
    }
}

/// Hand a request event to the background process to write. One that
/// names several references goes as `RecordCall`. A background process of
/// an earlier build, which runs until its unlock ends, hangs up on that;
/// it then gets one `Record` per reference, the lines it writes in full.
fn record_through_background_process(paths: &Paths, event: Event) {
    if event.references.is_empty() {
        let _ = client::request(paths, &Request::Record { event });
        return;
    }
    if client::request(paths, &Request::RecordCall { event: event.clone() }) == Ok(Response::Ok) {
        return;
    }
    for reference in &event.references {
        let one = Event { reference: Some(reference.clone()), references: Vec::new(), ..event.clone() };
        let _ = client::request(paths, &Request::Record { event: one });
    }
}

/// The values for these references, all or nothing. On refusal: the code
/// and, when one reference caused it, that reference. The call is logged as
/// one request: with every reference when it was served or refused as a
/// whole, with only the one that caused a refusal otherwise.
pub fn resolve(ctx: &Context, kind: &str, refs: &[String]) -> Result<Vec<Secret>, (Code, Option<String>)> {
    let refuse_all = |code: Code| {
        ctx.record(kind, refs, code.as_str());
        Err((code, None))
    };

    let project = match ctx.ready() {
        Ok(project) => project,
        Err(code) => return refuse_all(code),
    };
    let request = Request::Resolve { project: project.id.clone(), refs: refs.to_vec() };
    match client::request(&ctx.paths, &request) {
        Ok(Response::Values { values }) if values.len() == refs.len() => {
            ctx.record(kind, refs, "served");
            Ok(values)
        }
        // The other references were not refused: name only this one.
        Ok(Response::Refused { code, reference: Some(reference) }) => {
            ctx.record(kind, std::slice::from_ref(&reference), code.as_str());
            Err((code, Some(reference)))
        }
        Ok(Response::Refused { code, reference: None }) => refuse_all(code),
        Ok(_) => refuse_all(Code::Internal),
        Err(code) => refuse_all(code),
    }
}

/// Say on stderr why a call is refused, in one stable line that starts with
/// `sesam: <code>:`, and return the exit code for it. The reference and the
/// detail come from the caller (arguments, files, the environment) and go
/// through `printable`, so a line break or an escape sequence in them
/// cannot add a line or rewrite one.
pub fn refuse(code: Code, reference: Option<&str>, detail: Option<&str>) -> i32 {
    let reference = reference.unwrap_or("that reference");
    let text = match code {
        Code::Locked => "no secrets are unlocked. Do not wait or retry; the owner must run 'sesam unlock'.".to_string(),
        Code::Expired => "the unlock has ended. Do not wait or retry; the owner must run 'sesam unlock'.".to_string(),
        Code::NotApproved => format!(
            "{reference} is not approved for this project. Add it to {MANIFEST_PATH}; \
             the owner approves it at the next 'sesam unlock'."
        ),
        Code::NotFound => format!("{reference} does not exist in the approved item."),
        Code::NoManifest => format!("this project has no {MANIFEST_PATH}, so no secrets are available here."),
        Code::NoReason => "say why you need this: SESAM_REASON=\"...\" <command>".to_string(),
        Code::Unsupported => {
            let words = detail.filter(|words| !words.is_empty()).map(|words| format!(" {words}")).unwrap_or_default();
            format!(
                "'op{words}' is not available to agents. \
                 Available: read, run, inject, item get --format json."
            )
        }
        Code::Sandboxed => "this command runs in a sandbox that does not let it reach sesam. \
             Do not retry inside the sandbox: ask to run the command outside it. \
             The owner can allow it for good; for Codex: network_access = true under \
             [sandbox_workspace_write] in ~/.codex/config.toml."
            .to_string(),
        Code::Internal => detail.unwrap_or("something went wrong").to_string(),
    };
    output::stderr_line(&format!("sesam: {}: {}", code.as_str(), printable(&text)));
    code.exit_code()
}

/// Write a value, or text that holds values, to a file only the owner can
/// read.
fn write_private_file(file: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let mut handle = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(file)?;
    // An existing file keeps its old mode on open; make it private anyway.
    handle.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    handle.write_all(bytes)
}

/// Write an answer to stdout and return 0, also when nobody reads any more:
/// the call was answered. An answer that cannot be written for another
/// reason is refused as internal, naming `what` could not be written.
fn answer(what: &str, write: impl FnOnce(&mut dyn Write) -> io::Result<()>) -> i32 {
    match output::stdout(write) {
        Ok(()) => 0,
        Err(error) => refuse(Code::Internal, None, Some(&format!("{what} could not be written: {error}"))),
    }
}

/// Refuse a command, or a form of a command, that sesam does not answer.
pub fn unsupported(words: &str) -> i32 {
    refuse(Code::Unsupported, None, Some(words))
}

/// Answer an `op` call made by an agent and return the exit code.
pub fn main(args: Vec<OsString>) -> i32 {
    let args = without_global_flags(args);
    match args.first().and_then(|arg| arg.to_str()) {
        Some("--version") | Some("-v") => {
            let version = format!("sesam {} (answering op for agents)", crate::version());
            answer("the version", |out| writeln!(out, "{version}"))
        }
        Some("read") => read::read(&Context::from_env(), &args[1..]),
        Some("inject") => inject::inject(&Context::from_env(), &args[1..]),
        Some("item") => item::item(&Context::from_env(), &args[1..]),
        Some("run") => run::run(&Context::from_env(), &args[1..]),
        _ => unsupported(&command_words(&args)),
    }
}

/// `--account <x>` and `--no-color` may appear anywhere before `--`. The
/// first version works with one account, so the flag is accepted and ignored.
fn without_global_flags(args: Vec<OsString>) -> Vec<OsString> {
    let mut kept = Vec::with_capacity(args.len());
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--") => {
                kept.push(arg);
                kept.extend(args);
                break;
            }
            Some("--account") => {
                args.next();
            }
            Some("--no-color") => {}
            Some(text) if text.starts_with("--account=") => {}
            _ => kept.push(arg),
        }
    }
    kept
}

/// The command as the caller typed it, for the refusal message: at most two
/// leading plain words. Later arguments are never echoed; they may hold a
/// value.
fn command_words(args: &[OsString]) -> String {
    args.iter()
        .map_while(|arg| arg.to_str())
        .take_while(|arg| {
            !arg.is_empty() && arg.chars().all(|c| c.is_ascii_lowercase() || c == '-') && !arg.starts_with('-')
        })
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
}
