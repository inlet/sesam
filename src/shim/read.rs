//! `op read [-n] [-o <file>] <reference>`

use super::{answer, refuse, resolve, unsupported, write_private_file, Context};
use crate::protocol::Code;
use crate::reference::Reference;
use std::ffi::OsString;
use std::path::PathBuf;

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

    let Some(file) = &out_file else {
        return answer("the value", |out| {
            out.write_all(value.bytes())?;
            if no_newline {
                Ok(())
            } else {
                out.write_all(b"\n")
            }
        });
    };
    match write_private_file(file, value.bytes()) {
        Ok(()) => 0,
        Err(error) => refuse(Code::Internal, None, Some(&format!("the value could not be written: {error}"))),
    }
}
