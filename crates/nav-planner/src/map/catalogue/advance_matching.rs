//! Matching and finalization phases of the catalogue cursor state machine.

use super::quest::{
    map_marker_kind, marker_may_match_square, nearby, quest_loc_candidate_matches,
    rare_tree_candidate, MapMarkerKind, QuestStartCatalog, QuestStartEntry, QuestStartPlacement,
    QuestStartTargetKind, RareTreeCandidate,
};
use super::{CatalogueAction, CatalogueCursor, CataloguePhase, MapMarkerMatch, RetainedCandidate};
use crate::map::{MapError, Text};
use client_adapter::map_cache::MapIndexEntry;
use std::collections::BTreeSet;

pub(super) fn advance_matching_group(
    cursor: &mut CatalogueCursor,
    phase: CataloguePhase,
) -> Result<CatalogueAction, MapError> {
    match phase {
        CataloguePhase::MatchInit { record } => advance_match_init(cursor, record),
        CataloguePhase::MatchLand => advance_match_land(cursor),
        CataloguePhase::MatchLocs => advance_match_locs(cursor),
        CataloguePhase::MatchPlacements => advance_match_placements(cursor),
        CataloguePhase::FinalizeMatches {
            marker,
            entry,
            target,
            names,
        } => advance_finalize_matches(cursor, marker, entry, target, names),
        _ => Err(MapError::Invalid("catalogue phase")),
    }
}

fn advance_match_init(
    cursor: &mut CatalogueCursor,
    record: usize,
) -> Result<CatalogueAction, MapError> {
    if record < cursor.records.len() {
        register_marker(cursor, record);
        cursor.phase = CataloguePhase::MatchInit { record: record + 1 };
        return Ok(CatalogueAction::Unit);
    }
    init_quest_matching(cursor)?;
    cursor.phase = if cursor.needs_map_match {
        CataloguePhase::MatchLand
    } else {
        CataloguePhase::FinalizeMatches {
            marker: 0,
            entry: 0,
            target: 0,
            names: BTreeSet::new(),
        }
    };
    Ok(CatalogueAction::Unit)
}

fn register_marker(cursor: &mut CatalogueCursor, record: usize) {
    let Some(kind) = map_marker_kind(&cursor.records[record]) else {
        return;
    };
    let needs_map_match = match kind {
        MapMarkerKind::RareTrees => true,
        MapMarkerKind::QuestStart => cursor
            .quest_starts
            .as_ref()
            .is_some_and(has_loc_quest_entry),
    };
    cursor.needs_map_match |= needs_map_match;
    cursor.marker_matches.push(MapMarkerMatch {
        record,
        kind,
        rare_tree_best: None,
    });
}

fn has_loc_quest_entry(catalog: &QuestStartCatalog) -> bool {
    catalog
        .entries
        .iter()
        .any(|entry| entry.kind == QuestStartTargetKind::Loc)
}

fn init_quest_matching(cursor: &mut CatalogueCursor) -> Result<(), MapError> {
    cursor.quest_start_entries = cursor
        .quest_starts
        .as_ref()
        .map_or(0, |catalog| catalog.entries.len());
    cursor.matching_quest_entry = 0;
    cursor.matching_quest_target_end = 0;
    let match_count = cursor
        .marker_matches
        .len()
        .checked_mul(cursor.quest_start_entries)
        .ok_or(MapError::Limit("quest-start match count"))?;
    cursor.quest_loc_matches.resize(match_count, 0);
    Ok(())
}

fn advance_match_land(cursor: &mut CatalogueCursor) -> Result<CatalogueAction, MapError> {
    let reader = cursor
        .reader
        .as_mut()
        .ok_or(MapError::Invalid("missing cache reader"))?;
    let Some(entry) = reader.entries.get(cursor.matching_square).copied() else {
        cursor.phase = CataloguePhase::FinalizeMatches {
            marker: 0,
            entry: 0,
            target: 0,
            names: BTreeSet::new(),
        };
        return Ok(CatalogueAction::Transition);
    };
    if cursor.retained_candidates.is_some() {
        reset_matching_cursor(cursor);
        cursor.phase = CataloguePhase::MatchPlacements;
        return Ok(CatalogueAction::Transition);
    }
    cursor.land = Some(reader.read_land(entry)?);
    cursor.phase = CataloguePhase::MatchLocs;
    Ok(CatalogueAction::Unit)
}

fn advance_match_locs(cursor: &mut CatalogueCursor) -> Result<CatalogueAction, MapError> {
    let entry = cursor
        .reader
        .as_ref()
        .and_then(|reader| reader.entries.get(cursor.matching_square).copied())
        .ok_or(MapError::Invalid("missing catalogue map square"))?;
    let reader = cursor
        .reader
        .as_mut()
        .ok_or(MapError::Invalid("missing cache reader"))?;
    cursor.placements = reader.read_locs(entry)?;
    reset_matching_cursor(cursor);
    cursor.phase = CataloguePhase::MatchPlacements;
    Ok(CatalogueAction::Unit)
}

fn reset_matching_cursor(cursor: &mut CatalogueCursor) {
    cursor.matching_placement = 0;
    cursor.matching_marker = 0;
    cursor.matching_quest_entry = 0;
    cursor.matching_quest_target_end = 0;
}

fn advance_match_placements(cursor: &mut CatalogueCursor) -> Result<CatalogueAction, MapError> {
    let retained_start = retained_square_start(cursor);
    let placement_count = matching_placement_count(cursor, retained_start);
    if cursor.matching_marker >= cursor.marker_matches.len() || placement_count == 0 {
        advance_next_matching_square(cursor);
        return Ok(CatalogueAction::Transition);
    }
    if cursor.matching_placement >= placement_count {
        cursor.matching_marker += 1;
        cursor.matching_placement = 0;
        cursor.matching_quest_entry = 0;
        cursor.matching_quest_target_end = 0;
        cursor.phase = CataloguePhase::MatchPlacements;
        return Ok(CatalogueAction::Transition);
    }
    let marker_match = cursor.marker_matches[cursor.matching_marker];
    let entry = cursor
        .reader
        .as_ref()
        .and_then(|reader| reader.entries.get(cursor.matching_square).copied())
        .ok_or(MapError::Invalid("missing catalogue map square"))?;
    if cursor.matching_placement == 0 {
        let marker = cursor
            .records
            .get(marker_match.record)
            .ok_or(MapError::Invalid("missing map marker"))?;
        if !marker_may_match_square(marker, marker_match.kind, entry) {
            cursor.matching_marker += 1;
            cursor.phase = CataloguePhase::MatchPlacements;
            return Ok(CatalogueAction::Unit);
        }
    }
    let candidate = match_candidate(cursor, retained_start)?;
    match marker_match.kind {
        MapMarkerKind::RareTrees => {
            match_rare_tree(cursor, candidate, entry)?;
            Ok(CatalogueAction::Unit)
        }
        MapMarkerKind::QuestStart => match_quest_placement(cursor, candidate, entry, marker_match),
    }
}

fn retained_square_start(cursor: &CatalogueCursor) -> usize {
    if cursor.matching_square == 0 {
        return 0;
    }
    cursor
        .retained_square_ends
        .get(cursor.matching_square - 1)
        .copied()
        .unwrap_or(0)
}

fn matching_placement_count(cursor: &CatalogueCursor, retained_start: usize) -> usize {
    if cursor.retained_candidates.is_some() {
        cursor.retained_square_ends[cursor.matching_square] - retained_start
    } else {
        cursor.placements.len()
    }
}

fn advance_next_matching_square(cursor: &mut CatalogueCursor) {
    cursor.matching_squares_completed = cursor.matching_squares_completed.saturating_add(1);
    cursor.matching_square += 1;
    reset_matching_cursor(cursor);
    cursor.land = None;
    cursor.placements.clear();
    cursor.phase = CataloguePhase::MatchLand;
}

/// Each marker still visits squares and placements in source
/// order, so an equal-distance tree keeps the original winner.
fn match_candidate(
    cursor: &mut CatalogueCursor,
    retained_start: usize,
) -> Result<RetainedCandidate, MapError> {
    if let Some(candidates) = &cursor.retained_candidates {
        return Ok(candidates[retained_start + cursor.matching_placement]);
    }
    let placement = cursor.placements[cursor.matching_placement];
    let land = cursor
        .land
        .as_ref()
        .ok_or(MapError::Invalid("missing catalogue land square"))?;
    Ok(RetainedCandidate {
        placement,
        link_below: land.link_below(placement.x, placement.z),
    })
}

fn match_rare_tree(
    cursor: &mut CatalogueCursor,
    candidate: RetainedCandidate,
    entry: MapIndexEntry,
) -> Result<(), MapError> {
    let marker = cursor
        .records
        .get(cursor.marker_matches[cursor.matching_marker].record)
        .ok_or(MapError::Invalid("missing rare-tree marker"))?;
    let best = cursor.marker_matches[cursor.matching_marker].rare_tree_best;
    cursor.marker_matches[cursor.matching_marker].rare_tree_best =
        rare_tree_candidate(RareTreeCandidate {
            best,
            marker,
            candidate: candidate.placement,
            map_entry: entry,
            link_below: candidate.link_below,
            locs: &cursor.locs,
        })?;
    cursor.matching_placement += 1;
    cursor.phase = CataloguePhase::MatchPlacements;
    Ok(())
}

fn match_quest_placement(
    cursor: &mut CatalogueCursor,
    candidate: RetainedCandidate,
    entry: MapIndexEntry,
    marker_match: MapMarkerMatch,
) -> Result<CatalogueAction, MapError> {
    let target_id = i32::try_from(candidate.placement.id)
        .map_err(|_| MapError::Invalid("quest-start location id"))?;
    if cursor.matching_quest_target_end == 0 && !open_quest_target_range(cursor, target_id) {
        skip_quest_placement(cursor);
        return Ok(CatalogueAction::Unit);
    }
    if cursor.matching_quest_entry >= cursor.matching_quest_target_end {
        cursor.matching_placement += 1;
        cursor.matching_quest_entry = 0;
        cursor.matching_quest_target_end = 0;
        cursor.phase = CataloguePhase::MatchPlacements;
        return Ok(CatalogueAction::Transition);
    }
    let entry_index = cursor.quest_loc_targets[cursor.matching_quest_entry].1;
    cursor.matching_quest_entry += 1;
    let match_index = cursor.matching_marker * cursor.quest_start_entries + entry_index;
    if cursor.quest_loc_matches[match_index] == 0 {
        record_quest_loc_match(cursor, entry_index, candidate, entry, marker_match)?;
    }
    cursor.phase = CataloguePhase::MatchPlacements;
    Ok(CatalogueAction::Unit)
}

fn open_quest_target_range(cursor: &mut CatalogueCursor, target_id: i32) -> bool {
    let start = cursor
        .quest_loc_targets
        .partition_point(|(id, _)| *id < target_id);
    let end = cursor
        .quest_loc_targets
        .partition_point(|(id, _)| *id <= target_id);
    if start == end {
        return false;
    }
    cursor.matching_quest_entry = start;
    cursor.matching_quest_target_end = end;
    true
}

fn skip_quest_placement(cursor: &mut CatalogueCursor) {
    cursor.matching_placement += 1;
    cursor.matching_quest_entry = 0;
    cursor.matching_quest_target_end = 0;
    cursor.phase = CataloguePhase::MatchPlacements;
}

fn record_quest_loc_match(
    cursor: &mut CatalogueCursor,
    entry_index: usize,
    candidate: RetainedCandidate,
    entry: MapIndexEntry,
    marker_match: MapMarkerMatch,
) -> Result<(), MapError> {
    let quest = cursor
        .quest_starts
        .as_ref()
        .and_then(|catalog| catalog.entries.get(entry_index))
        .ok_or(MapError::Invalid("missing quest-start entry"))?;
    let marker = cursor
        .records
        .get(marker_match.record)
        .ok_or(MapError::Invalid("missing quest-start marker"))?;
    if quest_loc_candidate_matches(
        quest,
        marker,
        candidate.placement,
        entry,
        candidate.link_below,
    )? {
        let match_index = cursor.matching_marker * cursor.quest_start_entries + entry_index;
        cursor.quest_loc_matches[match_index] = 1;
    }
    Ok(())
}

fn advance_finalize_matches(
    cursor: &mut CatalogueCursor,
    marker: usize,
    entry: usize,
    target: usize,
    names: BTreeSet<String>,
) -> Result<CatalogueAction, MapError> {
    if marker >= cursor.marker_matches.len() {
        cursor.phase = CataloguePhase::SortRecords;
        return Ok(CatalogueAction::Transition);
    }
    let marker_match = cursor.marker_matches[marker];
    match marker_match.kind {
        MapMarkerKind::RareTrees => {
            finalize_rare_tree(cursor, marker, marker_match);
            Ok(CatalogueAction::Unit)
        }
        MapMarkerKind::QuestStart => finalize_quest_start(
            cursor,
            FinalizePosition {
                marker,
                entry,
                target,
            },
            names,
            marker_match,
        ),
    }
}

fn finalize_rare_tree(cursor: &mut CatalogueCursor, marker: usize, marker_match: MapMarkerMatch) {
    let Some((_, tree_id)) = marker_match.rare_tree_best else {
        cursor.unknown_mapfunctions = cursor.unknown_mapfunctions.saturating_add(1);
        cursor.phase = CataloguePhase::FinalizeMatches {
            marker: marker + 1,
            entry: 0,
            target: 0,
            names: BTreeSet::new(),
        };
        return;
    };
    let Some(tree_def) = cursor.locs.get(tree_id as usize) else {
        cursor.unknown_mapfunctions = cursor.unknown_mapfunctions.saturating_add(1);
        cursor.phase = CataloguePhase::FinalizeMatches {
            marker: marker + 1,
            entry: 0,
            target: 0,
            names: BTreeSet::new(),
        };
        return;
    };
    match Text::new(&tree_def.name) {
        Ok(name) => cursor.records[marker_match.record].name = name,
        Err(_) => {
            cursor.unknown_mapfunctions = cursor.unknown_mapfunctions.saturating_add(1);
        }
    }
    cursor.phase = CataloguePhase::FinalizeMatches {
        marker: marker + 1,
        entry: 0,
        target: 0,
        names: BTreeSet::new(),
    };
}

struct FinalizePosition {
    marker: usize,
    entry: usize,
    target: usize,
}

fn finalize_quest_start(
    cursor: &mut CatalogueCursor,
    position: FinalizePosition,
    names: BTreeSet<String>,
    marker_match: MapMarkerMatch,
) -> Result<CatalogueAction, MapError> {
    let marker = position.marker;
    let entry = position.entry;
    let target = position.target;
    let Some(catalog) = cursor.quest_starts.as_ref() else {
        cursor.phase = CataloguePhase::FinalizeMatches {
            marker: marker + 1,
            entry: 0,
            target: 0,
            names: BTreeSet::new(),
        };
        return Ok(CatalogueAction::Unit);
    };
    if entry >= catalog.entries.len() {
        flush_quest_names(cursor, &names, marker_match);
        cursor.phase = CataloguePhase::FinalizeMatches {
            marker: marker + 1,
            entry: 0,
            target: 0,
            names: BTreeSet::new(),
        };
        return Ok(CatalogueAction::Unit);
    }
    let quest = &catalog.entries[entry];
    let (next_entry, next_target, names) = match quest.kind {
        QuestStartTargetKind::Npc => {
            if target >= catalog.npc_placements.len() {
                (entry + 1, 0, names)
            } else {
                let matched = npc_target_matches(
                    quest,
                    catalog.npc_placements[target],
                    cursor.records[marker_match.record].effective_plane,
                    cursor.records[marker_match.record].display.x,
                    cursor.records[marker_match.record].display.z,
                );
                if matched {
                    (entry + 1, 0, insert_quest_name(names, quest))
                } else {
                    (entry, target + 1, names)
                }
            }
        }
        QuestStartTargetKind::Loc => {
            let match_index = marker
                .checked_mul(cursor.quest_start_entries)
                .and_then(|base| base.checked_add(entry))
                .ok_or(MapError::Limit("quest-start match count"))?;
            let names = if cursor
                .quest_loc_matches
                .get(match_index)
                .is_some_and(|matched| *matched != 0)
            {
                insert_quest_name(names, quest)
            } else {
                names
            };
            (entry + 1, 0, names)
        }
    };
    cursor.phase = CataloguePhase::FinalizeMatches {
        marker,
        entry: next_entry,
        target: next_target,
        names,
    };
    Ok(CatalogueAction::Unit)
}

fn flush_quest_names(
    cursor: &mut CatalogueCursor,
    names: &BTreeSet<String>,
    marker_match: MapMarkerMatch,
) {
    if names.is_empty() {
        return;
    }
    let joined = names.iter().cloned().collect::<Vec<_>>().join(", ");
    if let Ok(name) = Text::new(&joined) {
        cursor.records[marker_match.record].name = name;
        cursor.unknown_mapfunctions = cursor.unknown_mapfunctions.saturating_sub(1);
    }
}

fn npc_target_matches(
    quest: &QuestStartEntry,
    placement: QuestStartPlacement,
    marker_plane: u8,
    marker_x: f64,
    marker_z: f64,
) -> bool {
    placement.id == quest.id
        && placement.plane == marker_plane
        && nearby(placement.x, placement.z, marker_x, marker_z)
}

fn insert_quest_name(mut names: BTreeSet<String>, quest: &QuestStartEntry) -> BTreeSet<String> {
    names.insert(quest.display.clone());
    names
}
