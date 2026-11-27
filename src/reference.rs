//! 1Password secret references (`op://vault/item/field`) as scripts pass
//! them, and manifest entries, which may also name a whole item.

use std::fmt;

/// A parsed secret reference or manifest entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    /// The reference as written, without surrounding space.
    pub raw: String,
    pub vault: String,
    pub item: String,
    /// `field` or `section/field` as written; `None` for a whole item.
    pub rest: Option<String>,
    /// What follows `?`, when present.
    pub query: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefError {
    NotAReference,
    MissingItem,
    MissingField,
    TooManySegments,
    OneTimePassword,
    WholeItemWithQuery,
    ControlCharacter,
}

impl fmt::Display for RefError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RefError::NotAReference => "not a secret reference (it must start with op://)",
            RefError::MissingItem => "the vault or the item is missing",
            RefError::MissingField => "the field is missing",
            RefError::TooManySegments => "too many parts (at most vault/item/section/field)",
            RefError::OneTimePassword => "one-time passwords cannot be kept",
            RefError::WholeItemWithQuery => "a whole-item entry cannot have a ?query",
            RefError::ControlCharacter => "it contains a control character",
        })
    }
}

impl Reference {
    /// Parse a reference a script may pass: it must name a field or a file.
    pub fn parse(s: &str) -> Result<Reference, RefError> {
        let reference = Self::parse_any(s)?;
        if reference.rest.is_none() {
            return Err(RefError::MissingField);
        }
        Ok(reference)
    }

    /// Parse a manifest entry: a field, a file, or a whole item.
    pub fn parse_entry(s: &str) -> Result<Reference, RefError> {
        let entry = Self::parse_any(s)?;
        if let Some(query) = &entry.query {
            if entry.rest.is_none() {
                return Err(RefError::WholeItemWithQuery);
            }
            if asks_for_one_time_password(query) {
                return Err(RefError::OneTimePassword);
            }
        }
        Ok(entry)
    }

    fn parse_any(s: &str) -> Result<Reference, RefError> {
        let raw = s.trim();
        let Some(body) = raw.strip_prefix("op://") else {
            return Err(RefError::NotAReference);
        };
        // No vault, item or field has one, and in a manifest entry it could
        // rewrite the line the owner reads before approving.
        if raw.chars().any(char::is_control) {
            return Err(RefError::ControlCharacter);
        }
        let (path, query) = match body.split_once('?') {
            Some((path, query)) => (path, Some(query.to_string())),
            None => (body, None),
        };
        let parts: Vec<&str> = path.split('/').collect();
        if parts.len() < 2 || parts[0].is_empty() || parts[1].is_empty() {
            return Err(RefError::MissingItem);
        }
        if parts.len() > 4 {
            return Err(RefError::TooManySegments);
        }
        if parts[2..].iter().any(|part| part.is_empty()) {
            return Err(RefError::MissingField);
        }
        let rest = if parts.len() > 2 { Some(parts[2..].join("/")) } else { None };
        Ok(Reference {
            raw: raw.to_string(),
            vault: parts[0].to_string(),
            item: parts[1].to_string(),
            rest,
            query,
        })
    }

    pub fn is_whole_item(&self) -> bool {
        self.rest.is_none()
    }

    /// The parts after the item: `[field]` or `[section, field]`.
    pub fn segments(&self) -> Vec<&str> {
        match &self.rest {
            Some(rest) => rest.split('/').collect(),
            None => Vec::new(),
        }
    }

    /// What identifies the secret within its item: the part after the item,
    /// plus `?query` when present.
    pub fn key(&self) -> String {
        let mut key = self.rest.clone().unwrap_or_default();
        if let Some(query) = &self.query {
            key.push('?');
            key.push_str(query);
        }
        key
    }
}

fn asks_for_one_time_password(query: &str) -> bool {
    query.split('&').any(|pair| {
        let pair = pair.to_ascii_lowercase();
        pair == "attribute=otp" || pair == "attr=otp"
    })
}

/// Names of vaults, items, sections and fields match regardless of ASCII case.
pub fn same_name(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_field_reference() {
        let r = Reference::parse("op://Private/Cloudflare API/token").unwrap();
        assert_eq!(
            (r.vault.as_str(), r.item.as_str(), r.rest.as_deref()),
            ("Private", "Cloudflare API", Some("token"))
        );
        assert_eq!(r.query, None);
        assert_eq!(r.key(), "token");
    }

    #[test]
    fn parses_section_and_query() {
        let r = Reference::parse("op://v/i/sec/private key?ssh-format=openssh").unwrap();
        assert_eq!(r.segments(), ["sec", "private key"]);
        assert_eq!(r.key(), "sec/private key?ssh-format=openssh");
    }

    #[test]
    fn whole_item_only_as_entry() {
        assert!(Reference::parse_entry("op://Private/abc123").unwrap().is_whole_item());
        assert!(matches!(Reference::parse("op://Private/abc123"), Err(RefError::MissingField)));
    }

    #[test]
    fn rejects_what_cannot_be_served() {
        assert!(matches!(Reference::parse_entry("op://v/i/f?attribute=otp"), Err(RefError::OneTimePassword)));
        assert!(matches!(Reference::parse_entry("op://v/i/f?attr=otp"), Err(RefError::OneTimePassword)));
        assert!(matches!(Reference::parse_entry("op://v/i?x=y"), Err(RefError::WholeItemWithQuery)));
        assert!(matches!(Reference::parse("op://v/i/a/b/c"), Err(RefError::TooManySegments)));
        assert!(matches!(Reference::parse("https://x"), Err(RefError::NotAReference)));
        assert!(matches!(Reference::parse("op://v"), Err(RefError::MissingItem)));
        assert!(matches!(Reference::parse("op://v//f"), Err(RefError::MissingItem)));
        assert!(matches!(Reference::parse("op://v/i/"), Err(RefError::MissingField)));
    }

    #[test]
    fn surrounding_space_is_ignored() {
        assert_eq!(Reference::parse(" op://v/i/f \n").unwrap().raw, "op://v/i/f");
    }

    #[test]
    fn names_match_ignoring_ascii_case() {
        assert!(same_name("Private", "private"));
        assert!(!same_name("Private", "Privat"));
    }
}
