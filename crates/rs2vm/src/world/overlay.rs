use super::life::{
    age_result, exact_ticks, expiry_changes_zone, loc_shape_layer, move_to_end, validate_angle,
    validate_coord, validate_duration_policy, validate_loc_type, validate_positive_duration, Aging,
};
use super::{
    ByteBudget, Life, LocInfo, LocObj, LocRecord, World, WorldError, WorldOverlay, ZoneKey,
};
use crate::profile::LocDuration;
use crate::{Coord, LocTypeId, Ticks};

impl WorldOverlay {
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

        self.create_location(
            w,
            zone,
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
        )
    }

    fn create_location(
        &mut self,
        w: &dyn World,
        zone: ZoneKey,
        record: LocRecord,
        budget: &mut ByteBudget,
    ) -> Result<LocObj, WorldError> {
        let id = self.created;
        let next_created = id.checked_add(1).ok_or(WorldError::CreatedIdExhausted)?;
        let next_stamp = self.next_stamp(zone)?;
        let zone_index = self.ensure_zone_cached(w, zone, budget)?;
        let obj = LocObj::Created(id);
        self.insert_record(obj, record, budget)?;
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
        self.expire_zone_stamps(w, elapsed, budget)?;
        self.age_remaining(elapsed)?;
        Ok(())
    }

    fn expire_zone_stamps(
        &mut self,
        w: &dyn World,
        elapsed: Ticks,
        budget: &mut ByteBudget,
    ) -> Result<(), WorldError> {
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
        Ok(())
    }

    fn age_remaining(&mut self, elapsed: Ticks) -> Result<(), WorldError> {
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

    /// World.changeLoc and Zone.changeLoc define these active, life, and list transitions
    /// (`src/engine/World.ts:1365-1400`, `src/engine/zone/Zone.ts:243-264`).
    fn change_existing(
        &mut self,
        w: &dyn World,
        obj: LocObj,
        info: LocInfo,
        life: Option<Ticks>,
        budget: &mut ByteBudget,
    ) -> Result<(), WorldError> {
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

    /// Loc.turn delegates each expiry to World according to lifecycle and active state
    /// (`src/engine/entity/Loc.ts:54-73`, `src/engine/World.ts:1442-1461`).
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
            Life::Despawn if record.active => self.despawn(index, obj, zone)?,
            _ => self.objects[index].record.left = None,
        }
        Ok(())
    }

    fn despawn(&mut self, index: usize, obj: LocObj, zone: ZoneKey) -> Result<(), WorldError> {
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
        Ok(())
    }
}
