use super::life::{age_result, record_from_placed, validate_world_zone, validate_zone_key, Aging};
use super::{
    ByteBudget, LocInfo, LocObj, LocRecord, ObjectEntry, World, WorldError, WorldOverlay, ZoneKey,
    ZoneList, ZoneOrder,
};
use crate::{Coord, Ticks};

impl WorldOverlay {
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

    pub(super) fn ensure_zone_known(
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

    pub(super) fn ensure_zone_known_after_age(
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

    pub(super) fn fixed_tile(&self, w: &dyn World, obj: LocObj) -> Result<Coord, WorldError> {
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

    pub(super) fn record(&self, w: &dyn World, obj: LocObj) -> Result<LocRecord, WorldError> {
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

    pub(super) fn ensure_record_cached(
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

    pub(super) fn insert_record(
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

    pub(super) fn zone_order<'a>(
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

    pub(super) fn ensure_zone_cached(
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

    pub(super) fn next_stamp(&self, zone: ZoneKey) -> Result<u32, WorldError> {
        self.stamp(zone)
            .checked_add(1)
            .ok_or(WorldError::ListStampExhausted { zone })
    }

    fn object_index(&self, obj: LocObj) -> Option<usize> {
        self.objects
            .binary_search_by_key(&obj, |entry| entry.obj)
            .ok()
    }

    pub(super) fn zone_index(&self, zone: ZoneKey) -> Option<usize> {
        self.zones
            .binary_search_by_key(&zone, |entry| entry.key)
            .ok()
    }
}
