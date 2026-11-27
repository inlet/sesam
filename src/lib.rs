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

/// True when this process belongs to an agent session, so that the real
/// `op` must not be run. Claude Code sets `CLAUDECODE=1` on everything it
/// starts: Bash tool commands, hooks and MCP servers. A program an agent
/// starts somewhere Claude Code's environment does not reach (another
/// terminal) is marked by the agent itself with `SESAM_AGENT=1`.
pub fn inside_claude_code() -> bool {
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    set("CLAUDECODE") || set("SESAM_AGENT")
}
