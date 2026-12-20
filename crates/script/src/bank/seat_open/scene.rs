//! Scene scans for the nearest `Use-quickly` booth and the named booth distance.

use super::loc::{offers_ci, offers_usable};
use super::timing::current_tile;
use crate::bank::ops::named_ci;
use crate::native::ActionContext;
use api::domain::BANK_QUICK_ACTION;
use api::snapshot::{LocView, WorldTile};

#[derive(Clone, Copy)]
pub(super) struct SceneBooth {
    pub(super) distance: i32,
    pub(super) tile: WorldTile,
}

pub(super) fn nearest_use_quickly(
    rows: &[LocView],
    here: WorldTile,
    level: i32,
) -> Option<&LocView> {
    rows.iter()
        .filter(|row| row.tile.level == level && offers_ci(row, BANK_QUICK_ACTION))
        .min_by_key(|row| row.tile.x.abs_diff(here.x).max(row.tile.z.abs_diff(here.z)))
}

pub(super) fn nearest_scene_booth_distance(
    cx: &ActionContext<'_>,
    booth_name: &str,
    booth_op: &str,
) -> Option<SceneBooth> {
    let snapshot = cx.snapshot();
    let rows = snapshot.locs()?.value;
    let here = current_tile(cx);
    let row_distance = rows
        .iter()
        .filter(|row| named_ci(*row, booth_name) && offers_usable(row))
        .min_by_key(|row| row.distance_from(here))
        .map(|row| SceneBooth {
            distance: row.distance_from(here),
            tile: row.tile,
        });
    let nearest = here.and_then(|here| nearest_booth_near(rows, here, booth_name, booth_op));
    row_distance
        .into_iter()
        .chain(nearest)
        .min_by_key(|booth| booth.distance)
}

/// The named booth nearest to `here` on its level, when it offers `booth_op`.
fn nearest_booth_near(
    rows: &[LocView],
    here: WorldTile,
    booth_name: &str,
    booth_op: &str,
) -> Option<SceneBooth> {
    nearest_use_quickly(rows, here, here.level)
        .filter(|row| named_ci(*row, booth_name) && offers_ci(row, booth_op))
        .map(|row| SceneBooth {
            distance: row.tile.x.abs_diff(here.x).max(row.tile.z.abs_diff(here.z)) as i32,
            tile: row.tile,
        })
}
