//! `sesam install` and `sesam uninstall`. Installing puts sesam in front of
//! the owner's own `op`, so it shows what it will change, asks first, and
//! checks afterwards that the owner's `op` still answers as before.
//!
//! sesam's `op` is `~/.local/bin/op` wherever `~/.local/bin` comes before the
//! real `op` on `PATH`. Omarchy puts `~/.local/bin` last on purpose, so there
//! sesam's `op` gets a directory of its own, which a uwsm drop-in puts first.

use crate::paths::Paths;
use crate::unlock::Console;
use serde_json::{json, Value};
use std::ffi::{OsStr, OsString};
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
    /// The owner's `PATH`, to see whether `~/.local/bin` comes before the
    /// real `op`.
    pub path: Option<OsString>,
    /// Whether uwsm runs the owner's session (Omarchy), so that a drop-in in
    /// `~/.config/uwsm/env.d` reaches every program of the session.
    pub uwsm: bool,
}

/// The uwsm drop-in that puts sesam's own directory first on `PATH`.
pub const UWSM_DROPIN: &str = "# Put sesam's op ahead of the real one, written by `sesam install`.\n\
                               export PATH=\"$HOME/.local/share/sesam/bin:$PATH\"\n";

/// True when uwsm runs the owner's graphical session: the first `uwsm` on
/// `path` answers `uwsm check is-active` with success. Installed is not
/// enough, since a session started without it never reads its drop-ins.
pub fn uwsm_runs_the_session(path: &OsStr) -> bool {
    let Some(uwsm) =
        std::env::split_paths(path).map(|dir| dir.join("uwsm")).find(|uwsm| crate::handover::is_executable(uwsm))
    else {
        return false;
    };
    Command::new(uwsm)
        .args(["check", "is-active"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Where everything goes, below one home directory.
struct Places {
    bin: PathBuf,
    sesam: PathBuf,
    op: PathBuf,
    /// sesam's own directory for `op`, where `~/.local/bin` comes last.
    own_bin: PathBuf,
    own_op: PathBuf,
    /// The uwsm drop-in that puts `own_bin` first on `PATH`.
    dropin: PathBuf,
    settings: PathBuf,
    backup: PathBuf,
    /// Where agents other than Claude Code find sesam's skill.
    skill_dir: PathBuf,
}

impl Places {
    fn below(home: &Path) -> Places {
        let bin = home.join(".local/bin");
        let own_bin = home.join(".local/share/sesam/bin");
        Places {
            sesam: bin.join("sesam"),
            op: bin.join("op"),
            bin,
            own_op: own_bin.join("op"),
            own_bin,
            dropin: home.join(".config/uwsm/env.d/50-sesam"),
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
    entry
        .get("hooks")
        .and_then(Value::as_array)
        .is_some_and(|hooks| hooks.iter().any(|hook| hook.get("command").and_then(Value::as_str) == Some(command)))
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

/// Where sesam's `op` goes.
#[derive(Clone, Copy, PartialEq)]
enum Placement {
    /// `~/.local/bin/op`, a link to `sesam` next to it.
    LocalBin,
    /// `~/.local/share/sesam/bin/op`, put first on `PATH` by the uwsm drop-in.
    OwnDir,
}

impl Placement {
    /// Where `~/.local/bin` already comes before the real `op` (or nothing
    /// says otherwise), sesam's `op` goes there. Where it does not and uwsm
    /// runs the session, it goes in sesam's own directory. Otherwise it still
    /// goes in `~/.local/bin`, and the owner is told to change `PATH`.
    fn choose(opts: &InstallOpts, places: &Places, real_dir: &Path) -> Placement {
        if !ahead(opts.path.as_deref(), &places.bin, real_dir) && opts.uwsm {
            Placement::OwnDir
        } else {
            Placement::LocalBin
        }
    }

    fn dir(self, places: &Places) -> &Path {
        match self {
            Placement::LocalBin => &places.bin,
            Placement::OwnDir => &places.own_bin,
        }
    }

    fn op(self, places: &Places) -> &Path {
        match self {
            Placement::LocalBin => &places.op,
            Placement::OwnDir => &places.own_op,
        }
    }

    /// What the link points at: next to the program a plain name will do.
    fn target(self, places: &Places) -> PathBuf {
        match self {
            Placement::LocalBin => PathBuf::from("sesam"),
            Placement::OwnDir => places.sesam.clone(),
        }
    }

    /// The link as the owner reads it.
    fn shown(self) -> &'static str {
        match self {
            Placement::LocalBin => "~/.local/bin/op",
            Placement::OwnDir => "~/.local/share/sesam/bin/op",
        }
    }

    fn state(self, places: &Places) -> Link {
        match self {
            Placement::LocalBin => link_state(&places.op, &[Path::new("sesam"), &places.sesam]),
            Placement::OwnDir => link_state(&places.own_op, &[&places.sesam]),
        }
    }
}

/// Whether `bin` comes before `real_dir` on `path`. Without a `PATH` to go
/// by, it is taken to come first.
fn ahead(path: Option<&OsStr>, bin: &Path, real_dir: &Path) -> bool {
    let Some(path) = path else { return true };
    let dirs: Vec<PathBuf> = std::env::split_paths(path).collect();
    let position = |dir: &Path| dirs.iter().position(|entry| entry == dir);
    match (position(bin), position(real_dir)) {
        (Some(ours), Some(theirs)) => ours < theirs,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

/// What sits where sesam's `op` goes, or where its drop-in goes.
#[derive(PartialEq)]
enum Link {
    Absent,
    Ours,
    SomeoneElses,
}

/// A link is sesam's when it points at one of `ours`.
fn link_state(link: &Path, ours: &[&Path]) -> Link {
    let Ok(meta) = fs::symlink_metadata(link) else { return Link::Absent };
    if !meta.file_type().is_symlink() {
        return Link::SomeoneElses;
    }
    match fs::read_link(link) {
        Ok(target) if ours.contains(&target.as_path()) => Link::Ours,
        _ => Link::SomeoneElses,
    }
}

/// The drop-in is sesam's when it starts with sesam's own first line.
fn dropin_state(places: &Places) -> Link {
    match fs::read_to_string(&places.dropin) {
        Ok(text) if text.lines().next() == UWSM_DROPIN.lines().next() => Link::Ours,
        Ok(_) => Link::SomeoneElses,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Link::Absent,
        Err(_) => Link::SomeoneElses,
    }
}

/// What one install made, so that it can go again when a later step fails.
#[derive(Default)]
struct Made {
    link: Option<PathBuf>,
    dropin: Option<PathBuf>,
    /// The directories it made, each one before its parent.
    dirs: Vec<PathBuf>,
}

impl Made {
    /// Take it all out again, and name what went for the owner.
    fn take_out(&self) -> Vec<&'static str> {
        let mut removed = Vec::new();
        if let Some(link) = &self.link {
            let _ = fs::remove_file(link);
            removed.push("the link");
        }
        if let Some(dropin) = &self.dropin {
            let _ = fs::remove_file(dropin);
            removed.push("the drop-in");
        }
        for dir in &self.dirs {
            let _ = fs::remove_dir(dir);
        }
        removed
    }
}

/// " The link was taken out again." for what `Made::take_out` names, and
/// nothing when nothing went.
fn taken_out(removed: &[&str]) -> String {
    if removed.is_empty() {
        return String::new();
    }
    let mut what = listed(removed);
    what[..1].make_ascii_uppercase();
    format!(" {what} {} taken out again.", if removed.len() == 1 { "was" } else { "were" })
}

/// Make `dir` with the parents it lacks, and return the directories that
/// were made, each one before its parent.
fn make_dirs(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let missing: Vec<PathBuf> =
        dir.ancestors().take_while(|dir| fs::symlink_metadata(dir).is_err()).map(Path::to_path_buf).collect();
    if let Err(error) = fs::create_dir_all(dir) {
        for dir in &missing {
            let _ = fs::remove_dir(dir);
        }
        return Err(error);
    }
    Ok(missing)
}

/// sesam's own directory for `op` and its parent, when nothing else is in them.
fn remove_own_dirs(places: &Places) {
    let _ = fs::remove_dir(&places.own_bin);
    if let Some(share) = places.own_bin.parent() {
        let _ = fs::remove_dir(share);
    }
}

/// `a`, `a and b`, `a, b and c`.
fn listed(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [only] => only.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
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

/// The file the settings are in: where `~/.claude/settings.json` leads when
/// it is a link, as it is when the owner keeps it in a dotfiles repository.
/// Unlike `canonicalize`, this also follows a link to a file not made yet.
fn settings_file(places: &Places) -> io::Result<PathBuf> {
    let mut path = places.settings.clone();
    // A limit, as the system has one (32 on macOS, 40 on Linux), so that a
    // loop of links ends.
    for _ in 0..40 {
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                // A relative link is relative to the directory it is in.
                let target = fs::read_link(&path)?;
                path = match path.parent() {
                    Some(dir) => dir.join(target),
                    None => target,
                };
            }
            _ => return Ok(path),
        }
    }
    Err(io::Error::other("too many links"))
}

/// Replace the settings file in one step, keeping the mode it had. A link
/// stays a link: the file it leads to is the one replaced.
fn write_settings(places: &Places, settings: &Value) -> io::Result<()> {
    let claude_dir = places.settings.parent().ok_or_else(|| io::Error::other("no settings directory"))?;
    fs::create_dir_all(claude_dir)?;
    // Only ~/.claude is made: a link into a folder that is gone (a moved
    // repository) fails, rather than getting a folder of its own.
    let file = settings_file(places)?;
    let dir = file.parent().ok_or_else(|| io::Error::other("no settings directory"))?;
    let mut text = serde_json::to_string_pretty(settings).map_err(io::Error::other)?;
    text.push('\n');
    // Next to the file itself, so that the rename stays on its file system.
    let temp = dir.join(".settings.json.sesam-tmp");
    fs::write(&temp, text)?;
    if let Ok(meta) = fs::metadata(&file) {
        fs::set_permissions(&temp, meta.permissions())?;
    }
    fs::rename(&temp, &file)
}

pub(crate) fn refuse_who(console: &mut dyn Console, what: &str, in_agent_session: bool) -> Option<i32> {
    // An agent must not be able to put sesam in front of the owner's op,
    // take it away, or take back what the owner approved.
    if let Some(code) = refuse_agent(console, what, in_agent_session) {
        return Some(code);
    }
    if !console.is_terminal() {
        console.say(&format!("sesam: {what} needs an interactive terminal."));
        return Some(64);
    }
    None
}

/// The agent part of `refuse_who`, for a command the owner may also run
/// without a terminal.
pub(crate) fn refuse_agent(console: &mut dyn Console, what: &str, in_agent_session: bool) -> Option<i32> {
    if in_agent_session {
        console.say(&format!("sesam: {what} must be run by the owner, outside an agent session."));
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
    let real_dir = opts.real_op.as_deref().and_then(Path::parent).unwrap_or(Path::new("/"));
    let placement = Placement::choose(opts, &places, real_dir);
    let own_dir = placement == Placement::OwnDir;

    // Everything that could stop the install is checked before anything
    // is changed.
    let link = placement.state(&places);
    if link == Link::SomeoneElses {
        console.say(&format!("sesam: {} already exists and is not sesam's. Nothing was changed.", placement.shown()));
        return 70;
    }
    let dropin = if own_dir { dropin_state(&places) } else { Link::Absent };
    if dropin == Link::SomeoneElses {
        console.say("sesam: ~/.config/uwsm/env.d/50-sesam already exists and is not sesam's. Nothing was changed.");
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
    console.say(&format!("  link  {} to sesam", placement.shown()));
    if own_dir {
        console.say(if dropin == Link::Ours {
            "  keep  ~/.config/uwsm/env.d/50-sesam (already there)"
        } else {
            "  add   ~/.config/uwsm/env.d/50-sesam, so that op finds sesam first from your next login"
        });
    }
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

    let op = placement.op(&places);
    // What this run made goes again when a later step fails.
    let mut made = Made::default();
    if link == Link::Absent {
        let linked = make_dirs(placement.dir(&places)).and_then(|dirs| {
            made.dirs.extend(dirs);
            std::os::unix::fs::symlink(placement.target(&places), op)
        });
        if let Err(error) = linked {
            made.take_out();
            console.say(&format!("sesam: {} could not be linked: {error}.", placement.shown()));
            return 70;
        }
        made.link = Some(op.to_path_buf());
    }

    if own_dir && dropin == Link::Absent {
        let written = places.dropin.parent().map_or(Ok(Vec::new()), make_dirs).and_then(|dirs| {
            made.dirs.extend(dirs);
            fs::write(&places.dropin, UWSM_DROPIN)
        });
        if let Err(error) = written {
            // It was not there before, so a half-written one goes too.
            let _ = fs::remove_file(&places.dropin);
            let removed = taken_out(&made.take_out());
            console.say(&format!("sesam: ~/.config/uwsm/env.d/50-sesam could not be written: {error}.{removed}"));
            return 70;
        }
        made.dropin = Some(places.dropin.clone());
    }

    if !already_hooked {
        let written = (|| -> io::Result<()> {
            if let Some(text) = &original_text {
                fs::write(&places.backup, text)?;
            }
            write_settings(&places, &settings)
        })();
        if let Err(error) = written {
            let removed = taken_out(&made.take_out());
            console.say(&format!("sesam: ~/.claude/settings.json could not be written: {error}.{removed}"));
            return 70;
        }
    }

    // The owner's own `op` must answer exactly as before. Ask the installed
    // one and the real one for their version, outside any agent session,
    // with a PATH that holds only the two.
    let mut check = Command::new(op);
    for mark in crate::MARKS {
        check.env_remove(mark);
    }
    let through_sesam = check
        .arg("--version")
        .env_remove("SESAM_REAL_OP")
        .env("PATH", format!("{}:{}", placement.dir(&places).display(), real_dir.display()))
        .stdin(Stdio::null())
        .output();
    let directly = Command::new(real_op).arg("--version").stdin(Stdio::null()).output();
    let same_answer = matches!(
        (&through_sesam, &directly),
        (Ok(through), Ok(direct)) if through.status.success() && direct.status.success() && through.stdout == direct.stdout
    );
    if !same_answer {
        // As long as the link is there, the owner's own `op` is broken.
        // It goes, also when an earlier install made it, and so does the
        // drop-in that points at it.
        let _ = fs::remove_file(op);
        let mut removed = vec!["the link"];
        if own_dir {
            let _ = fs::remove_file(&places.dropin);
            removed.push("the drop-in");
            remove_own_dirs(&places);
        }
        for dir in &made.dirs {
            let _ = fs::remove_dir(dir);
        }
        if !already_hooked {
            let _ = match &original_text {
                Some(text) => fs::write(&places.settings, text),
                // The file this run made, not a link that leads to it.
                None => settings_file(&places).and_then(fs::remove_file),
            };
            removed.push("the hook");
        }
        console.say(&match &through_sesam {
            Err(error) => format!("sesam: the installed op could not be started: {error}.{}", taken_out(&removed)),
            Ok(_) => format!(
                "sesam: the installed op did not answer like the real op, so {} {} taken out again.",
                listed(&removed),
                if removed.len() == 1 { "was" } else { "were" }
            ),
        });
        return 70;
    }

    // For agents to reach sesam first, its directory must come first.
    if !own_dir && !ahead(opts.path.as_deref(), &places.bin, real_dir) {
        console.say(&format!(
            "Note: ~/.local/bin is not ahead of {} on your PATH, so `op` still reaches the real op first. \
             Put ~/.local/bin in front for sesam to answer agents.",
            real_dir.display()
        ));
    }
    // The drop-in only takes effect at a new login, unless an earlier one
    // already put sesam's own directory first. Not every session reads it,
    // so the owner is told how to check.
    let needs_login = own_dir && !ahead(opts.path.as_deref(), &places.own_bin, real_dir);
    if needs_login {
        console.say(
            "Note: after you log in again, `command -v op` should show the op in ~/.local/share/sesam/bin. \
             If it shows another, your session does not read ~/.config/uwsm/env.d: \
             put ~/.local/share/sesam/bin first on your PATH yourself.",
        );
    }
    // Last: until the hand-over is known to work, no agent is told about sesam.
    if let Err(error) = write_skill(&places) {
        console.say(&format!("Note: the skill for other agents could not be written: {error}."));
    }
    console.say(if needs_login {
        "Installed. Log in again so that agents reach sesam's op, then run `sesam unlock` when agents need secrets."
    } else {
        "Installed. New agent sessions use it from now on; run `sesam unlock` when agents need secrets."
    });
    0
}

pub fn uninstall(home: &Path, paths: &Paths, in_agent_session: bool, console: &mut dyn Console) -> i32 {
    if let Some(code) = refuse_who(console, "uninstall", in_agent_session) {
        return code;
    }
    let places = Places::below(home);
    let command = hook_command(home);

    let our_link = Placement::LocalBin.state(&places) == Link::Ours;
    let our_own_link = Placement::OwnDir.state(&places) == Link::Ours;
    let our_dropin = dropin_state(&places) == Link::Ours;
    let our_program = places.sesam.exists();
    let our_skill = places.skill_dir.join("SKILL.md").exists();
    let settings = read_settings(&places);
    // Settings that cannot be read may still hold the hook.
    let unreadable = settings.as_ref().err().cloned();
    let settings = settings.ok().filter(|(_, settings)| hook_present(settings, &command));
    // Unless its socket is known to be gone, a background process may hold
    // values, and would go on holding them until the unlock ends.
    let may_run = !matches!(paths.socket().try_exists(), Ok(false));
    if !our_link && !our_own_link && !our_dropin && !our_program && !our_skill && settings.is_none() {
        console.say("Nothing of sesam is installed.");
        return 0;
    }

    console.say("sesam will:");
    if may_run {
        console.say("  lock    what is unlocked, as `sesam lock` does");
    }
    if our_link {
        console.say("  remove  ~/.local/bin/op (the link to sesam)");
    }
    if our_own_link {
        console.say("  remove  ~/.local/share/sesam/bin/op (the link to sesam)");
    }
    if our_dropin {
        console.say("  remove  ~/.config/uwsm/env.d/50-sesam");
    }
    if our_program {
        console.say(&match &unreadable {
            None => "  remove  ~/.local/bin/sesam".to_string(),
            Some(why) => format!("  keep    ~/.local/bin/sesam, which the hook may still run: {why}"),
        });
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

    // The lock first, before anything goes. Where no socket is, no background
    // process can be reached and `sesam lock` could do no more, also when the
    // connect failed for another reason, such as a path too long for a socket.
    let locked = crate::client::lock(paths) || matches!(paths.socket().try_exists(), Ok(false));
    // Then the links: from that moment `op` is the real one again.
    let mut failed = false;
    if our_link {
        failed |= fs::remove_file(&places.op).is_err();
    }
    if our_own_link {
        failed |= fs::remove_file(&places.own_op).is_err();
        remove_own_dirs(&places);
    }
    if our_dropin {
        failed |= fs::remove_file(&places.dropin).is_err();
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
    if !locked {
        console.say(
            "sesam: the background process did not confirm the lock. \
             It may hold values until the unlock ends; run `sesam lock`, or end the `sesam daemon` process.",
        );
    }
    // The program last, and only when everything else went: the hook and the
    // links run it, without it `sesam uninstall` cannot be run again, and
    // `sesam lock` needs it while values may still be held.
    if our_program {
        if failed || unreadable.is_some() {
            console.say(
                "sesam: not everything could be removed, so ~/.local/bin/sesam stays. \
                 Run `sesam uninstall` again to see what is left.",
            );
            return 70;
        }
        if !locked {
            console.say(
                "sesam: ~/.local/bin/sesam stays, so that `sesam lock` can be run. \
                 Once it is locked, run `sesam uninstall` again.",
            );
            return 70;
        }
        failed |= fs::remove_file(&places.sesam).is_err();
    }
    if failed {
        console.say("sesam: not everything could be removed.");
    }
    if failed || !locked {
        return 70;
    }
    console.say("Uninstalled.");
    0
}
