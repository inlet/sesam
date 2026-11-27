//! `op inject [-i <file>] [-o <file>] [-f]`
//!
//! Copies a template, replacing every secret reference in it by its value.

use super::{refuse, resolve, unsupported, write_private_file, Context};
use crate::protocol::Code;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::ops::Range;
use std::path::PathBuf;
use zeroize::Zeroizing;

const START: &[u8] = b"op://";

/// Every secret reference in a template, with the bytes it occupies. Two
/// forms are found: `{{ op://vault/item/field }}`, where the range covers
/// the braces, and a bare `op://...` made of letters, digits and `-_./`.
pub fn find_references(template: &[u8]) -> Vec<(Range<usize>, String)> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < template.len() {
        let rest = &template[at..];
        if let Some((length, reference)) = enclosed(rest).or_else(|| bare(rest)) {
            found.push((at..at + length, reference));
            at += length;
        } else {
            at += 1;
        }
    }
    found
}

/// `{{ op://... }}` at the start of `rest`: its length and the reference.
fn enclosed(rest: &[u8]) -> Option<(usize, String)> {
    let inner = rest.strip_prefix(b"{{")?;
    let spaces = inner.iter().take_while(|byte| byte.is_ascii_whitespace()).count();
    let inner = &inner[spaces..];
    if !inner.starts_with(START) {
        return None;
    }
    let close = inner.windows(2).position(|pair| pair == b"}}")?;
    let reference = std::str::from_utf8(&inner[..close]).ok()?.trim_end();
    // A reference never runs over a line end; this is an unclosed brace.
    if reference.contains('\n') {
        return None;
    }
    Some((2 + spaces + close + 2, reference.to_string()))
}

/// A bare `op://...` at the start of `rest`: its length and the reference.
fn bare(rest: &[u8]) -> Option<(usize, String)> {
    let tail = rest.strip_prefix(START)?;
    let length = tail
        .iter()
        .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'/'))
        .count();
    if length == 0 {
        return None;
    }
    let total = START.len() + length;
    Some((total, String::from_utf8_lossy(&rest[..total]).into_owned()))
}

pub fn inject(ctx: &Context, args: &[OsString]) -> i32 {
    let mut in_file: Option<PathBuf> = None;
    let mut out_file: Option<PathBuf> = None;
    let mut force = false;

    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let Some(arg) = arg.to_str() else { return unsupported("inject") };
        match arg {
            "-f" | "--force" => force = true,
            "-i" | "--in-file" => match args.next() {
                Some(file) => in_file = Some(PathBuf::from(file)),
                None => return unsupported("inject --in-file"),
            },
            "-o" | "--out-file" => match args.next() {
                Some(file) => out_file = Some(PathBuf::from(file)),
                None => return unsupported("inject --out-file"),
            },
            _ if arg.starts_with("--in-file=") => in_file = Some(PathBuf::from(&arg["--in-file=".len()..])),
            _ if arg.starts_with("--out-file=") => out_file = Some(PathBuf::from(&arg["--out-file=".len()..])),
            _ if arg.starts_with('-') => {
                let flag = arg.split('=').next().unwrap_or(arg);
                return unsupported(&format!("inject {flag}"));
            }
            _ => return unsupported("inject"),
        }
    }

    let template = match &in_file {
        Some(file) => match std::fs::read(file) {
            Ok(bytes) => bytes,
            Err(error) => {
                let detail = format!("template {} could not be read: {error}", file.display());
                return refuse(Code::Internal, None, Some(&detail));
            }
        },
        None => {
            let mut bytes = Vec::new();
            if let Err(error) = std::io::stdin().lock().read_to_end(&mut bytes) {
                return refuse(Code::Internal, None, Some(&format!("the template could not be read: {error}")));
            }
            bytes
        }
    };
    if let Some(file) = &out_file {
        if file.exists() && !force {
            let detail = format!("{} already exists; pass --force to replace it", file.display());
            return refuse(Code::Internal, None, Some(&detail));
        }
    }

    // The filled-in copy holds values, so it is wiped when dropped.
    let mut filled = Zeroizing::new(Vec::with_capacity(template.len()));
    let found = find_references(&template);
    if found.is_empty() {
        filled.extend_from_slice(&template);
    } else {
        let mut refs: Vec<String> = Vec::new();
        for (_, reference) in &found {
            if !refs.contains(reference) {
                refs.push(reference.clone());
            }
        }
        let values = match resolve(ctx, "inject", &refs) {
            Ok(values) => values,
            Err((code, failed)) => return refuse(code, failed.as_deref(), None),
        };
        let mut at = 0;
        for (range, reference) in &found {
            let Some(value) = refs.iter().position(|known| known == reference).and_then(|index| values.get(index))
            else {
                return refuse(Code::Internal, None, None);
            };
            filled.extend_from_slice(&template[at..range.start]);
            filled.extend_from_slice(value.bytes());
            at = range.end;
        }
        filled.extend_from_slice(&template[at..]);
    }

    let written = match &out_file {
        Some(file) => write_private_file(file, &filled),
        None => {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(&filled).and_then(|()| stdout.flush())
        }
    };
    match written {
        Ok(()) => 0,
        Err(error) => refuse(Code::Internal, None, Some(&format!("the result could not be written: {error}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(template: &[u8]) -> Vec<(String, String)> {
        find_references(template)
            .into_iter()
            .map(|(range, reference)| (String::from_utf8_lossy(&template[range]).into_owned(), reference))
            .collect()
    }

    #[test]
    fn finds_enclosed_and_bare_references() {
        let template = b"a={{ op://Private/My Item/field }}\nb=op://v/i/f rest";
        assert_eq!(
            found(template),
            [
                ("{{ op://Private/My Item/field }}".to_string(), "op://Private/My Item/field".to_string()),
                ("op://v/i/f".to_string(), "op://v/i/f".to_string()),
            ]
        );
    }

    #[test]
    fn enclosed_form_allows_any_spacing_and_a_query() {
        assert_eq!(
            found(b"{{op://v/i/key?ssh-format=openssh}} and {{   op://v/i/f\t}}"),
            [
                ("{{op://v/i/key?ssh-format=openssh}}".to_string(), "op://v/i/key?ssh-format=openssh".to_string()),
                ("{{   op://v/i/f\t}}".to_string(), "op://v/i/f".to_string()),
            ]
        );
    }

    #[test]
    fn bare_form_stops_at_the_first_other_character() {
        assert_eq!(
            found(b"url=\"op://v/i-1/f_2.x\"; next=op://a/b/c,"),
            [
                ("op://v/i-1/f_2.x".to_string(), "op://v/i-1/f_2.x".to_string()),
                ("op://a/b/c".to_string(), "op://a/b/c".to_string()),
            ]
        );
    }

    #[test]
    fn things_that_only_look_alike_are_left_alone() {
        assert_eq!(found(b"{{ not one }} op:/almost {{ op://open/but/never-closed"), [(
            "op://open/but/never-closed".to_string(),
            "op://open/but/never-closed".to_string()
        )]);
        assert_eq!(found(b"plain text"), []);
    }
}
