//! The `sesam` command: what the owner (and `sesam check`, an agent) runs.

use crate::daemon;
use crate::paths::Paths;
use std::ffi::OsString;
use std::path::PathBuf;

pub const USAGE: &str = "usage: sesam --version";

/// Run a `sesam` subcommand and return its exit code.
pub fn main(args: Vec<OsString>) -> i32 {
    match args.first().and_then(|a| a.to_str()) {
        Some("--version") | Some("-V") => {
            println!("sesam {}", env!("CARGO_PKG_VERSION"));
            0
        }
        // Not for people: `sesam unlock` starts the background process.
        Some("daemon") => daemon::detach_and_run(&daemon_paths(&args[1..])),
        _ => {
            eprintln!("{USAGE}");
            64
        }
    }
}

/// `--state-dir <dir> --config-dir <dir>`, falling back to the environment.
fn daemon_paths(args: &[OsString]) -> Paths {
    let mut paths = Paths::from_env();
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let Some(value) = args.next() else { break };
        match flag.to_str() {
            Some("--state-dir") => paths.state_dir = PathBuf::from(value),
            Some("--config-dir") => paths.config_dir = PathBuf::from(value),
            _ => {}
        }
    }
    paths
}
