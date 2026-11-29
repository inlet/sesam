//! `op item get <item> [--vault <vault>] --format json`
//!
//! Only the item's id and its vault are returned, never a field. Existing
//! release scripts use this to build a reference to a file attached to an
//! item.

use super::{answer, refuse, unsupported, Context};
use crate::client;
use crate::protocol::{Code, Request, Response};
use std::ffi::OsString;

pub fn item(ctx: &Context, args: &[OsString]) -> i32 {
    let mut words: Vec<&str> = Vec::with_capacity(args.len());
    for arg in args {
        match arg.to_str() {
            Some(arg) => words.push(arg),
            None => return unsupported("item"),
        }
    }
    if words.first() != Some(&"get") {
        let sub = words.first().filter(|w| w.chars().all(|c| c.is_ascii_lowercase())).copied().unwrap_or("");
        return unsupported(format!("item {sub}").trim_end());
    }

    let mut item: Option<&str> = None;
    let mut vault: Option<&str> = None;
    let mut format: Option<&str> = None;
    let mut rest = words[1..].iter().copied();
    while let Some(arg) = rest.next() {
        match arg {
            "--vault" => vault = rest.next(),
            "--format" => format = rest.next(),
            _ if arg.starts_with("--vault=") => vault = Some(&arg["--vault=".len()..]),
            _ if arg.starts_with("--format=") => format = Some(&arg["--format=".len()..]),
            _ if arg.starts_with('-') => return unsupported("item get"),
            _ if item.is_none() => item = Some(arg),
            _ => return unsupported("item get"),
        }
    }
    let (Some(item), Some("json")) = (item, format) else {
        return unsupported("item get");
    };

    let reference = match vault {
        Some(vault) => format!("op://{vault}/{item}"),
        None => item.to_string(),
    };
    let project = match ctx.ready() {
        Ok(project) => project,
        Err(code) => {
            ctx.record("item", std::slice::from_ref(&reference), code.as_str());
            return refuse(code, Some(&reference), None);
        }
    };

    let request =
        Request::Item { project: project.id.clone(), item: item.to_string(), vault: vault.map(str::to_string) };
    match client::request(&ctx.paths, &request) {
        Ok(Response::Item { id, title, vault_id, vault_name }) => {
            ctx.record("item", std::slice::from_ref(&reference), "served");
            let json = serde_json::json!({
                "id": id,
                "title": title,
                "vault": { "id": vault_id, "name": vault_name },
            });
            answer("the item", |out| writeln!(out, "{json}"))
        }
        Ok(Response::Refused { code, .. }) | Err(code) => {
            ctx.record("item", std::slice::from_ref(&reference), code.as_str());
            refuse(code, Some(&reference), None)
        }
        Ok(_) => refuse(Code::Internal, None, None),
    }
}
