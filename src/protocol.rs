//! What clients and the background process say to each other: one JSON line
//! per request, one per answer, one request per connection.

use crate::vault::{ProjectSecrets, Secret};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// Replace everything that is held; sent by `sesam unlock`.
    Load { expires_at: u64, projects: BTreeMap<String, ProjectSecrets> },
    /// The values for these references, all or nothing.
    Resolve { project: String, refs: Vec<String> },
    /// Id and vault of an approved item.
    Item { project: String, item: String, vault: Option<String> },
    /// When the unlock ends and how many entries each project holds.
    Status,
    /// Wipe everything and stop.
    Lock,
    /// Wipe one project's values; the others stay unlocked. Sent by
    /// `sesam forget`.
    Forget { project: String },
    /// Write a request event to the log for a client that may not write
    /// the log itself, such as a command in Codex's sandbox.
    Record { event: crate::log::Event },
    /// The same for a request that names several references. A background
    /// process of an earlier build does not know it and hangs up, where its
    /// `Record` would write the line without them.
    RecordCall { event: crate::log::Event },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Response {
    Ok,
    Values { values: Vec<Secret> },
    Item { id: String, title: String, vault_id: String, vault_name: String },
    Status { expires_at: u64, pid: u32, projects: Vec<ProjectStatus> },
    Refused { code: Code, reference: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectStatus {
    pub id: String,
    pub name: String,
    pub entries: usize,
}

/// Why a request was not served. Each has its own exit code and its own
/// word at the start of the message on stderr.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    Unsupported,
    NoReason,
    NoManifest,
    NotFound,
    Locked,
    Internal,
    Expired,
    NotApproved,
    /// The caller runs in a sandbox that does not let it reach sesam.
    Sandboxed,
}

impl Code {
    pub const ALL: [Code; 9] = [
        Code::Unsupported,
        Code::NoReason,
        Code::NoManifest,
        Code::NotFound,
        Code::Locked,
        Code::Internal,
        Code::Expired,
        Code::NotApproved,
        Code::Sandboxed,
    ];

    pub fn exit_code(self) -> i32 {
        match self {
            Code::Unsupported => 64,
            Code::NoReason => 65,
            Code::NoManifest => 66,
            Code::NotFound => 67,
            Code::Locked => 69,
            Code::Internal => 70,
            Code::Expired => 75,
            Code::NotApproved => 77,
            Code::Sandboxed => 78,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Code::Unsupported => "unsupported",
            Code::NoReason => "no_reason",
            Code::NoManifest => "no_manifest",
            Code::NotFound => "not_found",
            Code::Locked => "locked",
            Code::Internal => "internal",
            Code::Expired => "expired",
            Code::NotApproved => "not_approved",
            Code::Sandboxed => "sandboxed",
        }
    }
}
