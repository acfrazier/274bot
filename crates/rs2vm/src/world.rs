//! Base world access and path-local location state for the interpreter.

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

// Choose the whole next buffer before allocation. Geometric growth avoids
// reallocating on each push; reserve_exact keeps that charged capacity explicit.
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Aging {
    Keep(Ticks),
    Uncertain(Ticks),
    Expired,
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

impl Default for WorldOverlay {
    fn default() -> Self {
        Self::with_profile(EngineProfile::R289)
    }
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

    fn loc_life(&self, tile: Coord, duration: i32) -> Result<Option<Ticks>, WorldError> {
        validate_duration_policy(duration, self.loc_duration)?;
        match (duration, self.loc_duration) {
            (0, LocDuration::ZeroInInstance { min_x }) if tile.x() >= min_x => Ok(None),
            (0, _) => Err(WorldError::InvalidDuration { value: duration }),
            (positive, _) => Ok(Some(exact_ticks(positive))),
        }
    }
    /// Add a location or change the first location on `tile` with the layer of `info.shape`.
    ///
    /// The search follows the zone's current list order and includes inactive placed locations.
    /// Mirrors `src/engine/script/handlers/LocOps.ts:18-42` and the unsafe ordered search in
    /// `src/engine/zone/Zone.ts:508-514`.
    /// Zero is permanent only when the selected profile allows it at `tile`.
    pub fn loc_add(
        &mut self,
        w: &dyn World,
        tile: Coord,
        info: LocInfo,
        duration: i32,
    ) -> Result<LocObj, WorldError> {
        self.loc_add_bounded(w, tile, info, duration, &mut ByteBudget::unlimited())
    }

    pub(crate) fn loc_add_bounded(
        &mut self,
        w: &dyn World,
        tile: Coord,
        info: LocInfo,
        duration: i32,
        budget: &mut ByteBudget,
    ) -> Result<LocObj, WorldError> {
        validate_coord(tile)?;
        validate_loc_type(info.ty)?;
        validate_angle(info.angle)?;
        let layer = loc_shape_layer(info.shape)?;
        let life = self.loc_life(tile, duration)?;

        let zone = ZoneKey::of(tile);
        let order = self.zone_order(w, zone)?;
        self.ensure_zone_known(w, zone, order)?;
        let mut found = None;
        for index in 0..order.len() {
            let obj = order
                .get(index)
                .ok_or(WorldError::InvalidWorldZoneList { zone })?;
            let record = self.record(w, obj)?;
            if record.tile == tile && record.layer == layer {
                found = Some(obj);
                break;
            }
        }
        if let Some(obj) = found {
            self.change_existing(w, obj, info, life, budget)?;
            return Ok(obj);
        }

        let id = self.created;
        let next_created = id.checked_add(1).ok_or(WorldError::CreatedIdExhausted)?;
        let next_stamp = self.next_stamp(zone)?;
        let zone_index = self.ensure_zone_cached(w, zone, budget)?;
        let obj = LocObj::Created(id);
        self.insert_record(
            obj,
            LocRecord {
                tile,
                layer,
                life: Life::Despawn,
                base: info,
                cur: info,
                active: true,
                left: life,
                unknown: false,
            },
            budget,
        )?;
        budget.reserve(&mut self.zones[zone_index].order, 1)?;
        self.zones[zone_index].order.push(obj);
        self.zones[zone_index].stamp = next_stamp;
        self.created = next_created;
        Ok(obj)
    }

    /// Change the type of one object while preserving its current shape and angle.
    /// A zero duration uses the selected profile's rule at the object's fixed tile.
    pub fn loc_change(
        &mut self,
        w: &dyn World,
        obj: LocObj,
        ty: LocTypeId,
        duration: i32,
    ) -> Result<(), WorldError> {
        self.loc_change_bounded(w, obj, ty, duration, &mut ByteBudget::unlimited())
            .map(|_| ())
    }

    pub(crate) fn loc_change_bounded(
        &mut self,
        w: &dyn World,
        obj: LocObj,
        ty: LocTypeId,
        duration: i32,
        budget: &mut ByteBudget,
    ) -> Result<(LocInfo, Coord), WorldError> {
        validate_duration_policy(duration, self.loc_duration)?;
        let life = if duration == 0 {
            self.loc_life(self.fixed_tile(w, obj)?, duration)?
        } else {
            Some(exact_ticks(duration))
        };
        validate_loc_type(ty)?;
        let previous = self.record(w, obj)?;
        let mut info = previous.cur;
        info.ty = ty;
        if !matches!(obj, LocObj::Created(_)) || previous.active {
            self.change_existing(w, obj, info, life, budget)?;
        }
        Ok((info, previous.tile))
    }

    /// Delete an active object, or do nothing when the object is already inactive.
    /// Mirrors `src/engine/World.ts:1417-1439` and `src/engine/zone/Zone.ts:266-281`.
    pub fn loc_del(&mut self, w: &dyn World, obj: LocObj, duration: i32) -> Result<(), WorldError> {
        self.loc_del_bounded(w, obj, duration, &mut ByteBudget::unlimited())
            .map(|_| ())
    }

    pub(crate) fn loc_del_bounded(
        &mut self,
        w: &dyn World,
        obj: LocObj,
        duration: i32,
        budget: &mut ByteBudget,
    ) -> Result<(LocInfo, Coord), WorldError> {
        validate_positive_duration(duration)?;
        let record = self.record(w, obj)?;
        if !record.active {
            return Ok((record.cur, record.tile));
        }

        let zone = ZoneKey::of(record.tile);
        let order = self.zone_order(w, zone)?;
        self.ensure_zone_known(w, zone, order)?;
        if order.position(obj).is_none() {
            return Err(WorldError::ObjectNotInZone { obj, zone });
        }
        let next_stamp = self.next_stamp(zone)?;
        let zone_index = self.ensure_zone_cached(w, zone, budget)?;
        let object_index = self.ensure_record_cached(w, obj, budget)?;
        let list = &mut self.zones[zone_index].order;
        let position = list
            .iter()
            .position(|&candidate| candidate == obj)
            .ok_or(WorldError::ObjectNotInZone { obj, zone })?;
        list.remove(position);
        if record.life == Life::Respawn {
            list.push(obj);
        }
        let object = &mut self.objects[object_index].record;
        object.active = false;
        object.left = if record.life == Life::Respawn {
            Some(exact_ticks(duration))
        } else {
            None
        };
        self.zones[zone_index].stamp = next_stamp;
        Ok((record.cur, record.tile))
    }

    /// Find the first active object of `ty` on `tile` in current zone-list order.
    /// Mirrors `src/engine/script/handlers/LocOps.ts:79-94` and `src/engine/zone/Zone.ts:283-290`.
    pub fn loc_find(
        &self,
        w: &dyn World,
        tile: Coord,
        ty: LocTypeId,
    ) -> Result<Option<LocObj>, WorldError> {
        validate_loc_type(ty)?;
        validate_coord(tile)?;
        let zone = ZoneKey::of(tile);
        let order = self.zone_order(w, zone)?;
        self.ensure_zone_known(w, zone, order)?;
        for index in 0..order.len() {
            let obj = order
                .get(index)
                .ok_or(WorldError::InvalidWorldZoneList { zone })?;
            let record = self.record(w, obj)?;
            if record.active && record.tile == tile && record.cur.ty == ty {
                return Ok(Some(obj));
            }
        }
        Ok(None)
    }

    /// Return active objects in one zone, from the end of its list to the start.
    /// Mirrors `src/engine/script/handlers/LocOps.ts:96-112` and `src/engine/script/ScriptIterators.ts:377-383`.
    /// `src/engine/zone/Zone.ts:483-489` filters to active objects; `src/datastruct/LinkList.ts:97-109` reverses order.
    pub fn zone_iter(&self, w: &dyn World, zone: ZoneKey) -> Result<Vec<LocObj>, WorldError> {
        self.zone_iter_bounded(w, zone, &mut ByteBudget::unlimited())
    }

    pub(crate) fn zone_iter_bounded(
        &self,
        w: &dyn World,
        zone: ZoneKey,
        budget: &mut ByteBudget,
    ) -> Result<Vec<LocObj>, WorldError> {
        let order = self.zone_order(w, zone)?;
        self.ensure_zone_known(w, zone, order)?;
        budget.charge(order.len().saturating_mul(std::mem::size_of::<LocObj>()))?;
        let mut objects = Vec::with_capacity(order.len());
        for index in (0..order.len()).rev() {
            let obj = order
                .get(index)
                .ok_or(WorldError::InvalidWorldZoneList { zone })?;
            if self.record(w, obj)?.active {
                objects.push(obj);
            }
        }
        Ok(objects)
    }

    /// Read the current type, shape, angle, and activity of one object.
    pub fn read(&self, w: &dyn World, obj: LocObj) -> Result<(LocInfo, bool), WorldError> {
        let record = self.record(w, obj)?;
        Ok((record.cur, record.active))
    }

    /// Read the fixed tile of one object.
    pub fn tile(&self, w: &dyn World, obj: LocObj) -> Result<Coord, WorldError> {
        Ok(self.record(w, obj)?.tile)
    }

    /// Return the current list-change stamp for `zone`, or zero when it has not changed.
    pub fn stamp(&self, zone: ZoneKey) -> u32 {
        self.zone_index(zone)
            .map(|index| self.zones[index].stamp)
            .unwrap_or(0)
    }

    /// Age all location lives by an inclusive elapsed-tick interval.
    ///
    /// An interval that can end a life but cannot prove that it did marks that object unknown.
    /// Later object or zone-list access then returns an unsupported-state error.
    /// Mirrors `src/engine/entity/Loc.ts:54-73` and the zone phase in `src/engine/World.ts:963-970`.
    pub fn age(&mut self, w: &dyn World, elapsed: Ticks) -> Result<(), WorldError> {
        self.age_bounded(w, elapsed, &mut ByteBudget::unlimited())
    }

    pub(crate) fn age_bounded(
        &mut self,
        w: &dyn World,
        elapsed: Ticks,
        budget: &mut ByteBudget,
    ) -> Result<(), WorldError> {
        if elapsed.min > elapsed.max {
            return Err(WorldError::InvalidTickRange {
                min: elapsed.min,
                max: elapsed.max,
            });
        }

        for index in 0..self.objects.len() {
            let record = self.objects[index].record;
            if record.unknown || !matches!(age_result(record.left, elapsed), Some(Aging::Expired)) {
                continue;
            }
            if !expiry_changes_zone(&record) {
                continue;
            }
            let obj = self.objects[index].obj;
            let zone = ZoneKey::of(record.tile);
            let order = self.zone_order(w, zone)?;
            self.ensure_zone_known_after_age(w, zone, order, elapsed)?;
            if order.position(obj).is_none() {
                return Err(WorldError::ObjectNotInZone { obj, zone });
            }
            let mut prior_events = 0u32;
            for prior in &self.objects[..index] {
                if prior.record.unknown
                    || age_result(prior.record.left, elapsed) != Some(Aging::Expired)
                    || !expiry_changes_zone(&prior.record)
                    || ZoneKey::of(prior.record.tile) != zone
                {
                    continue;
                }
                prior_events = prior_events.saturating_add(1);
            }
            if self
                .stamp(zone)
                .checked_add(prior_events)
                .and_then(|stamp| stamp.checked_add(1))
                .is_none()
            {
                return Err(WorldError::ListStampExhausted { zone });
            }
            self.ensure_zone_cached(w, zone, budget)?;
        }

        for index in 0..self.objects.len() {
            let record = self.objects[index].record;
            if record.unknown {
                continue;
            }
            let Some(left) = record.left else {
                continue;
            };
            match age_result(Some(left), elapsed) {
                Some(Aging::Keep(remaining)) => self.objects[index].record.left = Some(remaining),
                Some(Aging::Uncertain(remaining)) => {
                    self.objects[index].record.left = Some(remaining);
                    self.objects[index].record.unknown = true;
                }
                Some(Aging::Expired) => self.expire(index, record)?,
                None => {}
            }
        }
        Ok(())
    }

    /// Return the capacity bytes owned by overlay vectors and copied zone orders.
    ///
    /// This includes the object and zone entry vectors and every nested zone-order vector. It does
    /// not count borrowed world slices or vectors returned to callers by [`WorldOverlay::zone_iter`].
    pub fn owned_bytes(&self) -> usize {
        let mut bytes = self
            .objects
            .capacity()
            .saturating_mul(std::mem::size_of::<ObjectEntry>());
        bytes = bytes.saturating_add(
            self.zones
                .capacity()
                .saturating_mul(std::mem::size_of::<ZoneList>()),
        );
        for zone in &self.zones {
            bytes = bytes.saturating_add(
                zone.order
                    .capacity()
                    .saturating_mul(std::mem::size_of::<LocObj>()),
            );
        }
        bytes
    }

    fn change_existing(
        &mut self,
        w: &dyn World,
        obj: LocObj,
        info: LocInfo,
        life: Option<Ticks>,
        budget: &mut ByteBudget,
    ) -> Result<(), WorldError> {
        // World.changeLoc and Zone.changeLoc define these active, life, and list transitions
        // (`src/engine/World.ts:1365-1400`, `src/engine/zone/Zone.ts:243-264`).
        let previous = self.record(w, obj)?;
        if matches!(obj, LocObj::Created(_)) && !previous.active {
            return Ok(());
        }
        let zone = ZoneKey::of(previous.tile);
        let order = self.zone_order(w, zone)?;
        self.ensure_zone_known(w, zone, order)?;
        if order.position(obj).is_none() {
            return Err(WorldError::ObjectNotInZone { obj, zone });
        }
        let next_stamp = self.next_stamp(zone)?;
        let zone_index = self.ensure_zone_cached(w, zone, budget)?;
        let object_index = self.ensure_record_cached(w, obj, budget)?;
        let record = &mut self.objects[object_index].record;
        record.cur = info;
        record.active = true;
        record.left = if record.life == Life::Despawn || record.cur != record.base {
            life
        } else {
            None
        };
        move_to_end(&mut self.zones[zone_index].order, obj);
        self.zones[zone_index].stamp = next_stamp;
        Ok(())
    }

    // Loc.turn delegates each expiry to World according to lifecycle and active state
    // (`src/engine/entity/Loc.ts:54-73`, `src/engine/World.ts:1442-1461`).
    fn expire(&mut self, index: usize, record: LocRecord) -> Result<(), WorldError> {
        let obj = self.objects[index].obj;
        let zone = ZoneKey::of(record.tile);
        match record.life {
            Life::Respawn if !record.active => {
                let stamp = self.next_stamp(zone)?;
                let zone_index = self
                    .zone_index(zone)
                    .ok_or(WorldError::ObjectNotInZone { obj, zone })?;
                let current = &mut self.objects[index].record;
                current.cur = current.base;
                current.active = true;
                current.left = None;
                self.zones[zone_index].stamp = stamp;
            }
            Life::Respawn if record.cur != record.base => {
                let stamp = self.next_stamp(zone)?;
                let zone_index = self
                    .zone_index(zone)
                    .ok_or(WorldError::ObjectNotInZone { obj, zone })?;
                move_to_end(&mut self.zones[zone_index].order, obj);
                let current = &mut self.objects[index].record;
                current.cur = current.base;
                current.active = true;
                current.left = None;
                self.zones[zone_index].stamp = stamp;
            }
            Life::Despawn if record.active => {
                let stamp = self.next_stamp(zone)?;
                let zone_index = self
                    .zone_index(zone)
                    .ok_or(WorldError::ObjectNotInZone { obj, zone })?;
                let position = self.zones[zone_index]
                    .order
                    .iter()
                    .position(|&candidate| candidate == obj)
                    .ok_or(WorldError::ObjectNotInZone { obj, zone })?;
                self.zones[zone_index].order.remove(position);
                let current = &mut self.objects[index].record;
                current.active = false;
                current.left = None;
                self.zones[zone_index].stamp = stamp;
            }
            _ => self.objects[index].record.left = None,
        }
        Ok(())
    }

    fn ensure_zone_known(
        &self,
        w: &dyn World,
        zone: ZoneKey,
        order: ZoneOrder<'_>,
    ) -> Result<(), WorldError> {
        for index in 0..order.len() {
            let obj = order
                .get(index)
                .ok_or(WorldError::InvalidWorldZoneList { zone })?;
            match self.record(w, obj) {
                Ok(_) => {}
                Err(WorldError::UnknownLifeState { .. }) => {
                    return Err(WorldError::UnknownZoneState { zone });
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn ensure_zone_known_after_age(
        &self,
        w: &dyn World,
        zone: ZoneKey,
        order: ZoneOrder<'_>,
        elapsed: Ticks,
    ) -> Result<(), WorldError> {
        for index in 0..order.len() {
            let obj = order
                .get(index)
                .ok_or(WorldError::InvalidWorldZoneList { zone })?;
            let record = match self.record(w, obj) {
                Ok(record) => record,
                Err(WorldError::UnknownLifeState { .. }) => {
                    return Err(WorldError::UnknownZoneState { zone });
                }
                Err(error) => return Err(error),
            };
            if matches!(age_result(record.left, elapsed), Some(Aging::Uncertain(_))) {
                return Err(WorldError::UnknownZoneState { zone });
            }
        }
        Ok(())
    }

    fn fixed_tile(&self, w: &dyn World, obj: LocObj) -> Result<Coord, WorldError> {
        if let Some(index) = self.object_index(obj) {
            return Ok(self.objects[index].record.tile);
        }
        match obj {
            LocObj::Placed(id) => {
                let placement = w
                    .placed_loc(id)
                    .ok_or(WorldError::MissingPlacedObject { obj })?;
                if placement.id != id {
                    return Err(WorldError::InvalidWorldPlacement { id });
                }
                Ok(record_from_placed(placement)?.tile)
            }
            LocObj::Created(_) => Err(WorldError::MissingCreatedObject { obj }),
        }
    }

    fn record(&self, w: &dyn World, obj: LocObj) -> Result<LocRecord, WorldError> {
        if let Some(index) = self.object_index(obj) {
            let record = self.objects[index].record;
            if record.unknown {
                return Err(WorldError::UnknownLifeState { obj });
            }
            return Ok(record);
        }
        match obj {
            LocObj::Placed(id) => {
                let placement = w
                    .placed_loc(id)
                    .ok_or(WorldError::MissingPlacedObject { obj })?;
                if placement.id != id {
                    return Err(WorldError::InvalidWorldPlacement { id });
                }
                Ok(record_from_placed(placement)?)
            }
            LocObj::Created(_) => Err(WorldError::MissingCreatedObject { obj }),
        }
    }

    fn ensure_record_cached(
        &mut self,
        w: &dyn World,
        obj: LocObj,
        budget: &mut ByteBudget,
    ) -> Result<usize, WorldError> {
        if let Some(index) = self.object_index(obj) {
            if self.objects[index].record.unknown {
                return Err(WorldError::UnknownLifeState { obj });
            }
            return Ok(index);
        }
        let record = match obj {
            LocObj::Placed(id) => {
                let placement = w
                    .placed_loc(id)
                    .ok_or(WorldError::MissingPlacedObject { obj })?;
                if placement.id != id {
                    return Err(WorldError::InvalidWorldPlacement { id });
                }
                record_from_placed(placement)?
            }
            LocObj::Created(_) => return Err(WorldError::MissingCreatedObject { obj }),
        };
        self.insert_record(obj, record, budget)
    }

    fn insert_record(
        &mut self,
        obj: LocObj,
        record: LocRecord,
        budget: &mut ByteBudget,
    ) -> Result<usize, WorldError> {
        match self.objects.binary_search_by_key(&obj, |entry| entry.obj) {
            Ok(index) => {
                self.objects[index].record = record;
                Ok(index)
            }
            Err(index) => {
                budget.reserve(&mut self.objects, 1)?;
                self.objects.insert(index, ObjectEntry { obj, record });
                Ok(index)
            }
        }
    }

    fn zone_order<'a>(
        &'a self,
        w: &'a dyn World,
        zone: ZoneKey,
    ) -> Result<ZoneOrder<'a>, WorldError> {
        validate_zone_key(zone)?;
        if let Some(index) = self.zone_index(zone) {
            return Ok(ZoneOrder::Overlay(&self.zones[index].order));
        }
        let placements = w.zone_locs(zone);
        validate_world_zone(zone, placements)?;
        Ok(ZoneOrder::Base(placements))
    }

    fn ensure_zone_cached(
        &mut self,
        w: &dyn World,
        zone: ZoneKey,
        budget: &mut ByteBudget,
    ) -> Result<usize, WorldError> {
        if let Some(index) = self.zone_index(zone) {
            return Ok(index);
        }
        validate_zone_key(zone)?;
        let placements = w.zone_locs(zone);
        validate_world_zone(zone, placements)?;
        budget.charge(
            placements
                .len()
                .saturating_mul(std::mem::size_of::<LocObj>()),
        )?;
        let mut order = Vec::with_capacity(placements.len());
        for placement in placements {
            order.push(LocObj::Placed(placement.id));
        }
        let entry = ZoneList {
            key: zone,
            order,
            stamp: 0,
        };
        let index = match self.zones.binary_search_by_key(&zone, |item| item.key) {
            Ok(index) => index,
            Err(index) => {
                budget.reserve(&mut self.zones, 1)?;
                self.zones.insert(index, entry);
                index
            }
        };
        Ok(index)
    }

    fn next_stamp(&self, zone: ZoneKey) -> Result<u32, WorldError> {
        self.stamp(zone)
            .checked_add(1)
            .ok_or(WorldError::ListStampExhausted { zone })
    }

    fn object_index(&self, obj: LocObj) -> Option<usize> {
        self.objects
            .binary_search_by_key(&obj, |entry| entry.obj)
            .ok()
    }

    fn zone_index(&self, zone: ZoneKey) -> Option<usize> {
        self.zones
            .binary_search_by_key(&zone, |entry| entry.key)
            .ok()
    }
}

// The script validator accepts packed coordinates in 0..=i32::MAX
// (`src/engine/script/ScriptValidators.ts:94-100`); CoordGrid unpacks their fields
// (`src/engine/CoordGrid.ts:129-133`).
fn validate_coord(coord: Coord) -> Result<(), WorldError> {
    if coord.0 < 0 {
        return Err(WorldError::InvalidCoordinate { value: coord.0 });
    }
    Ok(())
}

// Loc packs a 14-bit type id (`src/engine/entity/Loc.ts:20-24`). The command validator also checks
// the selected pack's type count (`src/engine/script/ScriptValidators.ts:106`).
fn validate_loc_type(ty: LocTypeId) -> Result<(), WorldError> {
    if !(0..=0x3fff).contains(&ty.0) {
        return Err(WorldError::InvalidLocType { value: ty.0 });
    }
    Ok(())
}

fn validate_angle(angle: u8) -> Result<(), WorldError> {
    if angle > 3 {
        return Err(WorldError::InvalidLocAngle { value: angle });
    }
    Ok(())
}

// Matches src/engine/routefinder/flags.ts:120-150.
fn loc_shape_layer(shape: u8) -> Result<u8, WorldError> {
    match shape {
        0..=3 => Ok(0),
        4..=8 => Ok(1),
        9..=21 => Ok(2),
        22 => Ok(3),
        _ => Err(WorldError::InvalidLocShape { value: shape }),
    }
}

fn validate_loc_info(info: LocInfo) -> Result<u8, WorldError> {
    validate_loc_type(info.ty)?;
    validate_angle(info.angle)?;
    loc_shape_layer(info.shape)
}

// R377's LOC_ADD and LOC_CHANGE handlers allow zero only at instance coordinates
// (`src/engine/script/handlers/LocOps.ts:26-27,64-65`, `src/engine/CoordGrid.ts:24-27`).
fn validate_duration_policy(duration: i32, policy: LocDuration) -> Result<(), WorldError> {
    if duration < 0 || (duration == 0 && policy == LocDuration::Positive) {
        return Err(WorldError::InvalidDuration { value: duration });
    }
    Ok(())
}

// LOC_DEL keeps the positive duration validator (`src/engine/script/handlers/LocOps.ts:74-76`).
fn validate_positive_duration(duration: i32) -> Result<(), WorldError> {
    if duration < 1 {
        return Err(WorldError::InvalidDuration { value: duration });
    }
    Ok(())
}

fn validate_zone_key(zone: ZoneKey) -> Result<(), WorldError> {
    if !(0..=2047).contains(&zone.x)
        || !(0..=2047).contains(&zone.z)
        || !(0..=3).contains(&zone.level)
    {
        return Err(WorldError::InvalidZoneKey { zone });
    }
    Ok(())
}

fn validate_world_zone(zone: ZoneKey, placements: &[PlacedLoc]) -> Result<(), WorldError> {
    for (index, placement) in placements.iter().enumerate() {
        if validate_coord(placement.tile).is_err()
            || ZoneKey::of(placement.tile) != zone
            || validate_loc_info(placement.info).is_err()
        {
            return Err(WorldError::InvalidWorldPlacement { id: placement.id });
        }
        if placements[..index]
            .iter()
            .any(|previous| previous.id == placement.id)
        {
            return Err(WorldError::DuplicatePlacedId { id: placement.id });
        }
    }
    Ok(())
}

fn record_from_placed(placement: PlacedLoc) -> Result<LocRecord, WorldError> {
    let layer = validate_loc_info(placement.info)
        .map_err(|_| WorldError::InvalidWorldPlacement { id: placement.id })?;
    validate_coord(placement.tile)
        .map_err(|_| WorldError::InvalidWorldPlacement { id: placement.id })?;
    Ok(LocRecord {
        tile: placement.tile,
        layer,
        life: Life::Respawn,
        base: placement.info,
        cur: placement.info,
        active: true,
        left: None,
        unknown: false,
    })
}

fn exact_ticks(duration: i32) -> Ticks {
    let ticks = duration as u32;
    Ticks {
        min: ticks,
        max: ticks,
    }
}

// Entity stores at least one tick and World decrements life in the zone phase
// (`src/engine/entity/Entity.ts:36-43`, `src/engine/World.ts:963-970`).
fn age_result(left: Option<Ticks>, elapsed: Ticks) -> Option<Aging> {
    let left = left?;
    if left.min > left.max {
        return None;
    }
    let remaining = Ticks {
        min: left.min.saturating_sub(elapsed.max),
        max: left.max.saturating_sub(elapsed.min),
    };
    if remaining.max == 0 {
        Some(Aging::Expired)
    } else if remaining.min == 0 {
        Some(Aging::Uncertain(remaining))
    } else {
        Some(Aging::Keep(remaining))
    }
}

fn expiry_changes_zone(record: &LocRecord) -> bool {
    match record.life {
        Life::Respawn => !record.active || record.cur != record.base,
        Life::Despawn => record.active,
    }
}

fn move_to_end(order: &mut Vec<LocObj>, obj: LocObj) {
    if let Some(position) = order.iter().position(|&candidate| candidate == obj) {
        let moved = order.remove(position);
        order.push(moved);
    }
}

