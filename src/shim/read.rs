//! `op read [-n] [-o <file>] <reference>`

use super::{refuse, resolve, unsupported, Context};
use crate::protocol::Code;
use crate::reference::Reference;
use std::ffi::OsString;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub fn read(ctx: &Context, args: &[OsString]) -> i32 {
    let mut no_newline = false;
    let mut out_file: Option<PathBuf> = None;
    let mut reference: Option<String> = None;

    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let Some(arg) = arg.to_str() else { return unsupported("read") };
        match arg {
            "-n" | "--no-newline" => no_newline = true,
            "-f" | "--force" => {}
            "-o" | "--out-file" => match args.next() {
                Some(file) => out_file = Some(PathBuf::from(file)),
                None => return unsupported("read --out-file"),
            },
            _ if arg.starts_with("--out-file=") => out_file = Some(PathBuf::from(&arg["--out-file=".len()..])),
            _ if arg.starts_with('-') => {
                // Only the flag's name is echoed, never what follows it.
                let flag = arg.split('=').next().unwrap_or(arg);
                return unsupported(&format!("read {flag}"));
            }
            _ if reference.is_none() => reference = Some(arg.to_string()),
            _ => return unsupported("read"),
        }
    }
    let Some(reference) = reference else { return unsupported("read") };
    if let Err(why) = Reference::parse(&reference) {
        let detail = format!("'{reference}' is not a usable secret reference: {why}");
        return refuse(Code::Internal, None, Some(&detail));
    }

    let value = match resolve(ctx, "read", std::slice::from_ref(&reference)) {
        Ok(mut values) if values.len() == 1 => values.remove(0),
        Ok(_) => return refuse(Code::Internal, None, None),
        Err((code, failed)) => return refuse(code, failed.as_deref().or(Some(&reference)), None),
    };

    let written = match &out_file {
        Some(file) => write_private_file(file, value.bytes()),
        None => {
            let mut stdout = std::io::stdout().lock();
            stdout
                .write_all(value.bytes())
                .and_then(|()| if no_newline { Ok(()) } else { stdout.write_all(b"\n") })
                .and_then(|()| stdout.flush())
        }
    };
    match written {
        Ok(()) => 0,
        Err(error) => refuse(Code::Internal, None, Some(&format!("the value could not be written: {error}"))),
    }
}

/// The value alone, in a file only the owner can read.
fn write_private_file(file: &Path, value: &[u8]) -> std::io::Result<()> {
    let mut handle = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(file)?;
    // An existing file keeps its old mode on open; make it private anyway.
    handle.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    handle.write_all(value)
}
