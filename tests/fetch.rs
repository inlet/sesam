//! Reading approved entries through `op`, here the stand-in.

mod support;

use sesam::fetch::{fetch, FetchError, Wanted};
use sesam::reference::Reference;
use std::fs;
use support::Sandbox;

const CLOUDFLARE: &str = r#"{
  "id": "itm1", "title": "Cloudflare API", "version": 2, "category": "API_CREDENTIAL",
  "vault": {"id": "vlt1", "name": "Private"},
  "fields": [
    {"id": "notesPlain", "type": "STRING", "purpose": "NOTES", "label": "notesPlain"},
    {"id": "credential", "type": "CONCEALED", "label": "token", "value": "tok-123",
     "reference": "op://Private/Cloudflare API/token"},
    {"id": "f-zone", "section": {"id": "sec1", "label": "Zone"}, "type": "STRING", "label": "id", "value": "zone-9"}
  ]
}"#;

const APP_STORE: &str = r#"{
  "id": "itm2", "title": "App Store Connect",
  "vault": {"id": "vlt1", "name": "Private"},
  "sections": [{"id": "sec1", "label": "API"}, {"id": "add more"}],
  "fields": [
    {"id": "username", "type": "STRING", "label": "username", "value": "patrick"},
    {"id": "f-kid", "section": {"id": "sec1", "label": "API"}, "type": "STRING", "label": "Key ID", "value": "KID42"},
    {"id": "f-empty", "section": {"id": "add more"}, "type": "STRING", "label": "unused"}
  ],
  "files": [
    {"id": "file1", "name": "AuthKey_ABC.p8", "size": 256, "content_path": "/v1/x"},
    {"id": "file2", "name": "notes.txt", "section": {"id": "sec1", "label": "API"}, "size": 3}
  ]
}"#;

const SSH: &str = r#"{
  "id": "itm3", "title": "Deploy key", "vault": {"id": "vlt1", "name": "Private"},
  "fields": [{"id": "private_key", "type": "SSHKEY", "label": "private key", "value": "PKCS8 FORM"}]
}"#;

fn every_byte() -> Vec<u8> {
    (0..=255u8).collect()
}

/// Put an item fixture where the stand-in finds it, under each spelling.
fn item(sb: &Sandbox, spellings: &[&str], json: &str) {
    fs::create_dir_all(sb.fake.join("items")).unwrap();
    for spelling in spellings {
        fs::write(sb.fake.join("items").join(format!("{spelling}.json")), json).unwrap();
    }
}

/// What `op read --no-newline <reference>` answers.
fn readable(sb: &Sandbox, reference: &str, content: &[u8]) {
    fs::create_dir_all(sb.fake.join("reads")).unwrap();
    let name: String = reference
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' })
        .collect();
    fs::write(sb.fake.join("reads").join(name), content).unwrap();
}

fn wanted(project: &str, entries: &[&str]) -> Wanted {
    Wanted {
        project_id: project.to_string(),
        project_name: format!("name-of-{project}"),
        entries: entries.iter().map(|e| Reference::parse_entry(e).unwrap()).collect(),
    }
}

fn value(fetched: &sesam::fetch::Fetched, project: &str, reference: &str) -> Option<Vec<u8>> {
    let secrets = fetched.projects.get(project)?;
    secrets.lookup(&Reference::parse(reference).unwrap()).ok().map(|s| s.bytes().to_vec())
}

fn op(sb: &Sandbox) -> std::path::PathBuf {
    sb.realbin.join("op")
}

#[test]
fn field_entry_becomes_an_exact_value() {
    let sb = Sandbox::new();
    item(&sb, &["Cloudflare API"], CLOUDFLARE);

    let fetched =
        fetch(&op(&sb), &[wanted("p1", &["op://Private/Cloudflare API/token", "op://Private/Cloudflare API/Zone/id"])])
            .unwrap();

    assert_eq!(fetched.problems, []);
    assert_eq!(fetched.projects["p1"].name, "name-of-p1");
    assert_eq!(value(&fetched, "p1", "op://Private/Cloudflare API/token"), Some(b"tok-123".to_vec()));
    // The item's id and its vault's id are known now, so that spelling works too.
    assert_eq!(value(&fetched, "p1", "op://vlt1/itm1/token"), Some(b"tok-123".to_vec()));
    assert_eq!(value(&fetched, "p1", "op://Private/Cloudflare API/Zone/id"), Some(b"zone-9".to_vec()));
    // Only what was asked for is kept.
    assert_eq!(value(&fetched, "p1", "op://Private/Cloudflare API/credential"), None);
    assert_eq!(fetched.projects["p1"].entry_count(), 2);
}

#[test]
fn whole_item_brings_all_fields_and_files() {
    let sb = Sandbox::new();
    item(&sb, &["App Store Connect"], APP_STORE);
    readable(&sb, "op://vlt1/itm2/AuthKey_ABC.p8", &every_byte());
    readable(&sb, "op://vlt1/itm2/sec1/notes.txt", b"abc");

    let fetched = fetch(&op(&sb), &[wanted("p1", &["op://Private/App Store Connect"])]).unwrap();

    assert_eq!(fetched.problems, []);
    assert_eq!(value(&fetched, "p1", "op://Private/App Store Connect/username"), Some(b"patrick".to_vec()));
    assert_eq!(value(&fetched, "p1", "op://Private/App Store Connect/API/Key ID"), Some(b"KID42".to_vec()));
    assert_eq!(value(&fetched, "p1", "op://vlt1/itm2/AuthKey_ABC.p8"), Some(every_byte()));
    assert_eq!(value(&fetched, "p1", "op://vlt1/itm2/API/notes.txt"), Some(b"abc".to_vec()));
    // A field without a value is not there.
    assert_eq!(value(&fetched, "p1", "op://vlt1/itm2/unused"), None);
    assert_eq!(fetched.projects["p1"].entry_count(), 1);
}

#[test]
fn one_item_get_per_item_however_many_entries() {
    let sb = Sandbox::new();
    item(&sb, &["Cloudflare API"], CLOUDFLARE);

    fetch(
        &op(&sb),
        &[
            wanted("p1", &["op://Private/Cloudflare API/token", "op://Private/Cloudflare API/Zone/id"]),
            wanted("p2", &["op://Private/Cloudflare API/token"]),
        ],
    )
    .unwrap();

    let calls = sb.stub_calls();
    assert_eq!(calls[0], "vault list --format json");
    assert_eq!(calls.iter().filter(|call| call.starts_with("item get")).count(), 1);
    assert_eq!(calls[1], "item get Cloudflare API --vault Private --format json --reveal");
}

#[test]
fn first_call_runs_alone_and_failure_stops_everything() {
    let sb = Sandbox::new();
    item(&sb, &["Cloudflare API"], CLOUDFLARE);
    fs::write(sb.fake.join("unauthorized"), "").unwrap();

    let result = fetch(&op(&sb), &[wanted("p1", &["op://Private/Cloudflare API/token"])]);

    match result {
        Err(FetchError::NotAuthorized(message)) => assert!(message.contains("authorization denied"), "{message}"),
        other => panic!("expected NotAuthorized, got {other:?}"),
    }
    assert_eq!(sb.stub_calls(), ["vault list --format json"]);
}

#[test]
fn a_missing_item_is_a_problem_and_the_rest_is_loaded() {
    let sb = Sandbox::new();
    item(&sb, &["Cloudflare API"], CLOUDFLARE);

    let fetched = fetch(
        &op(&sb),
        &[wanted(
            "p1",
            &["op://Private/Renamed/token", "op://Private/Cloudflare API/token", "op://Private/Cloudflare API/nope"],
        )],
    )
    .unwrap();

    assert_eq!(value(&fetched, "p1", "op://Private/Cloudflare API/token"), Some(b"tok-123".to_vec()));
    let entries: Vec<&str> = fetched.problems.iter().map(|p| p.entry.as_str()).collect();
    assert_eq!(entries, ["op://Private/Renamed/token", "op://Private/Cloudflare API/nope"]);
    assert!(fetched.problems.iter().all(|p| p.project == "name-of-p1" && !p.message.is_empty()));
}

#[test]
fn query_entry_is_read_as_written() {
    let sb = Sandbox::new();
    item(&sb, &["Deploy key"], SSH);
    let entry = "op://Private/Deploy key/private key?ssh-format=openssh";
    readable(&sb, entry, b"OPENSSH FORM\n");

    let fetched = fetch(&op(&sb), &[wanted("p1", &[entry])]).unwrap();

    assert!(sb.stub_calls().contains(&format!("read --no-newline {entry}")));
    assert_eq!(value(&fetched, "p1", entry), Some(b"OPENSSH FORM\n".to_vec()));
    assert_eq!(
        value(&fetched, "p1", "op://vlt1/itm3/private key?ssh-format=openssh"),
        Some(b"OPENSSH FORM\n".to_vec())
    );
    // The plain field was not asked for.
    assert_eq!(value(&fetched, "p1", "op://Private/Deploy key/private key"), None);
}

#[test]
fn same_item_in_two_projects_lands_in_both() {
    let sb = Sandbox::new();
    item(&sb, &["Cloudflare API", "itm1"], CLOUDFLARE);

    let fetched = fetch(
        &op(&sb),
        &[
            wanted("p1", &["op://Private/Cloudflare API/token"]),
            wanted("p2", &["op://vlt1/itm1/token", "op://vlt1/itm1"]),
        ],
    )
    .unwrap();

    assert_eq!(value(&fetched, "p1", "op://Private/Cloudflare API/token"), Some(b"tok-123".to_vec()));
    assert_eq!(value(&fetched, "p2", "op://Private/Cloudflare API/token"), Some(b"tok-123".to_vec()));
    // p2 also asked for the whole item, p1 did not.
    assert_eq!(value(&fetched, "p2", "op://vlt1/itm1/Zone/id"), Some(b"zone-9".to_vec()));
    assert_eq!(value(&fetched, "p1", "op://vlt1/itm1/Zone/id"), None);
    // Two spellings of one item in a project still make one item.
    assert_eq!(fetched.projects["p2"].items.len(), 1);
}

#[test]
fn a_field_entry_that_names_an_attached_file_is_read_as_written() {
    let sb = Sandbox::new();
    item(&sb, &["App Store Connect"], APP_STORE);
    let entry = "op://Private/App Store Connect/AuthKey_ABC.p8";
    readable(&sb, entry, b"-----BEGIN PRIVATE KEY-----\n");

    let fetched = fetch(&op(&sb), &[wanted("p1", &[entry])]).unwrap();

    assert_eq!(fetched.problems, []);
    assert_eq!(value(&fetched, "p1", entry), Some(b"-----BEGIN PRIVATE KEY-----\n".to_vec()));
    assert_eq!(value(&fetched, "p1", "op://Private/App Store Connect/username"), None);
}

#[test]
fn no_value_is_passed_as_an_argument() {
    let sb = Sandbox::new();
    item(&sb, &["Cloudflare API"], CLOUDFLARE);
    item(&sb, &["App Store Connect"], APP_STORE);
    readable(&sb, "op://vlt1/itm2/AuthKey_ABC.p8", b"key material");
    readable(&sb, "op://vlt1/itm2/sec1/notes.txt", b"abc");

    fetch(&op(&sb), &[wanted("p1", &["op://Private/Cloudflare API/token", "op://Private/App Store Connect"])]).unwrap();

    for call in sb.stub_calls() {
        for value in ["tok-123", "patrick", "KID42", "key material"] {
            assert!(!call.contains(value), "a value was passed to op: {call}");
        }
    }
}

#[test]
fn nothing_wanted_means_nothing_is_run() {
    let sb = Sandbox::new();
    let fetched = fetch(&op(&sb), &[]).unwrap();
    assert!(fetched.projects.is_empty());
    assert!(sb.stub_calls().is_empty());
}

#[test]
fn a_whole_item_that_yields_nothing_is_a_problem() {
    // If op's answer has another shape than expected, nothing is found in
    // it. That must be said, not loaded as an empty item.
    let sb = Sandbox::new();
    item(
        &sb,
        &["Odd"],
        r#"{"id": "itm9", "title": "Odd", "vault": {"id": "vlt1", "name": "Private"},
            "details": {"fields": [{"id": "x", "label": "token", "value": "tok-123"}]}}"#,
    );
    item(&sb, &["Cloudflare API"], CLOUDFLARE);

    let fetched = fetch(&op(&sb), &[wanted("p1", &["op://Private/Odd", "op://Private/Cloudflare API/token"])]).unwrap();

    assert_eq!(fetched.problems.len(), 1, "{:?}", fetched.problems);
    assert_eq!(fetched.problems[0].entry, "op://Private/Odd");
    assert!(fetched.problems[0].message.contains("no field"), "{}", fetched.problems[0].message);
    assert_eq!(fetched.projects["p1"].items.len(), 1);
    assert_eq!(value(&fetched, "p1", "op://Private/Cloudflare API/token"), Some(b"tok-123".to_vec()));
}

#[test]
fn a_file_is_read_without_its_section_when_that_fails() {
    let sb = Sandbox::new();
    item(&sb, &["App Store Connect"], APP_STORE);
    readable(&sb, "op://vlt1/itm2/AuthKey_ABC.p8", b"key");
    // Only the reference without the section works for this file.
    readable(&sb, "op://vlt1/itm2/notes.txt", b"abc");

    let fetched = fetch(&op(&sb), &[wanted("p1", &["op://Private/App Store Connect"])]).unwrap();

    assert_eq!(fetched.problems, []);
    assert_eq!(value(&fetched, "p1", "op://vlt1/itm2/API/notes.txt"), Some(b"abc".to_vec()));
}
