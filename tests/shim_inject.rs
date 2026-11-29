//! `op inject` inside Claude Code: references in a template become values.

mod support;

use sesam::log;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};
use support::{run_with_stdin, stderr, stdout, Sandbox};

const TEMPLATE: &str = "token={{ op://Private/Cloudflare API/token }}\nuser=op://vlt1/itm2/username\nplain=yes\n";
const FILLED: &str = "token=tok-123\nuser=patrick\nplain=yes\n";

fn op_inject(sb: &Sandbox, dir: &Path, args: &[&str]) -> Command {
    let mut cmd = sb.op_inside();
    cmd.current_dir(dir).env("SESAM_REASON", "fill the config").arg("inject").args(args);
    cmd
}

fn inject(sb: &Sandbox, dir: &Path, args: &[&str], template: &[u8]) -> Output {
    run_with_stdin(op_inject(sb, dir, args), template)
}

#[test]
fn replaces_references_from_stdin_to_stdout() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");

    let out = inject(&sb, &project, &[], TEMPLATE.as_bytes());
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), FILLED);
}

#[test]
fn a_template_is_logged_once() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    let template = format!("{TEMPLATE}again={{{{ op://Private/Cloudflare API/token }}}}\n");

    let out = inject(&sb, &project, &[], template.as_bytes());
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));

    let logged: Vec<log::Event> = log::read(&sb.paths()).into_iter().filter(|e| e.event == "request").collect();
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(logged[0].kind.as_deref(), Some("inject"));
    assert_eq!(logged[0].outcome.as_deref(), Some("served"));
    assert_eq!(logged[0].reason.as_deref(), Some("fill the config"));
    assert_eq!(logged[0].references, ["op://Private/Cloudflare API/token", "op://vlt1/itm2/username"]);
}

#[test]
fn out_file_is_private_and_not_replaced_without_force() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    fs::write(project.join("config.tpl"), TEMPLATE).unwrap();
    let target = project.join("config.env");

    let first = inject(&sb, &project, &["-i", "config.tpl", "-o", "config.env"], b"");
    assert_eq!(first.status.code(), Some(0), "stderr: {}", stderr(&first));
    assert_eq!(stdout(&first), "");
    assert_eq!(fs::read_to_string(&target).unwrap(), FILLED);
    assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);

    fs::write(&target, "keep me").unwrap();
    let again = inject(&sb, &project, &["--in-file=config.tpl", "--out-file=config.env"], b"");
    assert_eq!(again.status.code(), Some(70));
    assert!(stderr(&again).contains("--force"), "{}", stderr(&again));
    assert_eq!(fs::read_to_string(&target).unwrap(), "keep me");

    let forced = inject(&sb, &project, &["-i", "config.tpl", "-o", "config.env", "--force"], b"");
    assert_eq!(forced.status.code(), Some(0));
    assert_eq!(fs::read_to_string(&target).unwrap(), FILLED);
}

#[test]
fn refusal_writes_nothing() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    let target = project.join("out.env");
    let template = b"a={{ op://Private/Cloudflare API/token }}\nb={{ op://Private/Cloudflare API/other }}\n";

    let out = inject(&sb, &project, &["-o", "out.env"], template);
    assert_eq!(out.status.code(), Some(77));
    assert!(stderr(&out).starts_with("sesam: not_approved: op://Private/Cloudflare API/other "));
    assert_eq!(stdout(&out), "");
    assert!(!target.exists());

    let mut no_reason = op_inject(&sb, &project, &[]);
    no_reason.env_remove("SESAM_REASON");
    let out = run_with_stdin(no_reason, TEMPLATE.as_bytes());
    assert_eq!(out.status.code(), Some(65));
    assert_eq!(stdout(&out), "");
}

#[test]
fn template_without_references_passes_through_unchanged() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");
    let template: &[u8] = b"no references here\n\xff\xfe {{ not one }} op:/almost\n";

    // Nothing is asked for, so no reason is needed either.
    let mut cmd = op_inject(&sb, &project, &[]);
    cmd.env_remove("SESAM_REASON");
    let out = run_with_stdin(cmd, template);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(out.stdout, template);
}

#[test]
fn forms_that_are_not_answered_are_refused() {
    let sb = Sandbox::new();
    let project = sb.loaded_project("bleep");

    for args in [&["--file-mode", "0644"][..], &["stray"], &["-i"]] {
        let out = inject(&sb, &project, args, TEMPLATE.as_bytes());
        assert_eq!(out.status.code(), Some(64), "args {args:?}: {}", stderr(&out));
    }
    let missing = inject(&sb, &project, &["-i", "nope.tpl"], b"");
    assert_eq!(missing.status.code(), Some(70));
    assert!(stderr(&missing).contains("nope.tpl"));
}
