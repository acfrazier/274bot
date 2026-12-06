//! Redaction: every string the importer shows, logs or keeps.

use std::borrow::Cow;

/// `text` as the importer may show, log or keep it: every registered
/// password ([`super::parse_profile_file`] registers the file's) replaced by
/// [`api::hostlog::REDACTED`]. Applied where each displayed string is
/// built, so every later copy is already clean. No copy when nothing
/// matches.
pub(crate) fn shown(text: String) -> String {
    let redacted = match api::hostlog::redact(&text) {
        Cow::Owned(clean) => Some(clean),
        Cow::Borrowed(_) => None,
    };
    redacted.unwrap_or(text)
}

/// One rs2b0t item the import does not carry over, and why. Both strings
/// are redacted when they are built: an item or reason can quote file
/// text, and a password can sit in any field.
#[derive(Debug, PartialEq, Eq)]
pub struct Skipped {
    pub(crate) item: String,
    pub(crate) reason: String,
}

impl Skipped {
    pub fn item(&self) -> &str {
        &self.item
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }
}

pub(crate) fn skipped(item: impl Into<String>, reason: impl Into<String>) -> Skipped {
    Skipped {
        item: shown(item.into()),
        reason: shown(reason.into()),
    }
}
