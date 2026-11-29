//! `sesam unlock`: the one moment the owner is asked. It shows what each
//! project wants, takes the owner's approval for anything new, reads the
//! approved entries through the real `op`, and hands the values to the
//! background process for a limited time.

use crate::client;
use crate::daemon::{self, MAX_UNLOCK};
use crate::fetch::{self, FetchError, Wanted};
use crate::log::{self, Event};
use crate::manifest::{self, MANIFEST_PATH, OLD_MANIFEST_PATH};
use crate::paths::Paths;
use crate::project::{self, Project};
use crate::protocol::{Request, Response};
use crate::reference::{same_name, Reference};
use crate::store::{self, LoadError, Store};
use crate::timefmt;
use std::path::PathBuf;
use std::time::Duration;

/// How unlock talks to the owner. The real one is the terminal; tests
/// answer from a script.
pub trait Console {
    fn is_terminal(&self) -> bool;
    fn say(&mut self, line: &str);
    /// Ask a yes-or-no question.
    fn ask(&mut self, question: &str) -> bool;
}

pub struct UnlockOpts {
    /// How long the unlock lasts; at most `daemon::MAX_UNLOCK`.
    pub duration: Duration,
    pub in_agent_session: bool,
    pub cwd: PathBuf,
    /// The sesam executable, to start the background process with.
    pub exe: PathBuf,
    /// The real `op`, when one was found.
    pub real_op: Option<PathBuf>,
}

/// Everything unlock shows comes partly from files an agent can write: the
/// manifests and the reasons in the log. A control or format character in
/// them could rewrite the very lines the owner reads before approving, or
/// hide in them, so every line goes through `printable` first.
pub(crate) struct Printable<'a>(pub(crate) &'a mut dyn Console);

/// The text with every control character and every format character
/// replaced by U+FFFD, so that none of them can move the cursor or clear a
/// line, turn the rest of a line around (bidirectional overrides and
/// isolates), sit in it unseen (zero-width characters, the soft hyphen,
/// tags) or break it in two (the line and paragraph separators). A
/// zero-width joiner between two pictographs stays, as it builds one emoji
/// out of several. Everything else passes as it is, also the few
/// characters that show nothing but are not format characters, such as
/// variation selectors. `sesam log`, `status` and `check`, the session
/// hook and the refusals of `op` print through it too.
pub(crate) fn printable(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let joins_emoji = |index: usize| {
        let before = index.checked_sub(1).map(|before| chars[before]);
        let after = chars.get(index + 1).copied();
        chars[index] == '\u{200D}'
            && before.is_some_and(|c| c == '\u{FE0F}' || is_pictograph(c))
            && after.is_some_and(is_pictograph)
    };
    (0..chars.len())
        .map(|index| {
            let c = chars[index];
            if (c.is_control() || is_format(c)) && !joins_emoji(index) {
                char::REPLACEMENT_CHARACTER
            } else {
                c
            }
        })
        .collect()
}

/// Unicode's format characters (general category Cf) and its line and
/// paragraph separators (Zl, Zp), as of Unicode 16.0. Most show nothing
/// themselves but change how what is around them shows. The soft hyphen is
/// one: some terminals draw it, others do not.
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

/// The blocks that emoji joined by a zero-width joiner are built from:
/// arrows and symbols such as ↔ ♀ ❤ ⬛, and the pictographs from U+1F000 on.
fn is_pictograph(c: char) -> bool {
    matches!(c, '\u{2190}'..='\u{2BFF}' | '\u{1F000}'..='\u{1FAFF}')
}

/// How many columns a terminal gives the text: two for a CJK character or
/// an emoji, also for an emoji built out of several with zero-width
/// joiners, none for a combining accent, one for most else. Ghostty counts
/// exactly so. macOS Terminal gives a joiner a column of its own, so a
/// joined emoji takes more there; no count fits both. U+FFFD,
/// which `printable` puts in place of what it takes out, takes one, except
/// in a terminal set to draw ambiguous characters wide for East Asian text.
pub(crate) fn columns(text: &str) -> usize {
    unicode_width::UnicodeWidthStr::width(text)
}

/// The text followed by spaces up to `width` columns, so that what comes
/// after it starts in the same column on every line. Formatting with
/// `{:<width$}` would count characters, not columns.
pub(crate) fn pad(text: &str, width: usize) -> String {
    format!("{text}{}", " ".repeat(width.saturating_sub(columns(text))))
}

impl Console for Printable<'_> {
    fn is_terminal(&self) -> bool {
        self.0.is_terminal()
    }

    fn say(&mut self, line: &str) {
        self.0.say(&printable(line));
    }

    fn ask(&mut self, question: &str) -> bool {
        self.0.ask(&printable(question))
    }
}

/// The approvals file exists but cannot be used. Saving over it would lose
/// every approval in it, so the owner is told and it is left alone.
pub(crate) fn say_unloadable(console: &mut dyn Console, paths: &Paths, error: &LoadError) {
    console.say(&format!("sesam: {} {error}", paths.projects_file().display()));
    console.say(
        "It holds what you approved and is left as it is. Repair it, or move it aside to approve everything again.",
    );
}

/// Run the unlock conversation and return the exit code.
pub fn run(paths: &Paths, opts: &UnlockOpts, console: &mut dyn Console) -> i32 {
    let console: &mut dyn Console = &mut Printable(console);
    // An agent must never be able to bring up the 1Password dialog.
    if opts.in_agent_session {
        console.say("sesam: unlock must be run by the owner, outside an agent session.");
        return 64;
    }
    if !console.is_terminal() {
        console.say("sesam: unlock needs an interactive terminal.");
        return 64;
    }
    if opts.duration > MAX_UNLOCK {
        console.say("sesam: at most 12h.");
        return 64;
    }

    let mut store = match Store::load(paths) {
        Ok(store) => store,
        Err(error) => {
            say_unloadable(console, paths, &error);
            return 70;
        }
    };
    // Before reading, so that every line is read by at least one unlock
    // before it leaves the previous generation.
    log::rotate(paths);
    let events = log::read(paths);
    // The project here, and every project an agent asked from. Only Claude
    // Code's session hook tells sesam about a project before it asks.
    let mut asked_from: Vec<&str> = Vec::new();
    for event in &events {
        if let (true, Some(cwd)) = (event.event == "request", event.cwd.as_deref()) {
            if !asked_from.contains(&cwd) {
                asked_from.push(cwd);
            }
        }
    }
    let dirs = std::iter::once(opts.cwd.clone()).chain(asked_from.iter().map(std::path::PathBuf::from));
    for dir in dirs {
        let Some(found) = project::locate(&dir) else { continue };
        if store.projects.contains_key(&found.id) {
            continue;
        }
        let asks_for_something =
            project::checkouts(&found).iter().any(|checkout| manifest::file_in(checkout).is_some());
        if asks_for_something {
            store.remember(&found);
        }
    }

    let mut order: Vec<(String, String)> =
        store.projects.iter().map(|(id, stored)| (stored.name.clone(), id.clone())).collect();
    order.sort();
    // Measured as shown: what `printable` puts in place of a format
    // character, such as a lone joiner, takes a column where it took none.
    let width = order.iter().map(|(name, _)| columns(&printable(name))).max().unwrap_or(0) + 2;

    let mut wanted: Vec<Wanted> = Vec::new();
    let mut newly_approved: Vec<(String, String)> = Vec::new();
    for (name, id) in &order {
        let Some(stored) = store.projects.get(id).cloned() else { continue };
        let label = pad(&printable(name), width);
        if !stored.root.is_dir() {
            console.say(&format!("{label}missing, skipped"));
            continue;
        }

        // What every checkout of the project asks for.
        let project = Project { id: id.clone(), name: name.clone(), root: stored.root.clone() };
        let mut requested: Vec<String> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        let mut a_manifest_is_broken = false;
        for checkout in project::checkouts(&project) {
            if manifest::is_in_old_place(&checkout) {
                warnings.push(format!(
                    "  ! {}: {OLD_MANIFEST_PATH} is the old place; move it to {MANIFEST_PATH}",
                    checkout.display()
                ));
            }
            match manifest::read(&checkout) {
                Ok(Some(manifest)) => {
                    for entry in manifest.secrets {
                        match Reference::parse_entry(&entry) {
                            Ok(_) => {
                                if !requested.contains(&entry) {
                                    requested.push(entry);
                                }
                            }
                            Err(why) => {
                                let warning = format!("  ! {entry}: {why}");
                                if !warnings.contains(&warning) {
                                    warnings.push(warning);
                                }
                            }
                        }
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    a_manifest_is_broken = true;
                    warnings.push(format!("  ! {}: {MANIFEST_PATH} {error}", checkout.display()));
                }
            }
        }

        let mut change = store::diff(&stored.approved, &requested);
        if a_manifest_is_broken {
            // A manifest that cannot be read is no reason to forget what
            // was approved.
            change.unchanged.append(&mut change.removed);
        }

        let count = change.unchanged.len() + change.new.len();
        let secrets = if count == 1 { "secret" } else { "secrets" };
        let mut changes: Vec<String> = Vec::new();
        if !change.new.is_empty() {
            changes.push(format!("{} new", change.new.len()));
        }
        if !change.removed.is_empty() {
            changes.push(format!("{} removed", change.removed.len()));
        }
        if changes.is_empty() {
            console.say(&format!("{label}{count} {secrets}, unchanged"));
        } else {
            console.say(&format!("{label}{count} {secrets}, {}:", changes.join(", ")));
        }
        for warning in &warnings {
            console.say(warning);
        }
        for entry in &change.new {
            let whole = Reference::parse_entry(entry).is_ok_and(|parsed| parsed.is_whole_item());
            console.say(&format!("  + {entry}{}", if whole { " (whole item)" } else { "" }));
            if let Some(reason) = latest_refused_reason(&events, name, entry) {
                console.say(&format!("    asked by an agent: \"{reason}\""));
            }
        }
        for entry in &change.removed {
            console.say(&format!("  - {entry} (no longer requested)"));
        }

        let mut approved = change.unchanged;
        if !change.new.is_empty() && console.ask("  Approve? [y/n]") {
            for entry in change.new {
                newly_approved.push((name.clone(), entry.clone()));
                approved.push(entry);
            }
        }
        let entries: Vec<Reference> = approved.iter().filter_map(|entry| Reference::parse_entry(entry).ok()).collect();
        if let Some(stored) = store.projects.get_mut(id) {
            stored.approved = approved;
        }
        if !entries.is_empty() {
            wanted.push(Wanted { project_id: id.clone(), project_name: name.clone(), entries });
        }
    }

    if let Err(error) = store.save(paths) {
        console.say(&format!("sesam: the approvals could not be saved: {error}"));
        return 70;
    }
    for (project, entry) in newly_approved {
        log::append(
            paths,
            &Event {
                time: log::now(),
                event: "approve".to_string(),
                project: Some(project),
                reference: Some(entry),
                ..Event::default()
            },
        );
    }

    if wanted.is_empty() {
        // Nothing is approved any more. Whatever an earlier unlock still
        // holds must go too: the owner has just taken it away.
        if !client::lock(paths) {
            console.say(
                "sesam: nothing to unlock, but the background process did not confirm the lock. \
                 It may hold values until the unlock ends; run `sesam lock`, or end the `sesam daemon` process.",
            );
            return 70;
        }
        console.say("Nothing to unlock.");
        return 0;
    }
    let Some(op) = &opts.real_op else {
        console.say("sesam: real op not found");
        return 70;
    };

    // This is where 1Password asks the owner, once.
    let fetched = match fetch::fetch(op, &wanted) {
        Ok(fetched) => fetched,
        Err(FetchError::NotAuthorized(text)) => {
            console.say(&format!("sesam: 1Password did not authorize: {text}"));
            return 69;
        }
    };

    if let Err(error) = daemon::spawn_detached(paths, &opts.exe) {
        console.say(&format!("sesam: the background process could not be started: {error}"));
        return 70;
    }
    let expires_at = log::now() + opts.duration.as_secs();
    let loaded = client::request(paths, &Request::Load { expires_at, projects: fetched.projects });
    if loaded != Ok(Response::Ok) {
        console.say("sesam: the values could not be handed to the background process.");
        return 70;
    }
    log::append(paths, &Event { time: log::now(), event: "unlock".to_string(), ..Event::default() });

    for problem in &fetched.problems {
        console.say(&format!("  ! {} could not be read: {}", problem.entry, problem.message));
    }
    console.say(&format!("Unlocked until {}", timefmt::clock(expires_at)));
    0
}

/// The reason an agent gave the last time a request with a reference that
/// falls under this new entry was refused in this project.
fn latest_refused_reason(events: &[Event], project: &str, entry: &str) -> Option<String> {
    let entry = Reference::parse_entry(entry).ok()?;
    let falls_under_entry = |reference: &str| {
        Reference::parse(reference).is_ok_and(|asked| {
            same_name(&asked.vault, &entry.vault)
                && same_name(&asked.item, &entry.item)
                && (entry.is_whole_item() || asked.key() == entry.key())
        })
    };
    events
        .iter()
        .rev()
        .filter(|event| event.event == "request" && event.project.as_deref() == Some(project))
        .filter(|event| event.outcome.as_deref() != Some("served"))
        .filter(|event| event.all_references().into_iter().any(falls_under_entry))
        .find_map(|event| event.reason.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first and last code point of every range, and some in between.
    const FORMAT: &str = "\u{00AD}\u{0600}\u{0605}\u{061C}\u{06DD}\u{070F}\u{0890}\u{0891}\u{08E2}\u{180E}\
        \u{200B}\u{200C}\u{200E}\u{200F}\u{2028}\u{2029}\u{202A}\u{202E}\u{2060}\u{2064}\u{2066}\u{2069}\
        \u{206A}\u{206F}\u{FEFF}\u{FFF9}\u{FFFB}\u{110BD}\u{110CD}\u{13430}\u{1343F}\u{1BCA0}\u{1BCA3}\
        \u{1D173}\u{1D17A}\u{E0001}\u{E0020}\u{E007F}";

    #[test]
    fn format_characters_are_replaced() {
        for c in FORMAT.chars() {
            assert_eq!(printable(&format!("a{c}b")), "a\u{FFFD}b", "U+{:04X}", c as u32);
        }
        // Their neighbours are not format characters.
        for c in ['\u{2027}', '\u{202F}', '\u{2065}', '\u{2070}'] {
            assert_eq!(printable(&format!("a{c}b")), format!("a{c}b"), "U+{:04X}", c as u32);
        }
    }

    #[test]
    fn control_characters_are_still_replaced() {
        assert_eq!(printable("a\u{1b}[2K\rb\u{7f}\u{85}"), "a\u{FFFD}[2K\u{FFFD}b\u{FFFD}\u{FFFD}");
    }

    #[test]
    fn ordinary_text_shows_unchanged() {
        for text in ["op://Private/Cloudflare API/token", "café naïve Ærø", "東京 서울", "مرحبا", "🔑 😀 ✅ ❤️ 👍🏽 🇳🇱"]
        {
            assert_eq!(printable(text), text);
        }
    }

    /// Emoji built out of several by a zero-width joiner.
    const JOINED_EMOJI: [&str; 7] = [
        "\u{1F469}\u{200D}\u{1F4BB}",                  // woman technologist
        "\u{1F469}\u{1F3FD}\u{200D}\u{1F4BB}",         // with a skin tone
        "\u{1F3F3}\u{FE0F}\u{200D}\u{1F308}",          // rainbow flag
        "\u{2764}\u{FE0F}\u{200D}\u{1F525}",           // heart on fire
        "\u{1F642}\u{200D}\u{2194}\u{FE0F}",           // head shaking horizontally
        "\u{1F408}\u{200D}\u{2B1B}",                   // black cat
        "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}", // family
    ];

    /// A zero-width joiner builds one emoji out of several.
    #[test]
    fn emoji_show_unchanged() {
        for emoji in JOINED_EMOJI {
            assert_eq!(printable(emoji), emoji);
        }
    }

    /// As Ghostty counts them: CJK and emoji take two columns, an emoji
    /// built with zero-width joiners two for the whole of it, a combining
    /// accent none, and the replacement character one.
    #[test]
    fn columns_count_what_a_terminal_shows() {
        for (text, columns_shown) in
            [("bleep", 5), ("日本", 4), ("한국", 4), ("🚀-app", 6), ("🔑", 2), ("cafe\u{301}", 4), ("\u{FFFD}", 1)]
        {
            assert_eq!(columns(text), columns_shown, "{text:?}");
        }
        for emoji in JOINED_EMOJI {
            assert_eq!(columns(emoji), 2, "{emoji:?}");
        }
    }

    /// What `printable` puts in place of a format character, such as a lone
    /// joiner or a right-to-left override, takes a column where the format
    /// character took none.
    #[test]
    fn columns_of_a_printable_name_count_the_replacement_character() {
        for text in ["a\u{200D}b", "a\u{202E}b", "a\u{200B}b"] {
            assert_eq!(columns(text), 2, "{text:?}");
            assert_eq!(columns(&printable(text)), 3, "{text:?}");
        }
    }

    #[test]
    fn pad_fills_up_to_the_width_in_columns() {
        assert_eq!(pad("bleep", 7), "bleep  ");
        assert_eq!(pad("日本", 7), "日本   ");
        assert_eq!(pad("cafe\u{301}", 7), "cafe\u{301}   ");
        assert_eq!(pad("\u{1F469}\u{200D}\u{1F4BB}", 7), "\u{1F469}\u{200D}\u{1F4BB}     ");
        // Never cut short.
        assert_eq!(pad("bleep", 3), "bleep");
    }

    /// Anywhere else it shows nothing, and could hide in an entry.
    #[test]
    fn zero_width_joiner_outside_emoji_is_replaced() {
        for (text, shown) in [
            ("to\u{200D}ken", "to\u{FFFD}ken"),
            ("\u{200D}😀", "\u{FFFD}😀"),
            ("😀\u{200D}", "😀\u{FFFD}"),
            ("😀\u{200D}\u{200D}😀", "😀\u{FFFD}\u{FFFD}😀"),
            ("a\u{200D}😀", "a\u{FFFD}😀"),
            ("\u{200D}", "\u{FFFD}"),
        ] {
            assert_eq!(printable(text), shown, "{text:?}");
        }
    }
}
