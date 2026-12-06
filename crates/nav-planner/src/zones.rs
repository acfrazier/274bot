//! Content-derived navigation exclusion zones, their shared spatial index,
//! and the per-search exemption/activation filter.
//!
//! The wire table stores geometry and stable identities; the 8×8 bucket index,
//! presence bitset, and decode-time Wilderness overlap facts are rebuilt once
//! when a pack is loaded and shared with the `NavWorld`.

pub mod curated;
mod diagnostics;
mod exempt;
mod filter;
mod index;
mod table;
mod validation;
mod zone;

pub use exempt::{TooMany, ZoneExempt};
pub use filter::{ZoneFilter, ZoneFilterOwned};
pub use table::{
    ThreatEnvelope, ZoneAt, ZoneGrid, ZoneIndexMetrics, ZoneTable, ZoneTableError, ZoneTableParts,
};
pub(crate) use validation::threat_word_count;
pub use zone::{Zone, ZoneClass, ZoneFootprint, ZoneGroup, ZoneKey, ZoneKind, ZoneKindFlags};

/// Sentinel for a zone which is not a member of a curated group.
pub const NO_GROUP: u16 = u16::MAX;
/// Sentinel for a zone represented by its complete bounding rectangle.
pub const NO_SHAPE: u16 = u16::MAX;
/// A single WalkTo may exempt at most this many named identities.
pub const MAX_ZONE_KEYS: usize = 8;
/// Frozen compat `avoidZones` catalog names, shared by script and host validation.
pub const AVOID_CATALOG_IDS: &[&str] = &["white-wolf-mountain", "draynor-jail-guards"];

const BLOCKED_DETAIL_PREFIX: &str = "blocked by danger zones: ";

const BUCKET_SIDE: i32 = 8;
const MAX_GRID_SIDE: u32 = 16_384;
