//! `sesam install` and `sesam uninstall`. Installing puts sesam in front of
//! the owner's own `op`, so it shows what it will change, asks first, and
//! checks afterwards that the owner's `op` still answers as before.

use crate::unlock::Console;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub struct InstallOpts {
    /// The owner's home directory.
    pub home: PathBuf,
    /// The sesam executable to install.
    pub exe: PathBuf,
    pub in_agent_session: bool,
    /// The real `op`, when one was found.
    pub real_op: Option<PathBuf>,
    /// The owner's `PATH`, to warn when `~/.local/bin` is not in front.
    pub path: Option<OsString>,
}

/// Where everything goes, below one home directory.
struct Places {
    bin: PathBuf,
    sesam: PathBuf,
    op: PathBuf,
    settings: PathBuf,
    backup: PathBuf,
    /// Where agents other than Claude Code find sesam's skill.
    skill_dir: PathBuf,
}

impl Places {
    fn below(home: &Path) -> Places {
        let bin = home.join(".local/bin");
        Places {
            sesam: bin.join("sesam"),
            op: bin.join("op"),
            bin,
            settings: home.join(".claude/settings.json"),
            backup: home.join(".claude/settings.json.sesam-backup"),
            skill_dir: home.join(".agents/skills/sesam"),
        }
    }
}

/// What agents other than Claude Code read about sesam, from the skill
/// folder they all share. Claude Code is told by the session hook.
const SKILL: &str = include_str!("skill.md");

fn write_skill(places: &Places) -> io::Result<()> {
    fs::create_dir_all(&places.skill_dir)?;
    fs::write(places.skill_dir.join("SKILL.md"), SKILL)
}

/// The command Claude Code runs when a session starts.
pub fn hook_command(home: &Path) -> String {
    let binary = home.join(".local/bin/sesam");
    let binary = binary.to_string_lossy();
    // The command is a shell line, so anything unusual in the path is quoted.
    let plain = binary.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-'));
    if plain {
        format!("{binary} hook session-start")
    } else {
        format!("'{}' hook session-start", binary.replace('\'', "'\\''"))
    }
}

fn runs(entry: &Value, command: &str) -> bool {
    entry.get("hooks").and_then(Value::as_array).is_some_and(|hooks| {
        hooks.iter().any(|hook| hook.get("command").and_then(Value::as_str) == Some(command))
    })
}

fn hook_present(settings: &Value, command: &str) -> bool {
    settings
        .get("hooks")
        .and_then(|hooks| hooks.get("SessionStart"))
        .and_then(Value::as_array)
        .is_some_and(|entries| entries.iter().any(|entry| runs(entry, command)))
}

/// Add the session-start hook to Claude Code's settings. Returns false when
/// it was already there (or the settings do not have the usual shape).
/// Everything else in the settings stays as it is.
pub fn add_hook(settings: &mut Value, command: &str) -> bool {
    let Some(root) = settings.as_object_mut() else { return false };
    let Some(hooks) = root.entry("hooks").or_insert_with(|| json!({})).as_object_mut() else {
        return false;
    };
    let Some(entries) = hooks.entry("SessionStart").or_insert_with(|| json!([])).as_array_mut() else {
        return false;
    };
    if entries.iter().any(|entry| runs(entry, command)) {
        return false;
    }
    entries.push(json!({ "hooks": [{ "type": "command", "command": command }] }));
    true
}

/// Remove the session-start hook again, leaving nothing of it behind.
/// Returns false when it was not there.
pub fn remove_hook(settings: &mut Value, command: &str) -> bool {
    let Some(root) = settings.as_object_mut() else { return false };
    let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) else { return false };
    let Some(entries) = hooks.get_mut("SessionStart").and_then(Value::as_array_mut) else { return false };

    let mut removed = false;
    entries.retain_mut(|entry| {
        let Some(inner) = entry.get_mut("hooks").and_then(Value::as_array_mut) else { return true };
        let before = inner.len();
        inner.retain(|hook| hook.get("command").and_then(Value::as_str) != Some(command));
        let ours_was_here = inner.len() != before;
        removed |= ours_was_here;
        // An entry that only held our hook goes with it.
        !(ours_was_here && inner.is_empty())
    });
    if !removed {
        return false;
    }
    if entries.is_empty() {
        hooks.shift_remove("SessionStart");
    }
    if hooks.is_empty() {
        root.shift_remove("hooks");
    }
    true
}

/// What sits at `~/.local/bin/op`.
#[derive(PartialEq)]
enum Link {
    Absent,
    Ours,
    SomeoneElses,
}

fn link_state(places: &Places) -> Link {
    let Ok(meta) = fs::symlink_metadata(&places.op) else { return Link::Absent };
    if !meta.file_type().is_symlink() {
        return Link::SomeoneElses;
    }
    match fs::read_link(&places.op) {
        Ok(target) if target == Path::new("sesam") || target == places.sesam => Link::Ours,
        _ => Link::SomeoneElses,
    }
}

/// The settings as text and as JSON. A missing file is an empty object.
fn read_settings(places: &Places) -> Result<(Option<String>, Value), String> {
    let text = match fs::read_to_string(&places.settings) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((None, json!({}))),
        Err(error) => return Err(format!("~/.claude/settings.json cannot be read ({error})")),
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(value) if value.is_object() => Ok((Some(text), value)),
        Ok(_) => Err("~/.claude/settings.json does not hold a JSON object".to_string()),
        Err(error) => Err(format!("~/.claude/settings.json is not valid JSON ({error})")),
    }
}

/// Replace the settings file in one step, keeping the mode it had.
fn write_settings(places: &Places, settings: &Value) -> io::Result<()> {
    let dir = places.settings.parent().ok_or_else(|| io::Error::other("no settings directory"))?;
    fs::create_dir_all(dir)?;
    let mut text = serde_json::to_string_pretty(settings).map_err(io::Error::other)?;
    text.push('\n');
    let temp = dir.join(".settings.json.sesam-tmp");
    fs::write(&temp, text)?;
    if let Ok(meta) = fs::metadata(&places.settings) {
        fs::set_permissions(&temp, meta.permissions())?;
    }
    fs::rename(&temp, &places.settings)
}

fn refuse_who(console: &mut dyn Console, what: &str, in_agent_session: bool) -> Option<i32> {
    // An agent must not be able to put sesam in front of the owner's op,
    // or take it away.
    if in_agent_session {
        console.say(&format!("sesam: {what} must be run by the owner, outside an agent session."));
        return Some(64);
    }
    if !console.is_terminal() {
        console.say(&format!("sesam: {what} needs an interactive terminal."));
        return Some(64);
    }
    None
}

pub fn install(opts: &InstallOpts, console: &mut dyn Console) -> i32 {
    if let Some(code) = refuse_who(console, "install", opts.in_agent_session) {
        return code;
    }
    let places = Places::below(&opts.home);
    let command = hook_command(&opts.home);

    // Everything that could stop the install is checked before anything
    // is changed.
    let link = link_state(&places);
    if link == Link::SomeoneElses {
        console.say("sesam: ~/.local/bin/op already exists and is not sesam's. Nothing was changed.");
        return 70;
    }
    let Some(real_op) = &opts.real_op else {
        console.say("sesam: the real op was not found, so there is nothing to hand over to. Nothing was changed.");
        return 70;
    };
    let (original_text, mut settings) = match read_settings(&places) {
        Ok(read) => read,
        Err(why) => {
            console.say(&format!("sesam: {why}. Nothing was changed."));
            return 70;
        }
    };
    let already_hooked = hook_present(&settings, &command);
    if !already_hooked && !add_hook(&mut settings, &command) {
        console.say("sesam: the hooks in ~/.claude/settings.json do not have the usual shape. Nothing was changed.");
        return 70;
    }

    console.say("sesam will:");
    console.say(&format!("  copy  {} to ~/.local/bin/sesam", opts.exe.display()));
    console.say("  link  ~/.local/bin/op to sesam");
    if already_hooked {
        // Nothing is written to the settings then, and no backup is made.
        console.say("  keep  the SessionStart hook in ~/.claude/settings.json (already there)");
    } else {
        console.say(&format!(
            "  add   a SessionStart hook to ~/.claude/settings.json ({})",
            if original_text.is_some() { "copy kept as settings.json.sesam-backup" } else { "a new file" }
        ));
    }
    console.say("  add   a skill for other agents in ~/.agents/skills/sesam");
    console.say(&format!(
        "From then on every `op` call passes through sesam. Outside an agent session it hands over to {}.",
        real_op.display()
    ));
    if !console.ask("Proceed? [y/n]") {
        console.say("Nothing was changed.");
        return 0;
    }

    // The program first: until the link exists it changes nothing for anyone.
    let copied = (|| -> io::Result<()> {
        fs::create_dir_all(&places.bin)?;
        let same = matches!((opts.exe.canonicalize(), places.sesam.canonicalize()), (Ok(a), Ok(b)) if a == b);
        if !same {
            // Through a temp file, so a running sesam is never half written.
            let temp = places.bin.join(".sesam.install-tmp");
            fs::copy(&opts.exe, &temp)?;
            fs::set_permissions(&temp, fs::Permissions::from_mode(0o755))?;
            fs::rename(&temp, &places.sesam)?;
        }
        Ok(())
    })();
    if let Err(error) = copied {
        console.say(&format!("sesam: the program could not be copied: {error}. Nothing else was changed."));
        return 70;
    }

    let made_link = link == Link::Absent;
    if made_link {
        if let Err(error) = std::os::unix::fs::symlink("sesam", &places.op) {
            console.say(&format!("sesam: ~/.local/bin/op could not be linked: {error}."));
            return 70;
        }
    }
    let undo_link = |places: &Places| {
        if made_link {
            let _ = fs::remove_file(&places.op);
        }
    };

    if !already_hooked {
        let written = (|| -> io::Result<()> {
            if let Some(text) = &original_text {
                fs::write(&places.backup, text)?;
            }
            write_settings(&places, &settings)
        })();
        if let Err(error) = written {
            undo_link(&places);
            console.say(&format!("sesam: ~/.claude/settings.json could not be written: {error}. The link was taken out again."));
            return 70;
        }
    }

    // The owner's own `op` must answer exactly as before. Ask the installed
    // one and the real one for their version, outside any agent session,
    // with a PATH that holds only the two.
    let real_dir = real_op.parent().unwrap_or(Path::new("/"));
    let mut check = Command::new(&places.op);
    for mark in crate::MARKS {
        check.env_remove(mark);
    }
    let through_sesam = check
        .arg("--version")
        .env_remove("SESAM_REAL_OP")
        .env("PATH", format!("{}:{}", places.bin.display(), real_dir.display()))
        .stdin(Stdio::null())
        .output();
    let directly = Command::new(real_op).arg("--version").stdin(Stdio::null()).output();
    let same_answer = matches!(
        (&through_sesam, &directly),
        (Ok(through), Ok(direct)) if through.status.success() && direct.status.success() && through.stdout == direct.stdout
    );
    if !same_answer {
        // As long as the link is there, the owner's own `op` is broken.
        // It goes, also when an earlier install made it.
        let _ = fs::remove_file(&places.op);
        let mut message =
            "sesam: the installed op did not answer like the real op, so the link was taken out again.".to_string();
        if !already_hooked {
            let _ = match &original_text {
                Some(text) => fs::write(&places.settings, text),
                None => fs::remove_file(&places.settings),
            };
            message = "sesam: the installed op did not answer like the real op, so the link and the hook were taken out again."
                .to_string();
        }
        console.say(&message);
        return 70;
    }

    // For agents to reach sesam first, its directory must come first.
    if let Some(path) = &opts.path {
        let dirs: Vec<PathBuf> = std::env::split_paths(path).collect();
        let position = |dir: &Path| dirs.iter().position(|entry| entry == dir);
        let in_front = match (position(&places.bin), position(real_dir)) {
            (Some(ours), Some(theirs)) => ours < theirs,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if !in_front {
            console.say(&format!(
                "Note: ~/.local/bin is not ahead of {} on your PATH, so `op` still reaches the real op first. \
                 Put ~/.local/bin in front for sesam to answer agents.",
                real_dir.display()
            ));
        }
    }
    // Last: until the hand-over is known to work, no agent is told about sesam.
    if let Err(error) = write_skill(&places) {
        console.say(&format!("Note: the skill for other agents could not be written: {error}."));
    }
    console.say("Installed. New agent sessions use it from now on; run `sesam unlock` when agents need secrets.");
    0
}

pub fn uninstall(home: &Path, in_agent_session: bool, console: &mut dyn Console) -> i32 {
    if let Some(code) = refuse_who(console, "uninstall", in_agent_session) {
        return code;
    }
    let places = Places::below(home);
    let command = hook_command(home);

    let our_link = link_state(&places) == Link::Ours;
    let our_program = places.sesam.exists();
    let our_skill = places.skill_dir.join("SKILL.md").exists();
    let settings = read_settings(&places).ok().filter(|(_, settings)| hook_present(settings, &command));
    if !our_link && !our_program && !our_skill && settings.is_none() {
        console.say("Nothing of sesam is installed.");
        return 0;
    }

    console.say("sesam will:");
    if our_link {
        console.say("  remove  ~/.local/bin/op (the link to sesam)");
    }
    if our_program {
        console.say("  remove  ~/.local/bin/sesam");
    }
    if settings.is_some() {
        console.say("  remove  its SessionStart hook from ~/.claude/settings.json");
    }
    if our_skill {
        console.say("  remove  the skill in ~/.agents/skills/sesam");
    }
    console.say("What you approved and the log stay where they are.");
    if !console.ask("Proceed? [y/n]") {
        console.say("Nothing was changed.");
        return 0;
    }

    // The link first: from that moment `op` is the real one again.
    let mut failed = false;
    if our_link {
        failed |= fs::remove_file(&places.op).is_err();
    }
    if let Some((_, mut settings)) = settings {
        remove_hook(&mut settings, &command);
        failed |= write_settings(&places, &settings).is_err();
    }
    if our_skill {
        failed |= fs::remove_file(places.skill_dir.join("SKILL.md")).is_err();
        // Only when nothing else was put there.
        let _ = fs::remove_dir(&places.skill_dir);
    }
    if our_program {
        failed |= fs::remove_file(&places.sesam).is_err();
    }
    if failed {
        console.say("sesam: not everything could be removed.");
        return 70;
    }
    console.say("Uninstalled.");
    0
}
