use std::ffi::OsString;
use std::path::Path;
use std::process::exit;

fn main() {
    let mut args: Vec<OsString> = std::env::args_os().collect();
    let called_as_op = args
        .first()
        .and_then(|name| Path::new(name).file_name())
        .is_some_and(|name| name == "op");
    if !args.is_empty() {
        args.remove(0);
    }

    if called_as_op {
        // The owner's own `op`: hand over before anything else can go wrong.
        if !sesam::inside_claude_code() {
            sesam::handover::hand_over(args);
        }
        // Inside Claude Code the real `op` is never run. The commands sesam
        // answers itself arrive in a later step.
        eprintln!("sesam: unsupported");
        exit(64);
    }

    exit(sesam::cli::main(args));
}
