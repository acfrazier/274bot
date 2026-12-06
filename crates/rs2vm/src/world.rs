//! Base world access and path-local location state for the interpreter.

mod life;
mod overlay;
mod store;

use crate::profile::{EngineProfile, LocDuration};
use crate::{Coord, LocTypeId, Ticks};
use thiserror::Error;

/// Stable identity for a location in the caller's placement table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PlacedId(pub u32);

/// One 8×8 map zone, in zone coordinates and a height plane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ZoneKey {
    /// East-west zone coordinate, equal to the tile x coordinate divided by eight.
    pub x: i32,
    /// North-south zone coordinate, equal to the tile z coordinate divided by eight.
    pub z: i32,
    /// Height plane.
    pub level: i32,
}

impl ZoneKey {
    /// Return the zone that contains `coord`.
    pub const fn of(coord: Coord) -> Self {
        Self {
            x: coord.x() >> 3,
            z: coord.z() >> 3,
            level: coord.level(),
        }
    }
}

/// Identity of one engine location object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LocObj {
    /// A location loaded from the world's placement table.
    Placed(PlacedId),
    /// A dynamic location created by this path. The id is never reused in that path.
    Created(u32),
}

/// Type, shape, and angle of a location.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct LocInfo {
    /// Location type id.
    pub ty: LocTypeId,
    /// Engine location shape.
    pub shape: u8,
    /// Engine location angle.
    pub angle: u8,
}

/// Life-cycle policy of one location object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Life {
    /// A placed location returns to its base state after its life ends.
    Respawn,
    /// A created location leaves the zone list after its life ends.
    Despawn,
}

/// Path-local state for one stable location object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocRecord {
    /// Fixed packed tile coordinate.
    pub tile: Coord,
    /// Fixed layer, derived from the base shape (`src/engine/entity/Loc.ts:42-52`).
    pub layer: u8,
    /// Fixed life-cycle policy.
    pub life: Life,
    /// State to which a respawning location returns.
    pub base: LocInfo,
    /// Current type, shape, and angle.
    pub cur: LocInfo,
    /// Whether the engine currently exposes this location.
    pub active: bool,
    /// Inclusive tick bounds until the life ends. `None` means no life runs.
    pub left: Option<Ticks>,
    /// The life may have ended, so current state and activity are unknown.
    pub unknown: bool,
}

/// One location loaded from the immutable base world.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlacedLoc {
    /// Stable id in the world's placement table.
    pub id: PlacedId,
    /// Fixed packed tile coordinate.
    pub tile: Coord,
    /// Base type, shape, and angle.
    pub info: LocInfo,
}

/// Three-valued fact supplied by the world.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Tri {
    /// The fact is true.
    Yes,
    /// The fact is false.
    No,
    /// The world cannot prove either value.
    #[default]
    Unknown,
}

/// Allocation status of a destination zone on members and free worlds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Alloc {
    /// Whether the zone is allocated on a members world.
    pub on_members: Tri,
    /// Whether the zone is allocated on a free world.
    pub on_free: Tri,
}

/// Immutable base-world queries used by the symbolic interpreter.
pub trait World {
    /// Return the placed locations of one 8×8 zone in engine list order.
    /// The engine loads only active placements and appends them in map order
    /// (`src/engine/GameMap.ts:284-286`, `src/engine/zone/Zone.ts:229-233`).
    fn zone_locs(&self, zone: ZoneKey) -> &[PlacedLoc];

    /// Resolve a placed-location identity without scanning zone lists.
    fn placed_loc(&self, id: PlacedId) -> Option<PlacedLoc>;

    /// Return allocation facts for the zone that contains `tile`.
    fn zone_alloc(&self, tile: Coord) -> Alloc;

    /// Return whether the NPC list has spare capacity when known.
    ///
    /// Real navigation worlds do not model live NPC population and keep the default `Unknown`.
    fn npc_spare_capacity(&self) -> Tri {
        Tri::Unknown
    }
}

/// An engine validator fault or a world state that the interpreter cannot prove.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum WorldError {
    /// The engine rejected a packed coordinate outside its accepted integer range.
    #[error("engine rejected packed coordinate {value}")]
    InvalidCoordinate {
        /// Rejected packed coordinate value.
        value: i32,
    },
    /// The type id is outside the location type encoding.
    #[error("engine rejected location type id {value}")]
    InvalidLocType {
        /// Rejected type id.
        value: i32,
    },
    /// The engine rejected a location shape.
    #[error("engine rejected location shape {value}")]
    InvalidLocShape {
        /// Rejected shape value.
        value: u8,
    },
    /// The engine rejected a location angle.
    #[error("engine rejected location angle {value}")]
    InvalidLocAngle {
        /// Rejected angle value.
        value: u8,
    },
    /// The active engine profile rejected a location duration.
    #[error("engine rejected location duration {value}")]
    InvalidDuration {
        /// Rejected duration value.
        value: i32,
    },
    /// The elapsed tick interval is not ordered.
    #[error("invalid elapsed tick interval {min}..={max}")]
    InvalidTickRange {
        /// Least elapsed ticks.
        min: u32,
        /// Greatest elapsed ticks.
        max: u32,
    },
    /// A zone coordinate is outside the engine's zone grid.
    #[error("invalid zone key {zone:?}")]
    InvalidZoneKey {
        /// Rejected zone key.
        zone: ZoneKey,
    },
    /// A base placement does not contain valid engine location data.
    #[error("invalid world placement {id:?}")]
    InvalidWorldPlacement {
        /// Invalid placement identity.
        id: PlacedId,
    },
    /// The world's zone list contains one placed id more than once.
    #[error("duplicate placed location {id:?}")]
    DuplicatePlacedId {
        /// Duplicate placement identity.
        id: PlacedId,
    },
    /// A zone list or its base placements do not match the requested zone.
    #[error("invalid location list for zone {zone:?}")]
    InvalidWorldZoneList {
        /// Zone whose location list is invalid.
        zone: ZoneKey,
    },
    /// A cached location life can have ended.
    #[error("location {obj:?} has an uncertain life state")]
    UnknownLifeState {
        /// Location whose state is uncertain.
        obj: LocObj,
    },
    /// A zone list contains a location with an uncertain life state.
    #[error("zone {zone:?} contains a location with an uncertain life state")]
    UnknownZoneState {
        /// Zone whose list cannot be used.
        zone: ZoneKey,
    },
    /// The world cannot resolve a placed id.
    #[error("world cannot resolve placed location {obj:?}")]
    MissingPlacedObject {
        /// Unresolved location identity.
        obj: LocObj,
    },
    /// The overlay has no record for a created id.
    #[error("overlay has no created location {obj:?}")]
    MissingCreatedObject {
        /// Unresolved location identity.
        obj: LocObj,
    },
    /// A location that must be linked is absent from its zone list.
    #[error("location {obj:?} is absent from zone {zone:?}")]
    ObjectNotInZone {
        /// Missing location identity.
        obj: LocObj,
        /// Zone that should contain the location.
        zone: ZoneKey,
    },
    /// The path exhausted the stable created-location id space.
    #[error("created location id space is exhausted")]
    CreatedIdExhausted,
    /// The zone-list mutation counter cannot advance without wrapping.
    #[error("zone-list stamp is exhausted for {zone:?}")]
    ListStampExhausted {
        /// Zone whose stamp cannot advance.
        zone: ZoneKey,
    },
    /// An entry-local allocation would exceed the caller's byte limit.
    #[error("entry byte limit {limit} would be exceeded by {count} bytes")]
    ByteLimit {
        /// Entry byte limit.
        limit: u64,
        /// Cumulative capacity bytes requested before allocation.
        count: u64,
    },
}

impl WorldError {
    /// Return whether this error is an engine validator fault.
    pub const fn is_engine_fault(&self) -> bool {
        matches!(
            self,
            Self::InvalidCoordinate { .. }
                | Self::InvalidLocType { .. }
                | Self::InvalidLocShape { .. }
                | Self::InvalidLocAngle { .. }
                | Self::InvalidDuration { .. }
        )
    }
}

pub(crate) struct ByteBudget {
    pub limit: u64,
    pub used: u64,
}

impl ByteBudget {
    pub(crate) fn unlimited() -> Self {
        Self {
            limit: u64::MAX,
            used: 0,
        }
    }

    pub(crate) fn charge(&mut self, bytes: usize) -> Result<(), WorldError> {
        let count = self.used.saturating_add(bytes as u64);
        if count > self.limit {
            return Err(WorldError::ByteLimit {
                limit: self.limit,
                count,
            });
        }
        self.used = count;
        Ok(())
    }

    pub(crate) fn reserve<T>(
        &mut self,
        values: &mut Vec<T>,
        additional: usize,
    ) -> Result<(), WorldError> {
        if let Some((additional, bytes)) = buffer_growth(values, additional) {
            self.charge(bytes)?;
            values.reserve_exact(additional);
        }
        Ok(())
    }
}

pub(crate) fn buffer_growth<T>(values: &Vec<T>, additional: usize) -> Option<(usize, usize)> {
    let wanted = values.len().saturating_add(additional);
    if wanted <= values.capacity() {
        return None;
    }
    let capacity = wanted.max(values.capacity().saturating_mul(2)).max(4);
    Some((
        capacity - values.len(),
        capacity.saturating_mul(std::mem::size_of::<T>()),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ObjectEntry {
    obj: LocObj,
    record: LocRecord,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ZoneList {
    key: ZoneKey,
    order: Vec<LocObj>,
    stamp: u32,
}

#[derive(Clone, Copy)]
enum ZoneOrder<'a> {
    Base(&'a [PlacedLoc]),
    Overlay(&'a [LocObj]),
}

impl ZoneOrder<'_> {
    fn len(self) -> usize {
        match self {
            Self::Base(locs) => locs.len(),
            Self::Overlay(locs) => locs.len(),
        }
    }

    fn get(self, index: usize) -> Option<LocObj> {
        match self {
            Self::Base(locs) => locs.get(index).map(|loc| LocObj::Placed(loc.id)),
            Self::Overlay(locs) => locs.get(index).copied(),
        }
    }

    fn position(self, obj: LocObj) -> Option<usize> {
        (0..self.len()).find(|&index| self.get(index) == Some(obj))
    }
}

/// Copy-on-write location objects and ordered zone lists for one interpreter path.
///
/// The overlay has no bot-owned or cross-entry state. Its vector capacities are available through
/// [`WorldOverlay::owned_bytes`] for the entry memory bound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldOverlay {
    objects: Vec<ObjectEntry>,
    zones: Vec<ZoneList>,
    created: u32,
    loc_duration: LocDuration,
}

impl WorldOverlay {
    /// Create a location overlay using `profile`'s location-duration policy.
    pub fn with_profile(profile: EngineProfile) -> Self {
        Self {
            objects: Vec::new(),
            zones: Vec::new(),
            created: 0,
            loc_duration: profile.loc_duration,
        }
    }
}

impl Default for WorldOverlay {
    fn default() -> Self {
        Self::with_profile(EngineProfile::R289)
    }
}
