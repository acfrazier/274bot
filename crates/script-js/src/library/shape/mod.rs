//! Shape detection, import scans, fingerprints, and picker selection helpers.
//!
//! V8-free except `transpile_ts` (feature `load`).

mod api_version;
mod bounded;
mod fixtures;
mod ordering;
mod resolve;
mod scan;
mod sibling_graph;
mod specifiers;
mod transpile;
mod work;

pub(crate) use api_version::*;
pub use bounded::*;
pub use fixtures::*;
pub use resolve::*;
pub use scan::*;
pub use specifiers::*;
pub use transpile::*;
pub(crate) use work::*;

use std::fmt;

/// Existing source bound applied to operator-loaded script bodies.
pub(crate) const MAX_SOURCE_BYTES: u64 = 8 * 1024 * 1024;
/// A reload resolves a finite module graph and charges all raw source bytes
/// together, not merely each file independently.
pub(crate) const MAX_PREPARATION_SOURCE_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_PREPARATION_SIBLINGS: usize = 128;
pub(crate) const MAX_PREPARATION_RESULT_BYTES: usize = 16 * 1024 * 1024;

/// Which loader a JS source belongs to.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum LoadShape {
    /// Old rs2b0t `defineBot(...)` / manifest-flagged source.
    CompatDefineBot,
    /// Catalog shape: default-export `LoopingBot`/`TaskBot`/`TreeBot`
    /// subclass (TS, transpiled at Load and at isolate spawn).
    CompatClass,
    /// Not a recognized bot shape.
    Reject,
}

/// Named load diagnostic for an explicit `apiVersion` declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionDiag {
    Malformed(&'static str),
    Unsupported(u32),
}

impl VersionDiag {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Malformed(_) => "api-version-malformed",
            Self::Unsupported(_) => "api-version-unsupported",
        }
    }
}

impl fmt::Display for VersionDiag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(why) => write!(f, "api-version-malformed: {why}"),
            Self::Unsupported(n) => write!(f, "api-version-unsupported: {n}"),
        }
    }
}

/// WalkTo is reserved for internal host navigation when loading local files.
pub fn is_reserved(name: &str) -> bool {
    name == "WalkTo"
}

/// Why a loaded JavaScript card cannot Start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnloadReason {
    /// First import specifier that does not remap to a registered shim.
    UnsupportedImport(String),
}

impl UnloadReason {
    /// The unresolved import specifier.
    pub fn text(&self) -> &str {
        match self {
            Self::UnsupportedImport(text) => text,
        }
    }

    /// One user-facing line naming the unresolved import.
    pub fn line(&self) -> String {
        self.to_string()
    }

    pub(crate) fn failure_diagnostic(&self) -> String {
        format!("unloadable import: {}", self.text())
    }

    /// Heap bytes this reason retains.
    pub(crate) fn retained_bytes(&self) -> usize {
        match self {
            Self::UnsupportedImport(text) => text.capacity(),
        }
    }
}

impl std::fmt::Display for UnloadReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "failed import: {}", self.text())
    }
}
