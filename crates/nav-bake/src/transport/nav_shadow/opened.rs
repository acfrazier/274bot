//! The loc a wall opener leaves open and its leaf coordinate.

use crate::transport::{dir_delta, door_dir};
use client_adapter::dash3d::LocShape;
use rs2vm::machine::{Effect, LocKind};
use rs2vm::world::LocObj;
use rs2vm::Coord;

/// The type a loc's effects leave open, or `None` when the open loc is not
/// certified. The closing mutation names the wall, its leaf is read from the
/// open tile, then from the mirrored tile, then from the changed type.
pub(super) fn opened_type(
    effects: &[rs2vm::machine::EffectRecord],
    target: LocObj,
    closed_id: i32,
) -> Option<i32> {
    let Some((mutation_index, target_coord, shape, angle)) =
        closing_mutation(effects, target, closed_id)
    else {
        return added_or_changed_type(effects, target, closed_id);
    };
    let after = &effects[mutation_index + 1..];
    let open_coord = open_leaf_coord(target_coord, shape, angle)?;
    let mirrored_coord = mirrored_open_leaf_coord(target_coord, shape, angle);
    let (open, mirrored) = leaves_after(after, open_coord, mirrored_coord, closed_id);
    match decided_leaf(open, mirrored)? {
        Some(ty) => Some(ty),
        None if after.iter().any(is_created_add) => None,
        None => changed_type_at(&effects[mutation_index..], target, target_coord, closed_id),
    }
}

/// What the leaves added on one tile after the closing mutation show.
#[derive(Default)]
struct LeafSeen {
    ty: Option<i32>,
    conflict: bool,
    closed: bool,
}

impl LeafSeen {
    /// Record one added leaf type: the closed type marks the tile closed, and a
    /// second, different type is a conflict.
    fn record(&mut self, ty: i32, closed_id: i32) {
        if ty == closed_id {
            self.closed = true;
        } else if let Some(previous) = self.ty {
            self.conflict |= previous != ty;
        } else {
            self.ty = Some(ty);
        }
    }

    /// `None` when the tile refuses (a closed leaf or conflicting types), else
    /// its decided type, if any.
    fn usable(&self) -> Option<Option<i32>> {
        (!self.closed && !self.conflict).then_some(self.ty)
    }
}

/// The closing `Del` or `Change` of `target`: its index and the wall it names.
fn closing_mutation(
    effects: &[rs2vm::machine::EffectRecord],
    target: LocObj,
    closed_id: i32,
) -> Option<(usize, Coord, u8, u8)> {
    effects
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, record)| match &record.effect {
            Effect::Loc {
                kind: kind @ (LocKind::Del | LocKind::Change),
                obj,
                ty,
                tile,
                shape,
                angle,
                ..
            } if *obj == target && (*kind == LocKind::Change || ty.0 == closed_id) => {
                Some((index, *tile, *shape, *angle))
            }
            _ => None,
        })
}

/// The leaves added on the open tile and on the mirrored tile after the closing
/// mutation.
fn leaves_after(
    records: &[rs2vm::machine::EffectRecord],
    open_coord: Coord,
    mirrored_coord: Option<Coord>,
    closed_id: i32,
) -> (LeafSeen, LeafSeen) {
    let mut open = LeafSeen::default();
    let mut mirrored = LeafSeen::default();
    for record in records {
        let Effect::Loc {
            kind: LocKind::Add,
            obj: LocObj::Created(_),
            ty,
            tile,
            ..
        } = &record.effect
        else {
            continue;
        };
        if *tile == open_coord {
            open.record(ty.0, closed_id);
        } else if Some(*tile) == mirrored_coord {
            mirrored.record(ty.0, closed_id);
        }
    }
    (open, mirrored)
}

/// The leaf type the open and mirrored tiles decide. Double-door scripts put
/// the active leaf at `door_open`; their partner can have another type on the
/// mirrored tile. Some metal-gate handlers explicitly use `door_open_mirrored`.
/// `None` when either tile refuses; `Some(None)` when neither decides.
fn decided_leaf(open: LeafSeen, mirrored: LeafSeen) -> Option<Option<i32>> {
    match open.usable()? {
        Some(ty) => Some(Some(ty)),
        None => Some(mirrored.usable()?),
    }
}

fn is_created_add(record: &rs2vm::machine::EffectRecord) -> bool {
    matches!(
        record.effect,
        Effect::Loc {
            kind: LocKind::Add,
            obj: LocObj::Created(_),
            ..
        }
    )
}

/// The last type `target` changed to on the closing tile, other than the closed type.
fn changed_type_at(
    records: &[rs2vm::machine::EffectRecord],
    target: LocObj,
    target_coord: Coord,
    closed_id: i32,
) -> Option<i32> {
    records
        .iter()
        .rev()
        .find_map(|record| match &record.effect {
            Effect::Loc {
                kind: LocKind::Change,
                obj,
                ty,
                tile,
                ..
            } if *obj == target && *tile == target_coord && ty.0 != closed_id => Some(ty.0),
            _ => None,
        })
}

/// The last type `target` was added or changed to, other than the closed type.
fn added_or_changed_type(
    effects: &[rs2vm::machine::EffectRecord],
    target: LocObj,
    closed_id: i32,
) -> Option<i32> {
    effects
        .iter()
        .rev()
        .find_map(|record| match &record.effect {
            Effect::Loc {
                kind: LocKind::Add | LocKind::Change,
                obj,
                ty,
                ..
            } if *obj == target && ty.0 != closed_id => Some(ty.0),
            _ => None,
        })
}

// `doubledoors.rs2:133-141` adds the inviswall at `loc_coord`, then the
// open leaf at `door_open(loc_angle, loc_shape)`; `door_procs.rs2:1-19`
// defines that offset. Each emitted loc effect retains its source site.
pub(super) fn open_leaf_coord(tile: Coord, shape: u8, angle: u8) -> Option<Coord> {
    let angle = i32::from(angle);
    let direction = match i32::from(shape) {
        LocShape::WALL_STRAIGHT => door_dir(angle)?,
        LocShape::WALL_DIAGONAL => door_dir((angle + 1) & 3)?,
        _ => return None,
    };
    let (dx, dz) = dir_delta(direction);
    Some(tile.offset(dx, 0, dz))
}

// `door_procs.rs2:41-47` supplies the mirrored metal-gate leaf offset.
pub(super) fn mirrored_open_leaf_coord(tile: Coord, shape: u8, angle: u8) -> Option<Coord> {
    if i32::from(shape) != LocShape::WALL_STRAIGHT {
        return None;
    }
    let (dx, dz) = match angle {
        0 => (-1, -1),
        1 => (-1, 1),
        2 => (1, 1),
        3 => (1, -1),
        _ => return None,
    };
    Some(tile.offset(dx, 0, dz))
}
