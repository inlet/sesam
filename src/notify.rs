//! A banner for the owner. It is a notification, never a dialog: it must
//! not take focus or wait for anyone. macOS shows it through AppleScript;
//! Linux through `notify-send`, and without that program there is none.

use std::process::{Command, Stdio};

/// Show a banner with this text. Errors are dropped; nothing waits for it.
///
/// `SESAM_NOTIFY_CMD`, when set, names a program that gets the text as its
/// only argument instead (for tests, or another notifier).
pub fn banner(text: &str) {
    let mut command = match std::env::var_os("SESAM_NOTIFY_CMD").filter(|program| !program.is_empty()) {
        Some(program) => {
            let mut command = Command::new(program);
            command.arg(text);
            command
        }
        None => notifier(text),
    };
    let spawned = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    if let Ok(mut child) = spawned {
        // Collect it when it is done, without making anyone wait.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// The system's own way to show a banner with this text.
#[cfg(target_os = "macos")]
fn notifier(text: &str) -> Command {
    let mut command = Command::new("/usr/bin/osascript");
    command.arg("-e").arg(format!("display notification \"{}\" with title \"sesam\"", escaped(text)));
    command
}

/// The system's own way to show a banner with this text. The text is one
/// plain argument, so nothing in it needs escaping.
#[cfg(target_os = "linux")]
fn notifier(text: &str) -> Command {
    let mut command = Command::new("notify-send");
    command.arg("sesam").arg(text);
    command
}

/// The text as an AppleScript string literal's content.
#[cfg(target_os = "macos")]
fn escaped(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn on_linux_the_text_is_one_plain_argument_to_notify_send() {
        let text = "say \"hi\" $HOME; `x`";
        let command = notifier(text);
        assert_eq!(command.get_program(), "notify-send");
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["sesam", text]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn on_macos_the_banner_is_an_applescript_notification() {
        let command = notifier("say \"hi\"");
        assert_eq!(command.get_program(), "/usr/bin/osascript");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["-e", "display notification \"say \\\"hi\\\"\" with title \"sesam\""]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn quotes_and_backslashes_cannot_end_the_script_string() {
        assert_eq!(escaped("plain text 12:30"), "plain text 12:30");
        assert_eq!(escaped("say \"hi\""), "say \\\"hi\\\"");
        assert_eq!(escaped("a\\b"), "a\\\\b");
        assert_eq!(escaped("\\\""), "\\\\\\\"");
    }
}
