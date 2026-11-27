//! The secrets as they are held in memory, and the rule that decides which
//! reference gets which value. Everything here lives only in the background
//! process and on the wire to it; none of it is ever written to disk.

use crate::reference::{same_name, Reference};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use zeroize::Zeroizing;

/// A secret value. Its memory is wiped when it is dropped, and it never
/// shows up in debug output.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<Vec<u8>>);

impl Secret {
    pub fn new(bytes: Vec<u8>) -> Secret {
        Secret(Zeroizing::new(bytes))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<secret>")
    }
}

/// On the wire a secret travels as base64, so any byte survives.
impl Serialize for Secret {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let encoded = Zeroizing::new(BASE64.encode(self.bytes()));
        serializer.serialize_str(&encoded)
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Secret, D::Error> {
        let encoded = Zeroizing::new(String::deserialize(deserializer)?);
        let bytes = BASE64.decode(encoded.as_bytes()).map_err(serde::de::Error::custom)?;
        Ok(Secret::new(bytes))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub id: String,
    pub label: String,
    pub section_id: Option<String>,
    pub section_label: Option<String>,
    pub value: Secret,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    pub id: String,
    pub name: String,
    pub section_id: Option<String>,
    pub section_label: Option<String>,
    pub content: Secret,
}

/// One approved field entry: `key` is `Reference::key()` of the entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exact {
    pub key: String,
    pub value: Secret,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub vault_id: String,
    pub vault_name: String,
    /// True when the whole item was approved: every field and file is served.
    pub whole: bool,
    pub fields: Vec<Field>,
    pub files: Vec<File>,
    pub exact: Vec<Exact>,
}

/// Everything one project may use.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSecrets {
    pub name: String,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Nothing approved covers this reference.
    NotApproved,
    /// The whole item is approved, but it has no such field or file.
    NotFound,
}

impl Item {
    fn in_vault(&self, vault: &str) -> bool {
        self.vault_id == vault || same_name(&self.vault_name, vault)
    }

    fn is_called(&self, item: &str) -> bool {
        self.id == item || same_name(&self.title, item)
    }

    /// Find a field or an attached file the way `op` reads a reference:
    /// `field` or `section/field`, each part by id or by name. Fields come
    /// before files, and without a section a part outside any section wins.
    pub(crate) fn find(&self, segments: &[&str]) -> Option<&Secret> {
        let (section, name) = match segments {
            [name] => (None, *name),
            [section, name] => (Some(*section), *name),
            _ => return None,
        };
        let in_section = |id: &Option<String>, label: &Option<String>| match section {
            Some(section) => {
                id.as_deref() == Some(section) || label.as_deref().is_some_and(|label| same_name(label, section))
            }
            None => true,
        };
        let unsectioned = |id: &Option<String>, label: &Option<String>| id.is_none() && label.is_none();

        let fields: Vec<&Field> = self
            .fields
            .iter()
            .filter(|field| field.id == name || same_name(&field.label, name))
            .filter(|field| in_section(&field.section_id, &field.section_label))
            .collect();
        let field = fields
            .iter()
            .find(|field| unsectioned(&field.section_id, &field.section_label))
            .or(fields.first());
        if let Some(field) = field {
            return Some(&field.value);
        }

        let files: Vec<&File> = self
            .files
            .iter()
            .filter(|file| file.id == name || same_name(&file.name, name))
            .filter(|file| in_section(&file.section_id, &file.section_label))
            .collect();
        files
            .iter()
            .find(|file| unsectioned(&file.section_id, &file.section_label))
            .or(files.first())
            .map(|file| &file.content)
    }
}

impl ProjectSecrets {
    /// The value for a reference, when an approved entry covers it.
    pub fn lookup(&self, reference: &Reference) -> Result<&Secret, Refusal> {
        let key = reference.key();
        let mut found_whole_item = false;
        for item in &self.items {
            if !item.in_vault(&reference.vault) || !item.is_called(&reference.item) {
                continue;
            }
            // A field entry covers exactly the key it names.
            if let Some(exact) = item.exact.iter().find(|exact| exact.key == key) {
                return Ok(&exact.value);
            }
            // A whole-item entry covers every field and file, but not a
            // ?query variant, which 1Password computes on request.
            if item.whole && reference.query.is_none() {
                found_whole_item = true;
                if let Some(value) = item.find(&reference.segments()) {
                    return Ok(value);
                }
            }
        }
        Err(if found_whole_item { Refusal::NotFound } else { Refusal::NotApproved })
    }

    /// An approved item by id or title, optionally within one vault.
    pub fn item_info(&self, item: &str, vault: Option<&str>) -> Option<&Item> {
        self.items
            .iter()
            .find(|candidate| candidate.is_called(item) && vault.is_none_or(|vault| candidate.in_vault(vault)))
    }

    /// How many approved entries this project has loaded: a whole item
    /// counts as one, every field entry as one.
    pub fn entry_count(&self) -> usize {
        self.items.iter().map(|item| usize::from(item.whole) + item.exact.len()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(text: &str) -> Secret {
        Secret::new(text.as_bytes().to_vec())
    }

    fn field(id: &str, label: &str, section: Option<(&str, &str)>, value: &str) -> Field {
        Field {
            id: id.to_string(),
            label: label.to_string(),
            section_id: section.map(|(id, _)| id.to_string()),
            section_label: section.map(|(_, label)| label.to_string()),
            value: secret(value),
        }
    }

    fn project() -> ProjectSecrets {
        ProjectSecrets {
            name: "bleep".to_string(),
            items: vec![
                Item {
                    id: "itm1".to_string(),
                    title: "Cloudflare API".to_string(),
                    vault_id: "vlt1".to_string(),
                    vault_name: "Private".to_string(),
                    whole: false,
                    fields: vec![],
                    files: vec![],
                    exact: vec![Exact { key: "token".to_string(), value: secret("tok-123") }],
                },
                Item {
                    id: "itm2".to_string(),
                    title: "App Store Connect".to_string(),
                    vault_id: "vlt1".to_string(),
                    vault_name: "Private".to_string(),
                    whole: true,
                    fields: vec![
                        field("f-notes-sec", "notes", Some(("sec1", "API")), "notes in a section"),
                        field("username", "username", None, "patrick"),
                        field("f-kid", "Key ID", Some(("sec1", "API")), "KID42"),
                        field("notesPlain", "notes", None, "plain notes"),
                    ],
                    files: vec![File {
                        id: "file1".to_string(),
                        name: "AuthKey_ABC.p8".to_string(),
                        section_id: None,
                        section_label: None,
                        content: secret("-----BEGIN PRIVATE KEY-----\nabc\n"),
                    }],
                    exact: vec![Exact {
                        key: "private key?ssh-format=openssh".to_string(),
                        value: secret("OPENSSH FORM"),
                    }],
                },
            ],
        }
    }

    fn look(reference: &str) -> Result<String, Refusal> {
        let p = project();
        let r = Reference::parse(reference).unwrap();
        p.lookup(&r).map(|s| String::from_utf8(s.bytes().to_vec()).unwrap())
    }

    #[test]
    fn vault_and_item_match_by_name_or_id_ignoring_case() {
        assert_eq!(look("op://Private/Cloudflare API/token"), Ok("tok-123".to_string()));
        assert_eq!(look("op://vlt1/itm1/token"), Ok("tok-123".to_string()));
        assert_eq!(look("op://private/cloudflare api/token"), Ok("tok-123".to_string()));
        assert_eq!(look("op://vlt1/Cloudflare API/token"), Ok("tok-123".to_string()));
    }

    #[test]
    fn field_entry_serves_only_that_key() {
        assert_eq!(look("op://Private/Cloudflare API/other"), Err(Refusal::NotApproved));
        assert_eq!(look("op://Private/Cloudflare API/token?ssh-format=openssh"), Err(Refusal::NotApproved));
        assert_eq!(look("op://Private/Cloudflare API/sec/token"), Err(Refusal::NotApproved));
    }

    #[test]
    fn whole_item_serves_fields_by_label_id_and_section() {
        assert_eq!(look("op://Private/App Store Connect/username"), Ok("patrick".to_string()));
        assert_eq!(look("op://Private/App Store Connect/f-kid"), Ok("KID42".to_string()));
        assert_eq!(look("op://Private/App Store Connect/key id"), Ok("KID42".to_string()));
        assert_eq!(look("op://Private/App Store Connect/API/Key ID"), Ok("KID42".to_string()));
        assert_eq!(look("op://Private/App Store Connect/sec1/f-kid"), Ok("KID42".to_string()));
        // Without a section, a field outside any section wins.
        assert_eq!(look("op://Private/App Store Connect/notes"), Ok("plain notes".to_string()));
        assert_eq!(look("op://Private/App Store Connect/API/notes"), Ok("notes in a section".to_string()));
    }

    #[test]
    fn whole_item_serves_attached_files_by_name() {
        assert_eq!(
            look("op://vlt1/itm2/AuthKey_ABC.p8"),
            Ok("-----BEGIN PRIVATE KEY-----\nabc\n".to_string())
        );
    }

    #[test]
    fn whole_item_does_not_cover_a_query() {
        assert_eq!(look("op://Private/App Store Connect/username?attribute=otp"), Err(Refusal::NotApproved));
        assert_eq!(
            look("op://Private/App Store Connect/private key?ssh-format=openssh"),
            Ok("OPENSSH FORM".to_string())
        );
    }

    #[test]
    fn missing_field_in_whole_item_is_not_found() {
        assert_eq!(look("op://Private/App Store Connect/nope"), Err(Refusal::NotFound));
        assert_eq!(look("op://Private/App Store Connect/API/nope"), Err(Refusal::NotFound));
    }

    #[test]
    fn unknown_item_is_not_approved() {
        assert_eq!(look("op://Private/Unknown/token"), Err(Refusal::NotApproved));
        assert_eq!(look("op://Other/Cloudflare API/token"), Err(Refusal::NotApproved));
    }

    #[test]
    fn item_info_finds_by_id_or_title_within_a_vault() {
        let p = project();
        assert_eq!(p.item_info("itm2", None).map(|i| i.title.as_str()), Some("App Store Connect"));
        assert_eq!(p.item_info("app store connect", Some("Private")).map(|i| i.id.as_str()), Some("itm2"));
        assert_eq!(p.item_info("itm2", Some("Work")), None);
        assert_eq!(p.item_info("nope", None), None);
        assert_eq!(p.entry_count(), 3);
    }

    #[test]
    fn secret_survives_serde_byte_for_byte() {
        let original = Secret::new(vec![0, 255, b'\n', b'a']);
        let json = serde_json::to_string(&original).unwrap();
        assert_eq!(json, "\"AP8KYQ==\"");
        let back: Secret = serde_json::from_str(&json).unwrap();
        assert_eq!(back.bytes(), [0, 255, b'\n', b'a']);
    }

    #[test]
    fn secret_debug_hides_the_value() {
        assert_eq!(format!("{:?}", Secret::new(b"hunter2".to_vec())), "<secret>");
        assert!(!format!("{:?}", project()).contains("tok-123"));
    }
}
