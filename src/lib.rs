//! sesam holds approved 1Password secrets in memory for a limited time and
//! answers `op` calls made by coding agents, so an agent session never
//! opens a 1Password dialog.

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
compile_error!("sesam runs on macOS and Linux");

pub mod cli;
pub mod client;
pub mod daemon;
pub mod fetch;
pub mod forget;
pub mod fsutil;
pub mod handover;
pub mod hook;
pub mod install;
pub mod log;
pub mod manifest;
pub mod notify;
pub mod output;
pub mod paths;
pub mod project;
pub mod protocol;
pub mod reference;
pub mod shim;
pub mod store;
pub mod timefmt;
pub mod unlock;
pub mod vault;

/// The coding agent a process belongs to, known by the mark each agent
/// puts on the commands its shell tool runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agent {
    /// `CLAUDECODE`, on everything Claude Code starts: Bash tool commands,
    /// hooks and MCP servers.
    ClaudeCode,
    /// `CODEX_THREAD_ID`, on shell tool commands only.
    Codex,
    /// `OPENCODE`, on everything OpenCode starts.
    OpenCode,
    /// `GROK_AGENT=1`, on shell tool commands only. People also set
    /// `GROK_AGENT` to a profile name, which is no mark.
    Grok,
    /// `PI_CODING_AGENT`, on everything pi starts.
    Pi,
    /// `SESAM_AGENT`, set by an agent on a program it starts where its own
    /// mark does not reach (another terminal), or `AI_AGENT`, which other
    /// agents set.
    Other,
}

impl Agent {
    /// The agent of this process, if any.
    pub fn from_env() -> Option<Agent> {
        Agent::detect(|name| std::env::var_os(name))
    }

    /// The agent, given a way to look up environment variables.
    pub fn detect(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<Agent> {
        let set = |name: &str| var(name).is_some_and(|value| !value.is_empty());
        if set("CLAUDECODE") {
            Some(Agent::ClaudeCode)
        } else if set("CODEX_THREAD_ID") {
            Some(Agent::Codex)
        } else if set("OPENCODE") {
            Some(Agent::OpenCode)
        } else if var("GROK_AGENT").is_some_and(|value| value == "1") {
            Some(Agent::Grok)
        } else if set("PI_CODING_AGENT") {
            Some(Agent::Pi)
        } else if set("SESAM_AGENT") || set("AI_AGENT") {
            Some(Agent::Other)
        } else {
            None
        }
    }

    /// For the log and for messages.
    pub fn name(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "Claude Code",
            Agent::Codex => "Codex",
            Agent::OpenCode => "OpenCode",
            Agent::Grok => "Grok",
            Agent::Pi => "pi",
            Agent::Other => "agent",
        }
    }
}

/// Every environment variable by which an agent marks a process. A
/// process without any of them is the owner's.
pub const MARKS: [&str; 8] = [
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_SESSION",
    "CODEX_THREAD_ID",
    "OPENCODE",
    "GROK_AGENT",
    "PI_CODING_AGENT",
    "SESAM_AGENT",
    "AI_AGENT",
];

/// True when this process belongs to an agent session, so that the real
/// `op` must not be run.
pub fn in_agent_session() -> bool {
    Agent::from_env().is_some()
}

/// What `--version` names after "sesam ": the version and the commit the
/// program was built from, as in `0.2.0 (560649b)`, or `0.2.0 (560649b-dirty)`
/// for a build with uncommitted changes. A build from outside a git
/// checkout names the version alone. build.rs finds the commit.
pub fn version() -> String {
    match env!("SESAM_COMMIT") {
        "" => env!("CARGO_PKG_VERSION").to_owned(),
        commit => format!("{} ({commit})", env!("CARGO_PKG_VERSION")),
    }
}
