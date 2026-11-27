//! sesam holds approved 1Password secrets in memory for a limited time and
//! answers `op` calls made inside Claude Code, so an agent session never
//! opens a 1Password dialog. See docs/superpowers/specs for the design.

pub mod cli;
pub mod client;
pub mod daemon;
pub mod fetch;
pub mod fsutil;
pub mod handover;
pub mod hook;
pub mod install;
pub mod log;
pub mod manifest;
pub mod notify;
pub mod paths;
pub mod project;
pub mod protocol;
pub mod reference;
pub mod shim;
pub mod store;
pub mod timefmt;
pub mod unlock;
pub mod vault;

/// True when this process was started by Claude Code: a Bash tool command, a
/// hook, or an MCP server. Claude Code sets `CLAUDECODE=1` on all of them.
pub fn inside_claude_code() -> bool {
    std::env::var_os("CLAUDECODE").is_some_and(|v| !v.is_empty())
}
