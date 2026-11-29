//! `op run [--env-file=<file>]... [--no-masking] -- <command> [args...]`
//!
//! Environment variables whose value is a secret reference get the secret
//! instead, and the command runs with them. Unless `--no-masking` is given,
//! the values are replaced in the command's output, as the real `op run`
//! does. The command may run for a long time and talk over its standard
//! streams (an MCP server), so output is passed on as it comes.

use super::mask::Masker;
use super::{refuse, resolve, unsupported, Context};
use crate::protocol::Code;
use crate::vault::Secret;
use std::env;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::thread::{self, JoinHandle};

/// `NAME=value` lines of an env file, in order. Blank lines and `#`
/// comments are skipped, a leading `export ` is accepted, and one pair of
/// surrounding quotes is removed.
pub fn parse_env_file(text: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map(str::trim_start).unwrap_or(line);
        let Some((name, value)) = line.split_once('=') else { continue };
        let name = name.trim();
        if name.is_empty() || name.contains(char::is_whitespace) {
            continue;
        }
        pairs.push((name.to_string(), without_quotes(value.trim()).to_string()));
    }
    pairs
}

fn without_quotes(value: &str) -> &str {
    for quote in ['"', '\''] {
        if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
            return &value[1..value.len() - 1];
        }
    }
    value
}

fn is_reference(value: &str) -> bool {
    value.starts_with("op://")
}

pub fn run(ctx: &Context, args: &[OsString]) -> i32 {
    // Everything before `--` is for us, everything after is the command.
    let Some(split) = args.iter().position(|arg| arg == "--") else {
        return unsupported("run");
    };
    let (flags, command) = (&args[..split], &args[split + 1..]);
    let Some(program) = command.first() else {
        return unsupported("run");
    };

    let mut env_files: Vec<PathBuf> = Vec::new();
    let mut masking = true;
    let mut flags = flags.iter();
    while let Some(flag) = flags.next() {
        match flag.to_str() {
            Some("--no-masking") => masking = false,
            Some("--env-file") => match flags.next() {
                Some(file) => env_files.push(PathBuf::from(file)),
                None => return unsupported("run --env-file"),
            },
            Some(text) if text.starts_with("--env-file=") => {
                env_files.push(PathBuf::from(&text["--env-file=".len()..]));
            }
            Some(text) if text.starts_with('-') => {
                let name = text.split('=').next().unwrap_or(text);
                return unsupported(&format!("run {name}"));
            }
            _ => return unsupported("run"),
        }
    }

    // Variables from the env files. As with the real op, an env file wins
    // over what is already in the environment, and a later file wins over
    // an earlier one.
    let mut from_files: Vec<(String, String)> = Vec::new();
    for file in &env_files {
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(error) => {
                let detail = format!("env file {} could not be read: {error}", file.display());
                return refuse(Code::Internal, None, Some(&detail));
            }
        };
        for (name, value) in parse_env_file(&text) {
            from_files.retain(|(known, _)| known != &name);
            from_files.push((name, value));
        }
    }

    // Every variable whose whole value is a reference gets the secret.
    let mut wanted: Vec<(OsString, String)> = Vec::new();
    for (name, value) in env::vars_os() {
        // What an env file sets replaces the environment's value.
        if from_files.iter().any(|(from_file, _)| name == from_file.as_str()) {
            continue;
        }
        if let Some(value) = value.to_str().filter(|value| is_reference(value)) {
            wanted.push((name, value.to_string()));
        }
    }
    let mut child = Command::new(program);
    child.args(&command[1..]);
    for (name, value) in &from_files {
        if is_reference(value) {
            wanted.push((OsString::from(name), value.clone()));
        } else {
            child.env(name, value);
        }
    }
    if wanted.iter().any(|(_, reference)| reference.contains('$')) {
        // The real op expands variables inside references; not yet here.
        return unsupported("run with a variable inside a reference");
    }

    let mut secrets: Vec<Secret> = Vec::new();
    if !wanted.is_empty() {
        let mut refs: Vec<String> = Vec::new();
        for (_, reference) in &wanted {
            if !refs.contains(reference) {
                refs.push(reference.clone());
            }
        }
        secrets = match resolve(ctx, "run", &refs) {
            Ok(values) => values,
            Err((code, failed)) => return refuse(code, failed.as_deref(), None),
        };
        for (name, reference) in &wanted {
            let Some(value) = refs.iter().position(|known| known == reference).and_then(|at| secrets.get(at)) else {
                return refuse(Code::Internal, None, None);
            };
            if value.bytes().contains(&0) {
                let detail = format!(
                    "the value for {} contains a NUL byte and cannot be put in the environment",
                    name.to_string_lossy()
                );
                return refuse(Code::Internal, None, Some(&detail));
            }
            child.env(name, OsStr::from_bytes(value.bytes()));
        }
    }

    if secrets.is_empty() || !masking {
        // Nothing to hide: become the command itself.
        let error = child.exec();
        return could_not_start(program, &error);
    }
    run_masked(child, &secrets, program)
}

fn could_not_start(program: &OsStr, error: &io::Error) -> i32 {
    let detail = format!("'{}' could not be started: {error}", program.to_string_lossy());
    refuse(Code::Internal, None, Some(&detail))
}

/// The running command, for the signal handler.
static CHILD: AtomicI32 = AtomicI32::new(0);

/// Pass a signal on to the command. Only async-signal-safe calls here.
extern "C" fn forward(signal: libc::c_int) {
    let pid = CHILD.load(Ordering::Relaxed);
    if pid > 0 {
        // SAFETY: kill is async-signal-safe and the pid is our own child.
        unsafe { libc::kill(pid, signal) };
    }
}

/// Whether this process ignores the signal, as it does when it was started
/// with the signal ignored (`nohup`, or `&` in a script for SIGINT).
fn is_ignored(signal: libc::c_int) -> bool {
    // SAFETY: an all-zero sigaction is a valid value to read into.
    let mut current: libc::sigaction = unsafe { std::mem::zeroed() };
    // SAFETY: with no new action, sigaction only reads the current one.
    let read = unsafe { libc::sigaction(signal, std::ptr::null(), &mut current) };
    read == 0 && current.sa_sigaction == libc::SIG_IGN
}

/// The signals passed on to the command.
const FORWARDED: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

/// Pass the signal on to the command from now on.
fn catch(signal: libc::c_int) {
    // SAFETY: `forward` is a valid handler that only calls kill.
    unsafe { libc::signal(signal, forward as extern "C" fn(libc::c_int) as libc::sighandler_t) };
}

fn run_masked(mut command: Command, secrets: &[Secret], program: &OsStr) -> i32 {
    // A signal this process was started with ignored stays ignored until the
    // command has started, so that the command inherits that, as it would
    // when run directly. A caught signal is back at its default action in
    // the command.
    let ignored: Vec<libc::c_int> = FORWARDED.into_iter().filter(|&signal| is_ignored(signal)).collect();
    for signal in FORWARDED.into_iter().filter(|signal| !ignored.contains(signal)) {
        catch(signal);
    }
    let spawned = command.stdin(Stdio::inherit()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => return could_not_start(program, &error),
    };
    CHILD.store(child.id() as i32, Ordering::Relaxed);
    // From here the ignored signals are passed on as well: the command may
    // have set a handler of its own for one, and decides what it does with
    // it, as it would when the signal was sent to it directly.
    for &signal in &ignored {
        catch(signal);
    }

    let values: Vec<&[u8]> = secrets.iter().map(Secret::bytes).collect();
    let pumps: Vec<JoinHandle<()>> = [
        child.stdout.take().map(|from| pump(from, io::stdout(), Masker::new(&values))),
        child.stderr.take().map(|from| pump(from, io::stderr(), Masker::new(&values))),
    ]
    .into_iter()
    .flatten()
    .collect();

    let status = child.wait();
    CHILD.store(0, Ordering::Relaxed);
    // The command is gone, so there is nobody left to pass a signal on to.
    // From here a signal does what it did when this process started, also
    // while a child the command left behind still holds the output open.
    for signal in FORWARDED {
        let action = if ignored.contains(&signal) { libc::SIG_IGN } else { libc::SIG_DFL };
        // SAFETY: ignoring a signal or restoring its default action is always valid.
        unsafe { libc::signal(signal, action) };
    }
    for pump in pumps {
        let _ = pump.join();
    }
    match status {
        Ok(status) => status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)),
        Err(_) => Code::Internal.exit_code(),
    }
}

/// Copy output through the masker, writing it on as soon as it arrives.
fn pump<R, W>(mut from: R, mut to: W, mut masker: Masker) -> JoinHandle<()>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    thread::spawn(move || {
        let mut buffer = vec![0u8; 64 * 1024];
        let mut out = Vec::new();
        loop {
            let count = match from.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            out.clear();
            masker.feed(&buffer[..count], &mut out);
            if to.write_all(&out).and_then(|()| to.flush()).is_err() {
                // Nobody is reading any more.
                return;
            }
        }
        out.clear();
        masker.finish(&mut out);
        let _ = to.write_all(&out);
        let _ = to.flush();
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_env_file_handles_quotes_comments_and_export() {
        let text = "\n# a comment\nPLAIN=hello\nexport TOKEN=op://Private/Cloudflare API/token\n \
                    QUOTED = \"op://v/i/f\" \nSINGLE='x y'\nEMPTY=\nWITH_EQUALS=a=b\nno equals sign\n=novalue\n";
        let pairs: Vec<(&str, &str)> = vec![
            ("PLAIN", "hello"),
            ("TOKEN", "op://Private/Cloudflare API/token"),
            ("QUOTED", "op://v/i/f"),
            ("SINGLE", "x y"),
            ("EMPTY", ""),
            ("WITH_EQUALS", "a=b"),
        ];
        let parsed = parse_env_file(text);
        let parsed: Vec<(&str, &str)> = parsed.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(parsed, pairs);
    }
}
