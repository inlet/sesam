//! The `sesam` command: what the owner (and `sesam check`, an agent) runs.

use crate::client::{self, Reply};
use crate::daemon::{self, MAX_UNLOCK};
use crate::handover;
use crate::log::{self, Filter};
use crate::output;
use crate::paths::Paths;
use crate::protocol::{Code, Request, Response};
use crate::shim;
use crate::timefmt;
use crate::unlock::{self, Console, UnlockOpts};
use lexopt::prelude::*;
use std::ffi::OsString;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;

pub const USAGE: &str = "\
usage: sesam <command>

  unlock [--for <4h|90m>]   approve what projects ask for and unlock it (at most 12h)
  lock                      wipe everything that is unlocked, now
  forget [--project <name>]
                            take back a project's approvals; the next unlock asks again
  status                    locked or unlocked, until when, for which projects
  check                     can the project in this directory use its secrets now?
  log [--project <name>] [--since <4h|90m>] [--refused] [--verbose]
                            what was asked, by whom and why
  install                   put sesam in front of op and add the session hook (asks first)
  uninstall                 take both out again
  --version";

/// Run a `sesam` subcommand and return its exit code.
pub fn main(args: Vec<OsString>) -> i32 {
    // Not for people: `sesam unlock` starts the background process.
    if args.first().is_some_and(|arg| arg == "daemon") {
        daemon::detach_and_run(&daemon_paths(&args[1..]));
    }

    let mut parser = lexopt::Parser::from_args(args);
    let command = match parser.next() {
        Ok(Some(Value(command))) => command,
        Ok(Some(Long("version") | Short('V'))) => return print(&format!("sesam {}", crate::version())),
        Ok(Some(Long("help") | Short('h'))) => return print(USAGE),
        _ => return usage_error(None),
    };
    match command.to_str() {
        Some("unlock") => unlock(parser),
        Some("lock") => lock(),
        Some("forget") => forget(parser),
        Some("status") => status(),
        Some("check") => check(),
        Some("log") => show_log(parser),
        Some("install") => install(),
        Some("uninstall") => uninstall(),
        // Not for people: Claude Code runs this when a session starts.
        Some("hook") => hook(parser),
        other => usage_error(other),
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn install() -> i32 {
    let home = home();
    let path = std::env::var_os("PATH");
    let opts = crate::install::InstallOpts {
        exe: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("sesam")),
        in_agent_session: crate::in_agent_session(),
        // An earlier install of sesam is not the real op.
        real_op: handover::real_op_other_than(&home.join(".local/bin/sesam")),
        // uwsm runs Omarchy's session; on macOS it plays no part.
        uwsm: cfg!(target_os = "linux") && path.as_deref().is_some_and(crate::install::uwsm_runs_the_session),
        path,
        home,
    };
    crate::install::install(&opts, &mut Terminal::default())
}

fn uninstall() -> i32 {
    crate::install::uninstall(&home(), &Paths::from_env(), crate::in_agent_session(), &mut Terminal::default())
}

/// `sesam hook session-start`: the hook's JSON on stdin, text for the
/// session on stdout. Always exits 0: a hook must never disturb a session.
fn hook(mut parser: lexopt::Parser) -> i32 {
    let is_session_start = matches!(parser.next(), Ok(Some(Value(name))) if name == "session-start");
    if is_session_start {
        let mut input = String::new();
        let _ = std::io::Read::read_to_string(&mut std::io::stdin().lock(), &mut input);
        let env_file = std::env::var_os("CLAUDE_ENV_FILE").filter(|file| !file.is_empty()).map(PathBuf::from);
        let text = crate::hook::session_start(&Paths::from_env(), &input, env_file.as_deref());
        if !text.is_empty() {
            let _ = output::stdout(|out| writeln!(out, "{text}"));
        }
    }
    0
}

/// Print `text` and a line end, and return 0, also when nobody reads any
/// more. Output that cannot be written for another reason is reported,
/// with 70.
fn print(text: &str) -> i32 {
    match output::stdout(|out| writeln!(out, "{text}")) {
        Ok(()) => 0,
        Err(error) => {
            output::stderr_line(&format!("sesam: the output could not be written: {error}"));
            70
        }
    }
}

fn usage_error(command: Option<&str>) -> i32 {
    if let Some(command) = command {
        output::stderr_line(&format!("sesam: unknown command '{command}'"));
    }
    output::stderr_line(USAGE);
    64
}

/// `--state-dir <dir> --config-dir <dir>`, falling back to the environment.
fn daemon_paths(args: &[OsString]) -> Paths {
    let mut paths = Paths::from_env();
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let Some(value) = args.next() else { break };
        match flag.to_str() {
            Some("--state-dir") => paths.state_dir = PathBuf::from(value),
            Some("--config-dir") => paths.config_dir = PathBuf::from(value),
            _ => {}
        }
    }
    paths
}

/// The owner's own terminal. Once a line could not be written, as on a
/// terminal that another program left non-blocking, every question is
/// answered no: the owner may not have seen what it is about.
#[derive(Default)]
struct Terminal {
    unseen: bool,
}

impl Console for Terminal {
    fn is_terminal(&self) -> bool {
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
    }

    fn say(&mut self, line: &str) {
        let written = if line.starts_with("sesam: ") {
            output::stderr(line)
        } else {
            output::stdout(|out| writeln!(out, "{line}"))
        };
        self.unseen |= written.is_err();
    }

    fn ask(&mut self, question: &str) -> bool {
        if self.unseen || output::stdout(|out| write!(out, "{question} ")).is_err() {
            self.unseen = true;
            return false;
        }
        let mut answer = String::new();
        if std::io::stdin().read_line(&mut answer).is_err() {
            return false;
        }
        matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    }
}

fn unlock(mut parser: lexopt::Parser) -> i32 {
    let mut duration = MAX_UNLOCK;
    loop {
        match parser.next() {
            Ok(Some(Long("for"))) => {
                let given = parser.value().ok().and_then(|value| value.into_string().ok());
                match given.as_deref().map(timefmt::parse_duration) {
                    Some(Ok(parsed)) => duration = parsed,
                    Some(Err(error)) => {
                        output::stderr_line(&format!("sesam: --for: {error}"));
                        return 64;
                    }
                    None => return usage_error(None),
                }
            }
            Ok(None) => break,
            _ => return usage_error(None),
        }
    }

    let opts = UnlockOpts {
        duration,
        in_agent_session: crate::in_agent_session(),
        cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")),
        exe: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("sesam")),
        real_op: handover::real_op(),
    };
    unlock::run(&Paths::from_env(), &opts, &mut Terminal::default())
}

fn forget(mut parser: lexopt::Parser) -> i32 {
    let mut project = None;
    loop {
        match parser.next() {
            Ok(Some(Long("project"))) => match parser.value().ok().and_then(|value| value.into_string().ok()) {
                Some(name) => project = Some(name),
                None => return usage_error(None),
            },
            Ok(None) => break,
            _ => return usage_error(None),
        }
    }

    let opts = crate::forget::ForgetOpts {
        in_agent_session: crate::in_agent_session(),
        cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")),
        project,
    };
    crate::forget::run(&Paths::from_env(), &opts, &mut Terminal::default())
}

fn lock() -> i32 {
    // An agent would end every session's access, by mistake or because
    // something it read told it to. The owner may lock without a terminal:
    // from a script, a shortcut or when the screen locks.
    if let Some(code) = crate::install::refuse_agent(&mut Terminal::default(), "lock", crate::in_agent_session()) {
        return code;
    }
    if !client::lock(&Paths::from_env()) {
        output::stderr_line(
            "sesam: the background process did not confirm the lock. It may hold values until the unlock ends; \
             run `sesam lock` again, or end the `sesam daemon` process.",
        );
        return 70;
    }
    print("Locked.")
}

fn entries(count: usize) -> String {
    format!("{count} {}", if count == 1 { "entry" } else { "entries" })
}

fn status() -> i32 {
    let text = match client::ask(&Paths::from_env(), &Request::Status) {
        Reply::Answer(Response::Status { expires_at, projects, .. }) if expires_at > log::now() => {
            let mut lines = vec![format!("Unlocked until {}", timefmt::clock(expires_at))];
            // A name is a directory's name, which an agent can choose.
            let names: Vec<String> = projects.iter().map(|project| unlock::printable(&project.name)).collect();
            let width = names.iter().map(|name| unlock::columns(name)).max().unwrap_or(0) + 2;
            for (name, project) in names.iter().zip(&projects) {
                lines.push(format!("  {}{}", unlock::pad(name, width), entries(project.entries)));
            }
            lines.join("\n")
        }
        Reply::Answer(Response::Status { .. }) | Reply::NothingRuns => "Locked.".to_string(),
        // The owner runs this to check that everything is closed. A
        // background process that does not answer, or answers something
        // else, may still hold values.
        Reply::Answer(_) | Reply::NoAnswer => {
            output::stderr_line(
                "sesam: the background process did not confirm whether sesam is locked. \
                 It may hold values until the unlock ends; run `sesam lock`, or end the `sesam daemon` process.",
            );
            return 70;
        }
    };
    print(&text)
}

/// For agents: are this project's secrets available right now? Asking needs
/// no reason, because nothing is handed out.
fn check() -> i32 {
    let ctx = shim::Context::from_env();
    let project = match ctx.project_here() {
        Ok(project) => project,
        Err(code) => return shim::refuse(code, None, None),
    };
    match client::request(&ctx.paths, &Request::Status) {
        Ok(Response::Status { expires_at, projects, .. }) => {
            if expires_at <= log::now() {
                return shim::refuse(Code::Expired, None, None);
            }
            match projects.iter().find(|loaded| loaded.id == project.id).filter(|loaded| loaded.entries > 0) {
                Some(loaded) => {
                    let line = format!(
                        "sesam: available until {} ({} for {})",
                        timefmt::clock(expires_at),
                        entries(loaded.entries),
                        unlock::printable(&project.name)
                    );
                    shim::answer("the output", |out| writeln!(out, "{line}"))
                }
                None => {
                    output::stderr_line("sesam: not_approved: nothing is approved for this project yet.");
                    Code::NotApproved.exit_code()
                }
            }
        }
        Ok(_) => shim::refuse(Code::Internal, None, None),
        Err(code) => shim::refuse(code, None, None),
    }
}

fn show_log(mut parser: lexopt::Parser) -> i32 {
    let mut filter = Filter::default();
    let mut verbose = false;
    loop {
        match parser.next() {
            Ok(Some(Long("refused"))) => filter.refused_only = true,
            Ok(Some(Long("verbose"))) => verbose = true,
            Ok(Some(Long("project"))) => match parser.value().ok().and_then(|value| value.into_string().ok()) {
                Some(name) => filter.project = Some(name),
                None => return usage_error(None),
            },
            Ok(Some(Long("since"))) => {
                let given = parser.value().ok().and_then(|value| value.into_string().ok());
                match given.as_deref().map(timefmt::parse_duration) {
                    Some(Ok(period)) => filter.since = Some(log::now().saturating_sub(period.as_secs())),
                    Some(Err(error)) => {
                        output::stderr_line(&format!("sesam: --since: {error}"));
                        return 64;
                    }
                    None => return usage_error(None),
                }
            }
            Ok(None) => break,
            _ => return usage_error(None),
        }
    }

    let events = log::read(&Paths::from_env());
    // `sesam log | head` stops reading once it has its lines: that is what
    // the owner asked for, not a failure.
    match output::stdout(|out| write_log(out, &events, &filter, verbose)) {
        Ok(()) => 0,
        Err(error) => {
            output::stderr_line(&format!("sesam: the log could not be written: {error}"));
            70
        }
    }
}

/// The lines of `sesam log`, up to the first one that cannot be written.
fn write_log(out: &mut dyn Write, events: &[log::Event], filter: &Filter, verbose: bool) -> std::io::Result<()> {
    for event in log::select(events, filter) {
        let mut parts = vec![timefmt::date_clock(event.time), event.project.clone().unwrap_or_else(|| "-".to_string())];
        parts.push(match &event.outcome {
            Some(outcome) => format!("{}/{outcome}", event.event),
            None => event.event.clone(),
        });
        parts.extend(event.kind.clone());
        // One call is one line, also with many references; `--verbose`
        // lists them all.
        match event.all_references()[..] {
            [] => {}
            [one] => parts.push(one.to_string()),
            [first, ref more @ ..] => parts.push(format!("{first} (and {} more)", more.len())),
        }
        if let Some(reason) = &event.reason {
            parts.push(format!("\"{reason}\""));
        }
        // An agent writes the reason, and more. It must not be able to
        // rewrite the lines of the record the owner reads.
        writeln!(out, "{}", unlock::printable(&parts.join("  ")))?;
        if verbose {
            for line in details(event) {
                writeln!(out, "{}", unlock::printable(&line))?;
            }
        }
    }
    out.flush()
}

/// For `sesam log --verbose`: one indented line for each of the agent, the
/// session, the directory and the processes that the event holds. The
/// processes come one per line, nearest first, their paths lined up. A call
/// that asked for several references lists them first, one per line, as
/// its line in the log names only the first.
fn details(event: &log::Event) -> Vec<String> {
    let mut lines = Vec::new();
    let mut add = |label: &str, value: &str| lines.push(format!("    {label:<9}  {value}"));
    let references = event.all_references();
    if references.len() > 1 {
        for (index, reference) in references.into_iter().enumerate() {
            add(if index == 0 { "asked for" } else { "" }, reference);
        }
    }
    for (label, value) in [("agent", &event.agent), ("session", &event.session), ("directory", &event.cwd)] {
        if let Some(value) = value {
            add(label, value);
        }
    }
    let width = event.processes.iter().map(|process| process.pid.to_string().len()).max().unwrap_or(0);
    for (index, process) in event.processes.iter().enumerate() {
        let pid = format!("{:>width$}", process.pid);
        let value = if process.exe.is_empty() { pid } else { format!("{pid}  {}", process.exe) };
        add(if index == 0 { "processes" } else { "" }, &value);
    }
    lines
}
