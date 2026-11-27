//! Reading the approved entries through the real `op`. This is the only
//! code that runs the real `op`, and only `sesam unlock` calls it, in the
//! owner's own terminal.

use crate::reference::Reference;
use crate::vault::{Exact, Field, File, Item, ProjectSecrets, Secret};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;
use zeroize::Zeroizing;

/// What one project wants to have loaded.
pub struct Wanted {
    pub project_id: String,
    pub project_name: String,
    pub entries: Vec<Reference>,
}

/// An entry that could not be read. The others are still loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub project: String,
    pub entry: String,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct Fetched {
    pub projects: BTreeMap<String, ProjectSecrets>,
    pub problems: Vec<Problem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// 1Password did not let `op` in; nothing was read.
    NotAuthorized(String),
}

/// The parts of `op item get --format json` that are used. Everything is
/// optional except the ids, so an item of any category parses.
#[derive(Deserialize)]
struct RawItem {
    id: String,
    #[serde(default)]
    title: String,
    vault: RawVault,
    #[serde(default)]
    fields: Vec<RawField>,
    #[serde(default)]
    files: Vec<RawFile>,
}

#[derive(Deserialize)]
struct RawVault {
    id: String,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize, Default)]
struct RawSection {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    label: Option<String>,
}

#[derive(Deserialize)]
struct RawField {
    #[serde(default)]
    id: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    value: Option<serde_json::Value>,
    #[serde(default)]
    section: Option<RawSection>,
}

#[derive(Deserialize)]
struct RawFile {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    section: Option<RawSection>,
}

impl RawItem {
    /// Every field that has a value.
    fn fields(&self) -> Vec<Field> {
        let mut fields = Vec::new();
        for raw in &self.fields {
            let value = match &raw.value {
                None | Some(serde_json::Value::Null) => continue,
                Some(serde_json::Value::String(text)) => text.as_bytes().to_vec(),
                Some(other) => other.to_string().into_bytes(),
            };
            fields.push(Field {
                id: raw.id.clone(),
                label: raw.label.clone(),
                section_id: raw.section.as_ref().and_then(|section| section.id.clone()),
                section_label: raw.section.as_ref().and_then(|section| section.label.clone()),
                value: Secret::new(value),
            });
        }
        fields
    }

    /// The same item with nothing approved in it yet.
    fn empty(&self) -> Item {
        Item {
            id: self.id.clone(),
            title: self.title.clone(),
            vault_id: self.vault.id.clone(),
            vault_name: self.vault.name.clone(),
            whole: false,
            fields: Vec::new(),
            files: Vec::new(),
            exact: Vec::new(),
        }
    }
}

/// Runs `op` and remembers what it already read, so one item is read once
/// however many entries or projects use it.
struct Reader<'a> {
    op: &'a Path,
    items: HashMap<(String, String), Result<Rc<RawItem>, String>>,
    reads: HashMap<String, Result<Secret, String>>,
}

impl Reader<'_> {
    /// Run `op` with these arguments, which are names and references,
    /// never values. Its standard input stays the terminal, so 1Password
    /// sees the owner's own terminal session.
    fn run(&self, args: &[&str]) -> Result<Zeroizing<Vec<u8>>, String> {
        let output = Command::new(self.op)
            .args(args)
            .stdin(Stdio::inherit())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|error| format!("op could not be run: {error}"))?;
        if output.status.success() {
            return Ok(Zeroizing::new(output.stdout));
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first_line = stderr.lines().find(|line| !line.trim().is_empty()).unwrap_or("").trim();
        Err(if first_line.is_empty() {
            format!("op failed ({})", output.status)
        } else {
            first_line.chars().take(300).collect()
        })
    }

    fn item(&mut self, vault: &str, item: &str) -> Result<Rc<RawItem>, String> {
        let key = (vault.to_string(), item.to_string());
        if let Some(known) = self.items.get(&key) {
            return known.clone();
        }
        let read = self
            .run(&["item", "get", item, "--vault", vault, "--format", "json", "--reveal"])
            .and_then(|json| {
                serde_json::from_slice::<RawItem>(&json)
                    .map(Rc::new)
                    .map_err(|error| format!("op's answer for this item was not understood: {error}"))
            });
        self.items.insert(key, read.clone());
        read
    }

    /// The value of a reference, byte for byte.
    fn read(&mut self, reference: &str) -> Result<Secret, String> {
        if let Some(known) = self.reads.get(reference) {
            return known.clone();
        }
        let read = self.run(&["read", "--no-newline", reference]).map(|bytes| Secret::new(bytes.to_vec()));
        self.reads.insert(reference.to_string(), read.clone());
        read
    }
}

/// Read every wanted entry with `op`. The first call is made alone and only
/// asks for authorization; when it fails nothing else is run.
pub fn fetch(op: &Path, wanted: &[Wanted]) -> Result<Fetched, FetchError> {
    let mut fetched = Fetched::default();
    if wanted.iter().all(|project| project.entries.is_empty()) {
        return Ok(fetched);
    }
    let mut reader = Reader { op, items: HashMap::new(), reads: HashMap::new() };

    // This is where 1Password asks the owner, once. Nothing else has been
    // started yet, so there is exactly one dialog.
    reader.run(&["vault", "list", "--format", "json"]).map_err(FetchError::NotAuthorized)?;

    for project in wanted {
        let mut secrets = ProjectSecrets { name: project.project_name.clone(), items: Vec::new() };
        for entry in &project.entries {
            let mut problem = |message: String| {
                fetched.problems.push(Problem {
                    project: project.project_name.clone(),
                    entry: entry.raw.clone(),
                    message,
                });
            };
            let raw = match reader.item(&entry.vault, &entry.item) {
                Ok(raw) => raw,
                Err(message) => {
                    problem(message);
                    continue;
                }
            };
            // Two spellings of one item end up in the same place.
            let at = match secrets.items.iter().position(|item| item.id == raw.id && item.vault_id == raw.vault.id) {
                Some(at) => at,
                None => {
                    secrets.items.push(raw.empty());
                    secrets.items.len() - 1
                }
            };

            if entry.is_whole_item() {
                let fields = raw.fields();
                if fields.is_empty() && raw.files.is_empty() {
                    // An item with nothing in it, or an answer from op in a
                    // shape this program does not know. Either way the owner
                    // must hear it now, not an agent in the middle of the night.
                    problem("no field or file was found in op's answer for this item".to_string());
                    continue;
                }
                let item = &mut secrets.items[at];
                item.whole = true;
                item.fields = fields;
                item.files.clear();
                for file in &raw.files {
                    let section_id = file.section.as_ref().and_then(|section| section.id.clone());
                    let plain = format!("op://{}/{}/{}", raw.vault.id, raw.id, file.name);
                    // A file in a section is named with it; when op does not
                    // take that, try the file's name alone.
                    let read = match &section_id {
                        Some(section) => reader
                            .read(&format!("op://{}/{}/{section}/{}", raw.vault.id, raw.id, file.name))
                            .or_else(|first| reader.read(&plain).map_err(|_| first)),
                        None => reader.read(&plain),
                    };
                    match read {
                        Ok(content) => item.files.push(File {
                            id: file.id.clone(),
                            name: file.name.clone(),
                            section_id,
                            section_label: file.section.as_ref().and_then(|section| section.label.clone()),
                            content,
                        }),
                        Err(message) => problem(format!("its file {} could not be read: {message}", file.name)),
                    }
                }
                continue;
            }

            // One field: take it from the item when it is a plain field,
            // and otherwise (an attached file, a ?query) let op read it.
            let from_item = if entry.query.is_none() {
                let mut all = raw.empty();
                all.fields = raw.fields();
                all.find(&entry.segments()).cloned()
            } else {
                None
            };
            let value = match from_item {
                Some(value) => value,
                None => match reader.read(&entry.raw) {
                    Ok(value) => value,
                    Err(message) => {
                        problem(message);
                        continue;
                    }
                },
            };
            let item = &mut secrets.items[at];
            let key = entry.key();
            item.exact.retain(|known| known.key != key);
            item.exact.push(Exact { key, value });
        }
        // An item none of whose entries could be read holds nothing.
        secrets.items.retain(|item| item.whole || !item.exact.is_empty());
        fetched.projects.insert(project.project_id.clone(), secrets);
    }
    Ok(fetched)
}
