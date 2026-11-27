//! A banner for the owner. It is a notification, never a dialog: it must
//! not take focus or wait for anyone.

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
        None => {
            let mut command = Command::new("/usr/bin/osascript");
            command.arg("-e").arg(format!("display notification \"{}\" with title \"sesam\"", escaped(text)));
            command
        }
    };
    let spawned = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    if let Ok(mut child) = spawned {
        // Collect it when it is done, without making anyone wait.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// The text as an AppleScript string literal's content.
fn escaped(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_and_backslashes_cannot_end_the_script_string() {
        assert_eq!(escaped("plain text 12:30"), "plain text 12:30");
        assert_eq!(escaped("say \"hi\""), "say \\\"hi\\\"");
        assert_eq!(escaped("a\\b"), "a\\\\b");
        assert_eq!(escaped("\\\""), "\\\\\\\"");
    }
}
