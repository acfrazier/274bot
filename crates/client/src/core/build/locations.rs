use super::*;

impl ClientBuild {
    pub(crate) fn load_locations_region(
        &mut self,
        scene: &mut LocScene<'_>,
        collisions: &mut [Arc<CollisionMap>; 4],
        src: &[u8],
        chunk: RegionChunk,
    ) {
        let decoded = visit_locations(src, |placement| {
            let Some(placed) = Self::region_instance(scene.cache, placement, chunk) else {
                return;
            };
            let collision_level = if scene.mapl[1][placed.x as usize][placed.z as usize] as i32
                & MapFlag::LINK_BELOW
                != 0
            {
                chunk.level as i32 - 1
            } else {
                chunk.level as i32
            };
            let collision = if collision_level >= 0 {
                Some(Arc::make_mut(&mut collisions[collision_level as usize]))
            } else {
                None
            };
            self.add_loc(scene, collision, placed);
        });
        debug_assert!(decoded.is_ok(), "prepared location record must be valid");
    }

    fn region_instance(
        cache: &Cache,
        placement: crate::map_cache::LocPlacement,
        chunk: RegionChunk,
    ) -> Option<LocInstance> {
        let RegionChunk {
            level,
            destination_x,
            destination_z,
            source_level,
            source_x,
            source_z,
            rotation,
        } = chunk;
        let source_tile_x = i32::from(placement.x);
        let source_tile_z = i32::from(placement.z);
        if i32::from(placement.plane) != source_level
            || !(source_x..source_x + 8).contains(&source_tile_x)
            || !(source_z..source_z + 8).contains(&source_tile_z)
        {
            return None;
        }
        let id = i32::try_from(placement.id).ok()?;
        let (x, z) =
            Self::rotate_location_point(cache, placement, source_tile_x, source_tile_z, rotation)?;
        let x = x + destination_x;
        let z = z + destination_z;
        if !(1..BuildArea::SIZE - 1).contains(&x) || !(1..BuildArea::SIZE - 1).contains(&z) {
            return None;
        }
        Some(LocInstance {
            level: level as i32,
            x,
            z,
            id,
            shape: i32::from(placement.shape),
            angle: (i32::from(placement.rotation) + rotation) & 3,
        })
    }

    fn rotate_location_point(
        cache: &Cache,
        placement: crate::map_cache::LocPlacement,
        source_tile_x: i32,
        source_tile_z: i32,
        rotation: i32,
    ) -> Option<(i32, i32)> {
        let loc = cache.loc(i32::try_from(placement.id).ok()? as usize);
        let (width, length) = if placement.rotation & 1 == 0 {
            (loc.width, loc.length)
        } else {
            (loc.length, loc.width)
        };
        let (mut x, mut z) =
            Self::rotate_region_point(source_tile_x & 7, source_tile_z & 7, rotation);
        match rotation & 3 {
            1 => z -= width - 1,
            2 => {
                x -= width - 1;
                z -= length - 1;
            }
            3 => x -= length - 1,
            _ => {}
        }
        Some((x, z))
    }

    pub fn change_loc_available(cache: &Cache, id: i32, mut shape: i32) -> bool {
        if shape == 11 {
            shape = 10;
        }
        if (5..=8).contains(&shape) {
            shape = 4;
        }
        cache.loc(id as usize).check_model(shape)
    }
}
