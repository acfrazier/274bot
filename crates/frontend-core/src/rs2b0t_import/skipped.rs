//! The items the import does not carry over.

/// One rs2b0t item the import does not carry over, and why.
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
        item: item.into(),
        reason: reason.into(),
    }
}
