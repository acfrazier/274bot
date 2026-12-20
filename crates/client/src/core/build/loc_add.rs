use super::*;

impl ClientBuild {
    pub(super) fn add_loc(
        &mut self,
        scene: &mut LocScene<'_>,
        mut collision: Option<&mut CollisionMap>,
        placed: LocInstance,
    ) {
        let level = placed.level;
        let x = placed.x;
        let z = placed.z;
        if self.low_mem {
            if scene.mapl[level as usize][x as usize][z as usize] as i32
                & MapFlag::FORCE_HIGH_DETAIL
                != 0
            {
                return;
            }
            if Self::get_vis_below_level(scene.mapl, level, x, z) != self.minusedlevel {
                return;
            }
        }
        let mut prepared = PreparedLoc::new_add(scene.cache, placed, scene.groundh);
        match placed.shape {
            LocShape::GROUND_DECOR => self.add_ground_decor(scene, &mut prepared, &mut collision),
            LocShape::CENTREPIECE_STRAIGHT | LocShape::CENTREPIECE_DIAGONAL => {
                self.add_centrepiece(scene, &prepared, &mut collision)
            }
            shape if shape >= LocShape::ROOF_STRAIGHT => {
                self.add_roof(scene, &prepared, &mut collision)
            }
            LocShape::WALL_STRAIGHT
            | LocShape::WALL_DIAGONAL_CORNER
            | LocShape::WALL_SQUARE_CORNER => self.add_wall_loc(scene, &prepared, &mut collision),
            LocShape::WALL_L => self.add_l_wall(scene, &prepared, &mut collision),
            LocShape::WALL_DIAGONAL => self.add_diagonal_wall(scene, &prepared, &mut collision),
            _ => self.add_wall_decor(scene, &mut prepared),
        }
    }

    fn add_ground_decor(
        &mut self,
        scene: &mut LocScene<'_>,
        prepared: &mut PreparedLoc,
        collision: &mut Option<&mut CollisionMap>,
    ) {
        let loc = prepared.loc(scene.cache);
        if !self.low_mem || loc.active || loc.forcedecor {
            if prepared.available(scene.cache, LocShape::GROUND_DECOR, prepared.instance.angle) {
                scene.world.set_ground_decor(
                    prepared.instance.level,
                    prepared.instance.x,
                    prepared.instance.z,
                    &prepared.placement,
                );
            }
            if loc.blockwalk && loc.active {
                if let Some(cmap) = collision.as_mut() {
                    cmap.block_ground(prepared.instance.x, prepared.instance.z);
                }
            }
        }
    }

    fn add_centrepiece(
        &mut self,
        scene: &mut LocScene<'_>,
        prepared: &PreparedLoc,
        collision: &mut Option<&mut CollisionMap>,
    ) {
        let loc = prepared.loc(scene.cache);
        let footprint = prepared.footprint(scene.cache);
        if prepared.available(scene.cache, 10, prepared.instance.angle)
            && scene.world.add_scenery(
                prepared.instance.level,
                prepared.instance.x,
                prepared.instance.z,
                footprint,
                &prepared.placement,
            )
            && self.compute_shadows
            && loc.shadow
        {
            self.add_centrepiece_shadow(scene, prepared, footprint);
        }
        add_loc_collision(collision, prepared.instance, loc);
    }

    fn add_centrepiece_shadow(
        &mut self,
        scene: &LocScene<'_>,
        prepared: &PreparedLoc,
        footprint: SceneryFootprint,
    ) {
        let loc = prepared.loc(scene.cache);
        let radius = loc
            .get_model(
                scene.cache,
                10,
                prepared.instance.angle,
                prepared.placement.heights,
                -1,
            )
            .map(|m| m.radius);
        if let Some(radius) = radius {
            let mut shade = radius / 4;
            if shade > 30 {
                shade = 30;
            }
            for dx in 0..=footprint.width {
                for dz in 0..=footprint.length {
                    let sx = prepared.instance.x + dx;
                    let sz = prepared.instance.z + dz;
                    if (1..=BuildArea::SIZE).contains(&sx)
                        && (1..=BuildArea::SIZE).contains(&sz)
                        && shade
                            > self.shadow[prepared.instance.level as usize][sx as usize]
                                [sz as usize] as i32
                    {
                        self.shadow[prepared.instance.level as usize][sx as usize][sz as usize] =
                            shade as u8;
                    }
                }
            }
        }
    }

    fn add_roof(
        &mut self,
        scene: &mut LocScene<'_>,
        prepared: &PreparedLoc,
        collision: &mut Option<&mut CollisionMap>,
    ) {
        let loc = prepared.loc(scene.cache);
        if prepared.available(
            scene.cache,
            prepared.instance.shape,
            prepared.instance.angle,
        ) {
            scene.world.add_scenery(
                prepared.instance.level,
                prepared.instance.x,
                prepared.instance.z,
                SceneryFootprint::SINGLE_TILE,
                &prepared.placement,
            );
        }
        if (LocShape::ROOF_STRAIGHT..=LocShape::ROOF_FLAT).contains(&prepared.instance.shape)
            && prepared.instance.shape != LocShape::ROOF_DIAGONAL_WITH_ROOFEDGE
            && prepared.instance.level > 0
        {
            self.mapo[prepared.instance.level as usize][prepared.instance.x as usize]
                [prepared.instance.z as usize] |= 0x924;
        }
        add_loc_collision(collision, prepared.instance, loc);
    }

    fn add_wall_loc(
        &mut self,
        scene: &mut LocScene<'_>,
        prepared: &PreparedLoc,
        collision: &mut Option<&mut CollisionMap>,
    ) {
        match prepared.instance.shape {
            LocShape::WALL_STRAIGHT => self.add_straight_wall(scene, prepared, collision),
            LocShape::WALL_DIAGONAL_CORNER | LocShape::WALL_SQUARE_CORNER => {
                self.add_square_wall(scene, prepared, collision)
            }
            _ => {}
        }
    }

    fn add_straight_wall(
        &mut self,
        scene: &mut LocScene<'_>,
        prepared: &PreparedLoc,
        collision: &mut Option<&mut CollisionMap>,
    ) {
        let loc = prepared.loc(scene.cache);
        let level = prepared.instance.level;
        let x = prepared.instance.x;
        let z = prepared.instance.z;
        let angle = prepared.instance.angle;
        if prepared.available(scene.cache, LocShape::WALL_STRAIGHT, angle) {
            scene
                .world
                .set_wall(level, x, z, WSHAPE0[angle as usize], 0, &prepared.placement);
        }
        self.straight_wall_marks(level, x, z, angle, loc);
        add_wall_collision(collision, prepared.instance, loc);
        if loc.wallwidth != 16 {
            scene.world.move_decor(level, x, z, loc.wallwidth);
        }
    }

    fn straight_wall_marks(&mut self, level: i32, x: i32, z: i32, angle: i32, loc: &LocType) {
        self.straight_wall_shadow(level, x, z, angle, loc);
        self.straight_wall_occlude(level, x, z, angle, loc);
    }

    fn straight_wall_shadow(&mut self, level: i32, x: i32, z: i32, angle: i32, loc: &LocType) {
        if !loc.shadow {
            return;
        }
        match angle {
            LocAngle::WEST => {
                self.shadow[level as usize][x as usize][z as usize] = 50;
                self.shadow[level as usize][x as usize][(z + 1) as usize] = 50;
            }
            LocAngle::NORTH => {
                self.shadow[level as usize][x as usize][(z + 1) as usize] = 50;
                self.shadow[level as usize][(x + 1) as usize][(z + 1) as usize] = 50;
            }
            LocAngle::EAST => {
                self.shadow[level as usize][(x + 1) as usize][z as usize] = 50;
                self.shadow[level as usize][(x + 1) as usize][(z + 1) as usize] = 50;
            }
            LocAngle::SOUTH => {
                self.shadow[level as usize][x as usize][z as usize] = 50;
                self.shadow[level as usize][(x + 1) as usize][z as usize] = 50;
            }
            _ => {}
        }
    }

    fn straight_wall_occlude(&mut self, level: i32, x: i32, z: i32, angle: i32, loc: &LocType) {
        if !loc.occlude {
            return;
        }
        let (ox, oz, bits) = match angle {
            LocAngle::WEST => (x, z, 0x249),
            LocAngle::NORTH => (x, z + 1, 0x492),
            LocAngle::EAST => (x + 1, z, 0x249),
            LocAngle::SOUTH => (x, z, 0x492),
            _ => return,
        };
        self.mapo[level as usize][ox as usize][oz as usize] |= bits;
    }

    fn add_square_wall(
        &mut self,
        scene: &mut LocScene<'_>,
        prepared: &PreparedLoc,
        collision: &mut Option<&mut CollisionMap>,
    ) {
        let shape = prepared.instance.shape;
        let loc = prepared.loc(scene.cache);
        let level = prepared.instance.level;
        let x = prepared.instance.x;
        let z = prepared.instance.z;
        let angle = prepared.instance.angle;
        if prepared.available(scene.cache, shape, angle) {
            scene
                .world
                .set_wall(level, x, z, WSHAPE1[angle as usize], 0, &prepared.placement);
        }
        if loc.shadow {
            match angle {
                LocAngle::WEST => {
                    self.shadow[level as usize][x as usize][(z + 1) as usize] = 50;
                }
                LocAngle::NORTH => {
                    self.shadow[level as usize][(x + 1) as usize][(z + 1) as usize] = 50;
                }
                LocAngle::EAST => {
                    self.shadow[level as usize][(x + 1) as usize][z as usize] = 50;
                }
                LocAngle::SOUTH => {
                    self.shadow[level as usize][x as usize][z as usize] = 50;
                }
                _ => {}
            }
        }
        add_wall_collision(collision, prepared.instance, loc);
    }

    fn add_l_wall(
        &mut self,
        scene: &mut LocScene<'_>,
        prepared: &PreparedLoc,
        collision: &mut Option<&mut CollisionMap>,
    ) {
        let loc = prepared.loc(scene.cache);
        let level = prepared.instance.level;
        let x = prepared.instance.x;
        let z = prepared.instance.z;
        let angle = prepared.instance.angle;
        let offset = (angle + 1) & 0x3;
        if prepared.morph
            || loc.get_model_available(2, angle + 4)
            || loc.get_model_available(2, offset)
        {
            scene.world.set_wall(
                level,
                x,
                z,
                WSHAPE0[angle as usize],
                WSHAPE0[offset as usize],
                &prepared.placement,
            );
        }
        if loc.occlude {
            match angle {
                LocAngle::WEST => {
                    self.mapo[level as usize][x as usize][z as usize] |= 0x249;
                    self.mapo[level as usize][x as usize][(z + 1) as usize] |= 0x492;
                }
                LocAngle::NORTH => {
                    self.mapo[level as usize][x as usize][(z + 1) as usize] |= 0x492;
                    self.mapo[level as usize][(x + 1) as usize][z as usize] |= 0x249;
                }
                LocAngle::EAST => {
                    self.mapo[level as usize][(x + 1) as usize][z as usize] |= 0x249;
                    self.mapo[level as usize][x as usize][z as usize] |= 0x492;
                }
                LocAngle::SOUTH => {
                    self.mapo[level as usize][x as usize][z as usize] |= 0x492;
                    self.mapo[level as usize][x as usize][z as usize] |= 0x249;
                }
                _ => {}
            }
        }
        add_wall_collision(collision, prepared.instance, loc);
        if loc.wallwidth != 16 {
            scene.world.move_decor(level, x, z, loc.wallwidth);
        }
    }

    fn add_diagonal_wall(
        &mut self,
        scene: &mut LocScene<'_>,
        prepared: &PreparedLoc,
        collision: &mut Option<&mut CollisionMap>,
    ) {
        let loc = prepared.loc(scene.cache);
        if prepared.available(
            scene.cache,
            LocShape::WALL_DIAGONAL,
            prepared.instance.angle,
        ) {
            scene.world.add_scenery(
                prepared.instance.level,
                prepared.instance.x,
                prepared.instance.z,
                SceneryFootprint::SINGLE_TILE,
                &prepared.placement,
            );
        }
        if loc.blockwalk {
            if let Some(cmap) = collision.as_mut() {
                cmap.add_loc(
                    prepared.instance.x,
                    prepared.instance.z,
                    loc.width,
                    loc.length,
                    prepared.instance.angle,
                    loc.blockrange,
                );
            }
        }
    }

    fn add_wall_decor(&mut self, scene: &mut LocScene<'_>, prepared: &mut PreparedLoc) {
        let loc = prepared.loc(scene.cache);
        prepared.apply_hillskew(loc);
        let available = prepared.available(scene.cache, 4, 0);
        let shape = prepared.instance.shape;
        let angle = prepared.instance.angle;
        let level = prepared.instance.level;
        let x = prepared.instance.x;
        let z = prepared.instance.z;
        match shape {
            LocShape::WALLDECOR_STRAIGHT_NOOFFSET => {
                if available {
                    let decor = DecorGeometry {
                        offset: (0, 0),
                        angle: angle * 512,
                        wshape: WSHAPE0[angle as usize],
                    };
                    scene
                        .world
                        .set_decor(level, x, z, decor, &prepared.placement);
                }
            }
            LocShape::WALLDECOR_STRAIGHT_OFFSET => {
                let mut wallwidth = 16;
                let wall_typecode = scene.world.wall_type(level, x, z);
                if wall_typecode > 0 {
                    wallwidth = scene
                        .cache
                        .loc(((wall_typecode >> 14) & 0x7fff) as usize)
                        .wallwidth;
                }
                if available {
                    let decor = DecorGeometry {
                        offset: (
                            DECORXOF[angle as usize] * wallwidth,
                            DECORZOF[angle as usize] * wallwidth,
                        ),
                        angle: angle * 512,
                        wshape: WSHAPE0[angle as usize],
                    };
                    scene
                        .world
                        .set_decor(level, x, z, decor, &prepared.placement);
                }
            }
            LocShape::WALLDECOR_DIAGONAL_OFFSET if available => {
                scene.world.set_decor(
                    level,
                    x,
                    z,
                    DecorGeometry {
                        offset: (0, 0),
                        angle,
                        wshape: 256,
                    },
                    &prepared.placement,
                );
            }
            LocShape::WALLDECOR_DIAGONAL_NOOFFSET if available => {
                scene.world.set_decor(
                    level,
                    x,
                    z,
                    DecorGeometry {
                        offset: (0, 0),
                        angle,
                        wshape: 512,
                    },
                    &prepared.placement,
                );
            }
            LocShape::WALLDECOR_DIAGONAL_BOTH if available => {
                scene.world.set_decor(
                    level,
                    x,
                    z,
                    DecorGeometry {
                        offset: (0, 0),
                        angle,
                        wshape: 768,
                    },
                    &prepared.placement,
                );
            }
            _ => {}
        }
    }
}
