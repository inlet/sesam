//! Durations as the owner types them and times as the owner reads them.

use std::time::Duration;

/// `<n>h` or `<n>m`, with n above zero.
pub fn parse_duration(text: &str) -> Result<Duration, String> {
    let explain = || format!("'{}' is not a duration; write it as 4h or 90m", text.trim());
    let text = text.trim();
    let unit = text.chars().last().ok_or_else(explain)?;
    let number = &text[..text.len() - unit.len_utf8()];
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(explain());
    }
    let count: u64 = number.parse().map_err(|_| explain())?;
    let seconds = match unit {
        'h' => count.checked_mul(3600),
        'm' => count.checked_mul(60),
        _ => None,
    };
    match seconds {
        Some(seconds) if seconds > 0 => Ok(Duration::from_secs(seconds)),
        _ => Err(explain()),
    }
}

/// The local calendar time for a moment.
fn local(unix_seconds: u64) -> libc::tm {
    let moment = unix_seconds as libc::time_t;
    // SAFETY: a zeroed tm is a valid value, and localtime_r only writes to it.
    let mut parts: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the duration of the call.
    unsafe { libc::localtime_r(&moment, &mut parts) };
    parts
}

/// Local time of day, `HH:MM`.
pub fn clock(unix_seconds: u64) -> String {
    let parts = local(unix_seconds);
    format!("{:02}:{:02}", parts.tm_hour, parts.tm_min)
}

/// Local date and time, `YYYY-MM-DD HH:MM`.
pub fn date_clock(unix_seconds: u64) -> String {
    let parts = local(unix_seconds);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        parts.tm_year + 1900,
        parts.tm_mon + 1,
        parts.tm_mday,
        parts.tm_hour,
        parts.tm_min
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_parsing() {
        assert_eq!(parse_duration("4h"), Ok(Duration::from_secs(4 * 3600)));
        assert_eq!(parse_duration("90m"), Ok(Duration::from_secs(90 * 60)));
        assert_eq!(parse_duration(" 12h "), Ok(Duration::from_secs(12 * 3600)));
        for bad in ["0h", "4", "h", "-1h", "1.5h", "4d", "", "h4", "4 h"] {
            assert!(parse_duration(bad).is_err(), "{bad:?} was accepted");
        }
    }

    #[test]
    fn clock_is_hours_and_minutes() {
        let text = clock(1_795_772_817);
        assert_eq!(text.len(), 5);
        assert_eq!(text.as_bytes()[2], b':');
        assert!(text.chars().filter(|c| c.is_ascii_digit()).count() == 4);

        // One minute later shows one minute later (or wraps the hour).
        let later = clock(1_795_772_817 + 60);
        assert_ne!(text, later);
    }

    #[test]
    fn date_clock_has_the_date_in_front() {
        let text = date_clock(1_795_772_817);
        assert_eq!(text.len(), 16);
        assert!(text.starts_with("2026-11-2"), "{text}");
        assert!(text.ends_with(&clock(1_795_772_817)));
    }
}
