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

use api::snapshot::WorldTile;

use crate::router::AvoidRect;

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

/// How a declarative catalog-avoid rule turns its baked group into avoid rectangles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogAvoidGeometry {
    GroupRect,
    MemberRects,
}

/// Declarative catalog-avoid rule: geometry selection and route/player eligibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatalogAvoidRule {
    pub id: &'static str,
    pub geometry: CatalogAvoidGeometry,
    pub skip_if_endpoint_inside: bool,
    pub skip_above_combat_level: Option<i32>,
}

/// Why a declarative catalog-avoid lookup could not be resolved against a pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CatalogAvoidError {
    #[error("unknown catalog avoid zone")]
    UnknownId,
    #[error("catalog avoid zone has no baked group geometry")]
    MissingGroupGeometry,
}

/// Declarative compat `avoidZones` catalog rules, shared across planner and host.
pub const AVOID_CATALOG_RULES: &[CatalogAvoidRule] = &[
    CatalogAvoidRule {
        id: "white-wolf-mountain",
        geometry: CatalogAvoidGeometry::GroupRect,
        skip_if_endpoint_inside: false,
        skip_above_combat_level: None,
    },
    CatalogAvoidRule {
        id: "draynor-jail-guards",
        geometry: CatalogAvoidGeometry::MemberRects,
        skip_if_endpoint_inside: true,
        skip_above_combat_level: Some(50),
    },
];

/// Frozen compat `avoidZones` catalog names, shared by script and host validation.
pub const AVOID_CATALOG_IDS: &[&str] = &[AVOID_CATALOG_RULES[0].id, AVOID_CATALOG_RULES[1].id];

/// Look up the declarative catalog-avoid rule for `id`, if it is a known catalog id.
pub fn catalog_avoid_rule(id: &str) -> Option<CatalogAvoidRule> {
    AVOID_CATALOG_RULES
        .iter()
        .copied()
        .find(|rule| rule.id == id)
}

fn zone_member_rect(table: &ZoneTable, member: u16) -> AvoidRect {
    let zone = &table.zones()[usize::from(member)];
    AvoidRect {
        min_x: zone.min_x,
        max_x: zone.max_x,
        min_z: zone.min_z,
        max_z: zone.max_z,
        level: Some(i32::from(zone.level)),
    }
}

impl ZoneTable {
    /// Resolve a declarative catalog-avoid rule against this table's baked
    /// group geometry and append any active rectangles to `out`.
    pub fn push_catalog_avoid(
        &self,
        id: &str,
        from: WorldTile,
        to: WorldTile,
        combat_level: Option<i32>,
        out: &mut Vec<AvoidRect>,
    ) -> Result<(), CatalogAvoidError> {
        let rule = catalog_avoid_rule(id).ok_or(CatalogAvoidError::UnknownId)?;
        let group = self
            .resolve(rule.id)
            .and_then(|key| match key {
                ZoneKey::Group(index) => self.groups().get(usize::from(index)),
                ZoneKey::Zone(_) => None,
            })
            .ok_or(CatalogAvoidError::MissingGroupGeometry)?;

        if let (Some(max_level), Some(level)) = (rule.skip_above_combat_level, combat_level) {
            if level > max_level {
                return Ok(());
            }
        }

        match rule.geometry {
            CatalogAvoidGeometry::GroupRect => {
                out.push(group.rect);
            }
            CatalogAvoidGeometry::MemberRects => {
                if rule.skip_if_endpoint_inside {
                    for &member in &group.members {
                        let rect = zone_member_rect(self, member);
                        if rect.contains(from) || rect.contains(to) {
                            return Ok(());
                        }
                    }
                }
                for &member in &group.members {
                    out.push(zone_member_rect(self, member));
                }
            }
        }
        Ok(())
    }
}

const BLOCKED_DETAIL_PREFIX: &str = "blocked by danger zones: ";

const BUCKET_SIDE: i32 = 8;
const MAX_GRID_SIDE: u32 = 16_384;
