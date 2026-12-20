//! Booth, NPC and teller row lookups over the scene's op tables.

use super::*;

pub fn bank_near(here: Option<WorldTile>, target: WorldTile, radius: i32) -> bool {
    here.is_some_and(|here| {
        here.level == target.level
            && here.x.abs_diff(target.x).max(here.z.abs_diff(target.z))
                <= u32::try_from(radius).unwrap_or(u32::MAX)
    })
}

/// The op table of a scene row, as the row's representation stores it.
/// `op_label` is the raw label at a 1-based slot: `None` for a hole the
/// representation stores as absent (native views), `Some("")` for one it
/// posts as an empty label (isolate rows).
pub trait OpLabels {
    fn op_len(&self) -> i32;
    fn op_label(&self, one_based: i32) -> Option<&str>;
}

/// A loc row a bank-open decision scans.
pub trait LocRow: OpLabels {
    fn id(&self) -> i32;
    fn tile(&self) -> WorldTile;
    fn distance_from(&self, origin: Option<WorldTile>) -> i32;
    fn name(&self) -> Option<&str>;
}

impl OpLabels for LocView {
    fn op_len(&self) -> i32 {
        i32::try_from(self.actions.len()).unwrap_or(i32::MAX)
    }

    fn op_label(&self, one_based: i32) -> Option<&str> {
        self.actions.get(op_index(one_based)?)?.as_deref()
    }
}

impl LocRow for LocView {
    fn id(&self) -> i32 {
        self.id
    }

    fn tile(&self) -> WorldTile {
        self.tile
    }

    fn distance_from(&self, origin: Option<WorldTile>) -> i32 {
        self.distance_from(origin)
    }

    fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
}

impl OpLabels for NpcView {
    fn op_len(&self) -> i32 {
        i32::try_from(self.actions.len()).unwrap_or(i32::MAX)
    }

    fn op_label(&self, one_based: i32) -> Option<&str> {
        self.actions.get(op_index(one_based)?)?.as_deref()
    }
}

/// How an op label is compared: folded ASCII case only (the loc/npc
/// config spellings: `Use-quickly`, a catalog operation name), or the
/// normalized menu-label equality of [`normalized_action_eq`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabelMatch {
    Folded,
    Normalized,
}

fn label_eq(label: &str, wanted: &str, policy: LabelMatch) -> bool {
    match policy {
        LabelMatch::Folded => label.eq_ignore_ascii_case(wanted),
        LabelMatch::Normalized => normalized_action_eq(label, wanted),
    }
}

/// Whether any label of `row` matches `wanted` under `policy`.
fn any_label<R: OpLabels>(row: &R, wanted: &str, policy: LabelMatch) -> bool {
    op_slot(row, wanted, policy).is_some()
}

/// Whether the op at `op` carries a label matching `wanted` under `policy`.
fn op_matches<R: OpLabels>(row: &R, op: i32, wanted: &str, policy: LabelMatch) -> bool {
    row.op_label(op)
        .is_some_and(|label| label_eq(label, wanted, policy))
}

/// The 1-based op slot of `row` matching `wanted` under `policy`, first
/// match wins.
pub fn op_slot<R: OpLabels>(row: &R, wanted: &str, policy: LabelMatch) -> Option<i32> {
    (1..=row.op_len()).find(|&op| op_matches(row, op, wanted, policy))
}

/// A packed 1-based op slot, kept only while that slot still carries a
/// non-empty label.
pub fn packed_op<R: OpLabels>(row: &R, packed: i32) -> Option<i32> {
    (packed >= 1 && row.op_label(packed).is_some_and(|label| !label.is_empty())).then_some(packed)
}

/// The compat named booth: a live row (id ≥ 0) named `name` carrying
/// `action`, on the player's plane when it is known, nearest first.
pub fn booth_named<'a, R: LocRow>(
    rows: &'a [R],
    name: &str,
    action: &str,
    here_level: Option<i32>,
    origin: Option<WorldTile>,
) -> Option<&'a R> {
    rows.iter()
        .filter(|row| {
            row.id() >= 0
                && named_ci(*row, name)
                && any_label(*row, action, LabelMatch::Folded)
                && on_plane(*row, here_level)
        })
        .min_by_key(|row| row.distance_from(origin))
}

/// Whether a row is on the player's plane, when that plane is known.
fn on_plane<R: LocRow>(row: &R, here_level: Option<i32>) -> bool {
    here_level.is_none_or(|level| level == row.tile().level)
}

/// The nearest row on `level` carrying `action` (the native no-stand
/// booth: a catalog operation's op, or `Use-quickly`).
pub fn booth_nearest_action<'a, R: LocRow>(
    rows: &'a [R],
    level: i32,
    action: &str,
    origin: Option<WorldTile>,
) -> Option<&'a R> {
    rows.iter()
        .filter(|row| row.tile().level == level && any_label(*row, action, LabelMatch::Folded))
        .min_by_key(|row| row.distance_from(origin))
}

/// The first row standing exactly on `tile`, named `name` when one is
/// given.
pub fn booth_at<'a, R: LocRow>(
    rows: &'a [R],
    tile: WorldTile,
    name: Option<&str>,
) -> Option<&'a R> {
    rows.iter().find(|row| on_tile_named(*row, tile, name))
}

/// Whether a row stands on `tile` and, when a name is given, carries it.
fn on_tile_named<R: LocRow>(row: &R, tile: WorldTile, name: Option<&str>) -> bool {
    row.tile() == tile && name.is_none_or(|wanted| named_ci(row, wanted))
}

/// Whether a row's posted name equals `name` without regard to ASCII case.
pub(crate) fn named_ci<R: LocRow>(row: &R, name: &str) -> bool {
    row.name().is_some_and(|got| got.eq_ignore_ascii_case(name))
}

/// The exact snapshot-selected booth identity: this id on this tile,
/// still named `name` and still carrying `action`.
pub fn booth_exact<'a, R: LocRow>(
    rows: &'a [R],
    tile: WorldTile,
    id: i32,
    name: &str,
    action: &str,
) -> Option<&'a R> {
    rows.iter().find(|row| {
        row.id() == id
            && row.tile() == tile
            && named_ci(*row, name)
            && any_label(*row, action, LabelMatch::Folded)
    })
}

/// The catalog bank object around its declared stand: named `name`,
/// carrying `action`, within Chebyshev `radius` of `stand` on its
/// plane, nearest first and by id on a tie.
pub fn booth_catalog<'a, R: LocRow>(
    rows: &'a [R],
    stand: WorldTile,
    radius: i32,
    name: &str,
    action: &str,
) -> Option<&'a R> {
    let chebyshev = |row: &R| {
        row.tile()
            .x
            .abs_diff(stand.x)
            .max(row.tile().z.abs_diff(stand.z))
    };
    rows.iter()
        .filter(|row| {
            row.tile().level == stand.level
                && chebyshev(row) <= u32::try_from(radius).unwrap_or(u32::MAX)
                && named_ci(*row, name)
                && any_label(*row, action, LabelMatch::Folded)
        })
        .min_by_key(|row| (chebyshev(row), row.id()))
}

/// The first native NPC view whose network path head is exactly `tile`,
/// named `name` without regard to ASCII case.
pub fn npc_at<'a>(rows: &'a [NpcView], tile: WorldTile, name: &str) -> Option<&'a NpcView> {
    rows.iter()
        .find(|row| row.network == tile && npc_named_ci(row, name))
}

/// Whether an NPC view's posted name equals `name` without regard to ASCII case.
fn npc_named_ci(row: &NpcView, name: &str) -> bool {
    row.name
        .as_deref()
        .is_some_and(|got| got.eq_ignore_ascii_case(name))
}
