//! Quest-start and rare-tree marker derivation for the client catalogue.

use crate::map::cache_revision::CatalogueLocDefinition as LocDefinition;
use crate::map::poi::{PoiKind, PoiRecord, SourceSpace};
use crate::map::producer::ClientMapInput;
use crate::map::MapError;
use api::game_data::{QuestIdentityRow, QuestStartRow};
#[expect(
    clippy::disallowed_types,
    reason = "read-only revision value for cache loading does not perform an action"
)]
use client::io::ClientRevision;
use client::map_cache::{LocPlacement, MapIndexEntry, MAP_SQUARE_SIZE};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QuestStartTargetKind {
    Npc,
    Loc,
}

#[derive(Debug, Clone)]
pub(super) struct QuestStartEntry {
    pub(super) display: String,
    pub(super) kind: QuestStartTargetKind,
    pub(super) id: i32,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct QuestStartPlacement {
    pub(super) id: i32,
    pub(super) x: i32,
    pub(super) z: i32,
    pub(super) plane: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MapMarkerKind {
    RareTrees,
    QuestStart,
}

#[derive(Debug, Clone, Default)]
pub(super) struct QuestStartCatalog {
    pub(super) entries: Vec<QuestStartEntry>,
    pub(super) npc_placements: Vec<QuestStartPlacement>,
}
/// World-map Key row for rare-tree groves (`WORLDMAP_KEY_NAMES[34]`). Marker
/// locs carry only this mapfunction; the per-placement tree name comes from a
/// nearby woodcutting loc placement already visited by the generator.
pub(super) const RARE_TREES_SYMBOL: u16 = 34;

/// World-map Key row for quest starts (`WORLDMAP_KEY_NAMES[6]`). The
/// content-derived relation is optional; unmatched markers remain generic.
const QUEST_STARTS_SYMBOL: u16 = 6;
const MAX_QUEST_START_MATCH_DIST2: f64 = 8.0 * 8.0;

/// Maximum centre distance (tiles) from a Rare-Trees marker to its tree.
/// Same-tile markers match at ~0-1; grove-centre markers within a few tiles.
/// Beyond this the marker stays an honest generic label.
const MAX_TREE_MATCH_DIST2: f64 = 8.0 * 8.0;

pub(super) fn quest_start_catalog(input: ClientMapInput<'_>) -> Option<QuestStartCatalog> {
    let revision = match input.revision {
        274 => ClientRevision::R274,
        289 => ClientRevision::R289,
        377 => ClientRevision::R377,
        _ => return None,
    };
    let data = api::game_data::for_revision(revision).ok()?;
    let starts = data.quest_starts()?;
    let identities = data.quest_identity()?;
    let entries = starts
        .rows
        .iter()
        .filter_map(|row| quest_start_entry(row, &identities.rows))
        .collect::<Vec<_>>();
    if entries.is_empty() {
        return None;
    }
    let npc_ids = entries
        .iter()
        .filter_map(|entry| (entry.kind == QuestStartTargetKind::Npc).then_some(entry.id))
        .collect::<HashSet<_>>();
    let npc_placements = quest_start_placements(&data, &npc_ids);
    Some(QuestStartCatalog {
        entries,
        npc_placements,
    })
}

fn quest_start_entry(
    row: &QuestStartRow,
    identities: &[QuestIdentityRow],
) -> Option<QuestStartEntry> {
    let display = quest_display_name(identities, &row.quest)?;
    let kind = match row.target.kind.as_str() {
        "npc" => QuestStartTargetKind::Npc,
        "loc" => QuestStartTargetKind::Loc,
        _ => return None,
    };
    Some(QuestStartEntry {
        display,
        kind,
        id: row.target.id,
    })
}

fn quest_display_name(identities: &[QuestIdentityRow], quest: &str) -> Option<String> {
    identities
        .iter()
        .find(|identity| identity.id == quest)
        .map(|identity| identity.display.clone())
}

fn quest_start_placements(
    data: &api::game_data::SelectedGameData,
    npc_ids: &HashSet<i32>,
) -> Vec<QuestStartPlacement> {
    data.npc_placements()
        .into_iter()
        .flat_map(|facts| facts.rows.iter())
        .filter(|placement| npc_ids.contains(&placement.npc_id))
        .map(|placement| QuestStartPlacement {
            id: placement.npc_id,
            x: placement.x,
            z: placement.z,
            plane: u8::try_from(placement.plane).unwrap_or(u8::MAX),
        })
        .collect()
}

fn quest_start_target_matches(
    quest: &QuestStartEntry,
    placement: QuestStartPlacement,
    marker_plane: u8,
    centre_x: f64,
    centre_z: f64,
) -> bool {
    quest.id == placement.id
        && placement.plane == marker_plane
        && nearby(placement.x, placement.z, centre_x, centre_z)
}

pub(super) fn nearby(x: i32, z: i32, centre_x: f64, centre_z: f64) -> bool {
    let dx = f64::from(x) + 0.5 - centre_x;
    let dz = f64::from(z) + 0.5 - centre_z;
    dx * dx + dz * dz <= MAX_QUEST_START_MATCH_DIST2
}

/// A placed tree the generator already visited: non-empty client-cache name
/// with a Chop-down operation. Content-derived (client cache ops), never a
/// handwritten id table.
pub(super) fn is_woodcut_tree(definition: &LocDefinition) -> bool {
    !definition.name.is_empty()
        && definition
            .operations
            .iter()
            .flatten()
            .any(|op| op.trim().eq_ignore_ascii_case("Chop down"))
}

pub(super) fn map_marker_kind(record: &PoiRecord) -> Option<MapMarkerKind> {
    if matches!(
        record.kind,
        PoiKind::MapSymbol {
            symbol: RARE_TREES_SYMBOL
        }
    ) && record.name.as_str() == "Rare Trees"
    {
        Some(MapMarkerKind::RareTrees)
    } else if matches!(
        record.kind,
        PoiKind::MapSymbol {
            symbol: QUEST_STARTS_SYMBOL
        }
    ) && record.name.as_str() == "Quest Start"
    {
        Some(MapMarkerKind::QuestStart)
    } else {
        None
    }
}

/// One rare-tree candidate evaluation: the running best plus everything the
/// placement geometry needs.
pub(super) struct RareTreeCandidate<'a> {
    pub best: Option<(f64, u32)>,
    pub marker: &'a PoiRecord,
    pub candidate: LocPlacement,
    pub map_entry: MapIndexEntry,
    pub link_below: bool,
    pub locs: &'a [LocDefinition],
}

pub(super) fn rare_tree_candidate(
    input: RareTreeCandidate<'_>,
) -> Result<Option<(f64, u32)>, MapError> {
    let definition = input
        .locs
        .get(input.candidate.id as usize)
        .ok_or(MapError::Invalid("location definition id"))?;
    if !is_woodcut_tree(definition) {
        return Ok(input.best);
    }
    let source = SourceSpace::ClientVisual {
        plane: input.candidate.plane,
        link_below: input.link_below,
    };
    let Some(plane) = source.game_plane()? else {
        return Ok(input.best);
    };
    if plane != input.marker.effective_plane {
        return Ok(input.best);
    }
    let footprint = definition.footprint(input.candidate.rotation)?;
    let world_x = i32::from(input.map_entry.square_x) * i32::from(MAP_SQUARE_SIZE)
        + i32::from(input.candidate.x);
    let world_z = i32::from(input.map_entry.square_z) * i32::from(MAP_SQUARE_SIZE)
        + i32::from(input.candidate.z);
    let tree_cx = f64::from(world_x) + f64::from(footprint.width) / 2.0;
    let tree_cz = f64::from(world_z) + f64::from(footprint.length) / 2.0;
    let dx = tree_cx - input.marker.display.x;
    let dz = tree_cz - input.marker.display.z;
    let dist2 = dx * dx + dz * dz;
    let better = dist2 <= MAX_TREE_MATCH_DIST2
        && input.best.is_none_or(|(best_dist2, _)| dist2 < best_dist2);
    Ok(if better {
        Some((dist2, input.candidate.id))
    } else {
        input.best
    })
}

/// Reject only squares outside every possible candidate centre and the
/// matching radius. Rare-tree footprints can span the full rotated u8 range.
pub(super) fn marker_may_match_square(
    marker: &PoiRecord,
    kind: MapMarkerKind,
    entry: MapIndexEntry,
) -> bool {
    let west = f64::from(entry.square_x) * f64::from(MAP_SQUARE_SIZE);
    let south = f64::from(entry.square_z) * f64::from(MAP_SQUARE_SIZE);
    let (centre_extent, radius) = match kind {
        MapMarkerKind::RareTrees => (f64::from(u8::MAX) / 2.0, MAX_TREE_MATCH_DIST2.sqrt()),
        MapMarkerKind::QuestStart => (0.5, MAX_QUEST_START_MATCH_DIST2.sqrt()),
    };
    let maximum = f64::from(MAP_SQUARE_SIZE) - 1.0 + centre_extent + radius;
    marker.display.x >= west - radius
        && marker.display.x <= west + maximum
        && marker.display.z >= south - radius
        && marker.display.z <= south + maximum
}

pub(super) fn quest_loc_candidate_matches(
    quest: &QuestStartEntry,
    marker: &PoiRecord,
    candidate: LocPlacement,
    map_entry: MapIndexEntry,
    link_below: bool,
) -> Result<bool, MapError> {
    let candidate_id =
        i32::try_from(candidate.id).map_err(|_| MapError::Invalid("quest-start location id"))?;
    if candidate_id != quest.id {
        return Ok(false);
    }
    let source = SourceSpace::ClientVisual {
        plane: candidate.plane,
        link_below,
    };
    let Some(plane) = source.game_plane()? else {
        return Ok(false);
    };
    let world_x =
        i32::from(map_entry.square_x) * i32::from(MAP_SQUARE_SIZE) + i32::from(candidate.x);
    let world_z =
        i32::from(map_entry.square_z) * i32::from(MAP_SQUARE_SIZE) + i32::from(candidate.z);
    Ok(quest_start_target_matches(
        quest,
        QuestStartPlacement {
            id: candidate_id,
            x: world_x,
            z: world_z,
            plane,
        },
        marker.effective_plane,
        marker.display.x,
        marker.display.z,
    ))
}
