//! `skip_if` condition evaluation and bounding-box helper for Quester steps.

use super::schema::{resolve_item_id, SkipCondition};
use api::contains_ignore_ascii_case;
use api::game_data::SelectedGameData;
use api::snapshot::SnapshotView;
use api::WorldTile;

/// Evaluate whether a step's `skip_if` condition is already satisfied.
///
/// Populated fields on one `SkipCondition` object are ANDed together; `any`
/// succeeds if any child condition holds. An empty `SkipCondition` never skips.
pub fn should_skip(
    skip: &SkipCondition,
    snapshot: &SnapshotView<'_>,
    data: &SelectedGameData,
    quest_varp: Option<i32>,
    since_seq: i32,
) -> bool {
    let mut saw_any = false;
    if !record(check_has_item(skip, snapshot, data), &mut saw_any)
        || !record(check_lacks_item(skip, snapshot, data), &mut saw_any)
        || !record(check_worn_item(skip, snapshot, data), &mut saw_any)
        || !record(check_chat(skip, snapshot, since_seq), &mut saw_any)
        || !record(check_varp_bits(skip, quest_varp), &mut saw_any)
    {
        return false;
    }
    if (skip.in_area.is_some() || skip.not_in_area.is_some() || skip.on_level.is_some())
        && !record(
            check_location(skip, snapshot.here().map(|o| o.value)),
            &mut saw_any,
        )
    {
        return false;
    }
    if !record(
        check_any(skip, snapshot, data, quest_varp, since_seq),
        &mut saw_any,
    ) {
        return false;
    }
    if !record(
        check_all(skip, snapshot, data, quest_varp, since_seq),
        &mut saw_any,
    ) {
        return false;
    }
    saw_any
}

fn record(outcome: Option<bool>, saw_any: &mut bool) -> bool {
    match outcome {
        Some(false) => false,
        Some(true) => {
            *saw_any = true;
            true
        }
        None => true,
    }
}

fn check_all(
    skip: &SkipCondition,
    snapshot: &SnapshotView<'_>,
    data: &SelectedGameData,
    quest_varp: Option<i32>,
    since_seq: i32,
) -> Option<bool> {
    if skip.all.is_empty() {
        return None;
    }
    Some(
        skip.all
            .iter()
            .all(|sub| should_skip(sub, snapshot, data, quest_varp, since_seq)),
    )
}

fn check_any(
    skip: &SkipCondition,
    snapshot: &SnapshotView<'_>,
    data: &SelectedGameData,
    quest_varp: Option<i32>,
    since_seq: i32,
) -> Option<bool> {
    if skip.any.is_empty() {
        return None;
    }
    Some(
        skip.any
            .iter()
            .any(|sub| should_skip(sub, snapshot, data, quest_varp, since_seq)),
    )
}

fn check_location(skip: &SkipCondition, here: Option<WorldTile>) -> Option<bool> {
    let has_loc = skip.in_area.is_some() || skip.not_in_area.is_some() || skip.on_level.is_some();
    if !has_loc {
        return None;
    }
    let tile = match here {
        Some(h) => h,
        None => return Some(false),
    };
    let in_ok = skip.in_area.is_none_or(|a| in_box(tile, a));
    let not_in_ok = skip.not_in_area.is_none_or(|a| !in_box(tile, a));
    let lvl_ok = skip.on_level.is_none_or(|lvl| tile.level == lvl);
    Some(in_ok && not_in_ok && lvl_ok)
}

fn check_chat(skip: &SkipCondition, snapshot: &SnapshotView<'_>, since_seq: i32) -> Option<bool> {
    let needle = skip.chat_contains.as_deref()?;
    let Some(lines) = snapshot.chat_lines(since_seq) else {
        return Some(false);
    };
    let matched = if needle.is_empty() {
        lines.value.iter().next().is_some()
    } else {
        lines
            .value
            .iter()
            .any(|row| contains_ignore_ascii_case(&row.text, needle))
    };
    Some(matched)
}

fn check_varp_bits(skip: &SkipCondition, quest_varp: Option<i32>) -> Option<bool> {
    if skip.varp_bit_set.is_none() && skip.varp_bit_clear.is_none() {
        return None;
    }
    let val = match quest_varp {
        Some(v) => v,
        None => return Some(false),
    };
    let set_ok = skip
        .varp_bit_set
        .is_none_or(|bit| bit < 31 && (val & (1i32 << bit)) != 0);
    let clear_ok = skip
        .varp_bit_clear
        .is_none_or(|bit| bit < 31 && (val & (1i32 << bit)) == 0);
    Some(set_ok && clear_ok)
}

fn check_has_item(
    skip: &SkipCondition,
    snapshot: &SnapshotView<'_>,
    data: &SelectedGameData,
) -> Option<bool> {
    let item = skip.has_item.as_deref()?;
    let want = skip.has_qty.unwrap_or(1).max(1);
    Some(
        resolve_item_id(data, item)
            .is_some_and(|id| snapshot.stock().carried(id).unwrap_or(0) >= want),
    )
}

fn check_lacks_item(
    skip: &SkipCondition,
    snapshot: &SnapshotView<'_>,
    data: &SelectedGameData,
) -> Option<bool> {
    let item = skip.lacks_item.as_deref()?;
    Some(resolve_item_id(data, item).is_some_and(|id| snapshot.stock().carried(id) == Some(0)))
}

fn check_worn_item(
    skip: &SkipCondition,
    snapshot: &SnapshotView<'_>,
    data: &SelectedGameData,
) -> Option<bool> {
    let item = skip.worn_item.as_deref()?;
    Some(resolve_item_id(data, item).is_some_and(|id| snapshot.stock().worn(id).unwrap_or(0) > 0))
}

pub(super) const fn in_box(here: WorldTile, area: [i32; 5]) -> bool {
    here.level == area[4]
        && here.x >= area[0]
        && here.x <= area[2]
        && here.z >= area[1]
        && here.z <= area[3]
}
