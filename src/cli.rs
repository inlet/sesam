//! The `sesam` command: what the owner (and `sesam check`, an agent) runs.

use std::ffi::OsString;

pub const USAGE: &str = "usage: sesam --version";

/// Run a `sesam` subcommand and return its exit code.
pub fn main(args: Vec<OsString>) -> i32 {
    match args.first().and_then(|a| a.to_str()) {
        Some("--version") | Some("-V") => {
            println!("sesam {}", env!("CARGO_PKG_VERSION"));
            0
        }
        _ => {
            eprintln!("{USAGE}");
            64
        }
    }
}
