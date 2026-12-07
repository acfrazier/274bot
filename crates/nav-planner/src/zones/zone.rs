//! Zone, kind, and group identities with their construction facts.

use std::sync::Arc;

use api_read::snapshot::WorldTile;

use crate::router::AvoidRect;

use super::{NO_GROUP, NO_SHAPE};

/// Whether a zone always applies, or applies only below its combat threshold
/// outside the Wilderness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ZoneClass {
    Always = 0,
    LevelRule = 1,
}

/// Stable identity for one derived zone or a curated group of zones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ZoneKey {
    Zone(u16),
    Group(u16),
}

/// One rectangular exclusion identity. A shape index, when present, stores a
/// row-major cell mask over the inclusive bounds; the bounds remain the
/// conservative index geometry. `spawn_x/z` preserve the actual spawn for
/// stable names even when a larger footprint makes the bounds asymmetric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Zone {
    pub min_x: i32,
    pub min_z: i32,
    pub max_x: i32,
    pub max_z: i32,
    pub spawn_x: i32,
    pub spawn_z: i32,
    pub level: u8,
    pub class: ZoneClass,
    /// `2 * vislevel` for `LevelRule`; `u16::MAX` for `Always`.
    pub cap: u16,
    /// Index into [`ZoneTable::kinds`].
    pub kind: u16,
    /// Index into [`ZoneTable::groups`], or [`NO_GROUP`].
    pub group: u16,
    /// Index into [`ZoneTable::shapes`], or [`NO_SHAPE`].
    pub shape: u16,
    /// Whether this zone's bounding rect intersects any packed Wilderness
    /// cell. This is conservative for shapes and carves.
    pub wild: bool,
}

impl Zone {
    /// Create a square NPC zone centered on its actual spawn tile.
    pub fn npc(spawn: WorldTile, radius: u8, class: ZoneClass, cap: u16, kind: u16) -> Self {
        let level = match spawn.level {
            0..=3 => spawn.level as u8,
            _ => u8::MAX,
        };
        let radius = i32::from(radius);
        Self {
            min_x: spawn.x.saturating_sub(radius),
            min_z: spawn.z.saturating_sub(radius),
            max_x: spawn.x.saturating_add(radius),
            max_z: spawn.z.saturating_add(radius),
            spawn_x: spawn.x,
            spawn_z: spawn.z,
            level,
            class,
            cap,
            kind,
            group: NO_GROUP,
            shape: NO_SHAPE,
            wild: false,
        }
    }

    /// Create a stationary melee NPC zone. `width`/`height` describe the
    /// footprint; the bounding rectangle is footprint ± one tile. The mask
    /// index is into the table's row-major `shapes` array.
    pub fn shaped_npc(
        spawn: WorldTile,
        footprint: ZoneFootprint,
        class: ZoneClass,
        cap: u16,
        kind: u16,
        shape: u16,
    ) -> Self {
        let ZoneFootprint { width, height } = footprint;
        let level = match spawn.level {
            0..=3 => spawn.level as u8,
            _ => u8::MAX,
        };
        Self {
            min_x: spawn.x.saturating_sub(1),
            min_z: spawn.z.saturating_sub(1),
            max_x: spawn.x.saturating_add(i32::from(width)),
            max_z: spawn.z.saturating_add(i32::from(height)),
            spawn_x: spawn.x,
            spawn_z: spawn.z,
            level,
            class,
            cap,
            kind,
            group: NO_GROUP,
            shape,
            wild: false,
        }
    }

    /// Create a curated rectangular hazard zone.
    pub fn hazard(rect: AvoidRect, level: u8, kind: u16) -> Self {
        Self {
            min_x: rect.min_x,
            min_z: rect.min_z,
            max_x: rect.max_x,
            max_z: rect.max_z,
            spawn_x: rect.min_x,
            spawn_z: rect.min_z,
            level,
            class: ZoneClass::Always,
            cap: u16::MAX,
            kind,
            group: NO_GROUP,
            shape: NO_SHAPE,
            wild: false,
        }
    }
}

/// Packed descriptive facts for an NPC kind or curated hazard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZoneKind {
    pub id: Arc<str>,
    pub label: Arc<str>,
    /// `-1` for a non-NPC hazard.
    pub npc_id: i32,
    pub vislevel: u16,
    pub ap: bool,
    pub vis_off: bool,
}

impl ZoneKind {
    pub fn new(
        id: impl Into<Arc<str>>,
        label: impl Into<Arc<str>>,
        npc_id: i32,
        vislevel: u16,
        flags: ZoneKindFlags,
    ) -> Self {
        let ZoneKindFlags { ap, vis_off } = flags;
        Self {
            id: id.into(),
            label: label.into(),
            npc_id,
            vislevel,
            ap,
            vis_off,
        }
    }
}

/// The footprint of a stationary melee NPC zone, in tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZoneFootprint {
    pub width: u8,
    pub height: u8,
}

/// The two flags a [`ZoneKind`] carries beyond its identity and visibility level.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ZoneKindFlags {
    pub ap: bool,
    pub vis_off: bool,
}

/// Curated grouping over selected derived-zone indices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZoneGroup {
    pub id: Arc<str>,
    pub label: Arc<str>,
    pub rect: AvoidRect,
    pub members: Box<[u16]>,
}

impl ZoneGroup {
    pub fn new(
        id: impl Into<Arc<str>>,
        label: impl Into<Arc<str>>,
        rect: AvoidRect,
        members: impl Into<Box<[u16]>>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            rect,
            members: members.into(),
        }
    }
}
