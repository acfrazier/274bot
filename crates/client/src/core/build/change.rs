use super::*;

impl ClientBuild {
    pub fn change_loc_unchecked<W: LocPlacer + ?Sized>(
        cache: &Cache,
        world: &mut W,
        cmap: Option<&mut CollisionMap>,
        groundh: &LevelHeightmaps,
        spec: LocChangeSpec,
    ) {
        let prepared = PreparedLoc::new_change(cache, spec.placed, groundh, spec.true_level);
        change_loc(cache, world, cmap, prepared);
    }
}

fn change_loc<W: LocPlacer + ?Sized>(
    cache: &Cache,
    world: &mut W,
    mut cmap: Option<&mut CollisionMap>,
    mut prepared: PreparedLoc,
) {
    match prepared.instance.shape {
        LocShape::GROUND_DECOR => change_ground_decor(cache, world, &mut cmap, &prepared),
        LocShape::CENTREPIECE_STRAIGHT | LocShape::CENTREPIECE_DIAGONAL => {
            change_centrepiece(cache, world, &mut cmap, &prepared);
        }
        shape if shape >= LocShape::ROOF_STRAIGHT => {
            change_scenery(cache, world, &mut cmap, &prepared);
        }
        LocShape::WALL_STRAIGHT => change_wall(
            cache,
            world,
            &mut cmap,
            &prepared,
            WSHAPE0[prepared.instance.angle as usize],
        ),
        LocShape::WALL_DIAGONAL_CORNER | LocShape::WALL_SQUARE_CORNER => change_wall(
            cache,
            world,
            &mut cmap,
            &prepared,
            WSHAPE1[prepared.instance.angle as usize],
        ),
        LocShape::WALL_L => change_l_wall(cache, world, &mut cmap, &prepared),
        LocShape::WALL_DIAGONAL => change_scenery(cache, world, &mut cmap, &prepared),
        _ => change_wall_decor(cache, world, &mut prepared),
    }
}

fn change_ground_decor<W: LocPlacer + ?Sized>(
    cache: &Cache,
    world: &mut W,
    cmap: &mut Option<&mut CollisionMap>,
    prepared: &PreparedLoc,
) {
    let placed = prepared.instance;
    let loc = prepared.loc(cache);
    if prepared.available(cache, LocShape::GROUND_DECOR, placed.angle) {
        world.place_ground_decor(placed.level, placed.x, placed.z, &prepared.placement);
    }
    if loc.blockwalk && loc.active {
        if let Some(cmap) = cmap.as_deref_mut() {
            cmap.block_ground(placed.x, placed.z);
        }
    }
}

fn change_centrepiece<W: LocPlacer + ?Sized>(
    cache: &Cache,
    world: &mut W,
    cmap: &mut Option<&mut CollisionMap>,
    prepared: &PreparedLoc,
) {
    let placed = prepared.instance;
    let loc = prepared.loc(cache);
    if prepared.available(cache, 10, placed.angle) {
        let footprint = prepared.footprint(cache);
        world.place_scenery(
            placed.level,
            placed.x,
            placed.z,
            footprint,
            &prepared.placement,
        );
    }
    if loc.blockwalk {
        if let Some(cmap) = cmap.as_deref_mut() {
            cmap.add_loc(
                placed.x,
                placed.z,
                loc.width,
                loc.length,
                placed.angle,
                loc.blockrange,
            );
        }
    }
}

fn change_scenery<W: LocPlacer + ?Sized>(
    cache: &Cache,
    world: &mut W,
    cmap: &mut Option<&mut CollisionMap>,
    prepared: &PreparedLoc,
) {
    let placed = prepared.instance;
    let loc = prepared.loc(cache);
    if prepared.available(cache, placed.shape, placed.angle) {
        world.place_scenery(
            placed.level,
            placed.x,
            placed.z,
            SceneryFootprint::SINGLE_TILE,
            &prepared.placement,
        );
    }
    if loc.blockwalk {
        if let Some(cmap) = cmap.as_deref_mut() {
            cmap.add_loc(
                placed.x,
                placed.z,
                loc.width,
                loc.length,
                placed.angle,
                loc.blockrange,
            );
        }
    }
}

fn change_wall<W: LocPlacer + ?Sized>(
    cache: &Cache,
    world: &mut W,
    cmap: &mut Option<&mut CollisionMap>,
    prepared: &PreparedLoc,
    shape: i32,
) {
    let placed = prepared.instance;
    let loc = prepared.loc(cache);
    if prepared.available(cache, placed.shape, placed.angle) {
        world.place_wall(
            placed.level,
            placed.x,
            placed.z,
            shape,
            0,
            &prepared.placement,
        );
    }
    if loc.blockwalk {
        if let Some(cmap) = cmap.as_deref_mut() {
            cmap.add_wall(
                placed.x,
                placed.z,
                placed.shape,
                placed.angle,
                loc.blockrange,
            );
        }
    }
}

fn change_l_wall<W: LocPlacer + ?Sized>(
    cache: &Cache,
    world: &mut W,
    cmap: &mut Option<&mut CollisionMap>,
    prepared: &PreparedLoc,
) {
    let placed = prepared.instance;
    let loc = prepared.loc(cache);
    let offset = (placed.angle + 1) & 0x3;
    if prepared.available(cache, 2, placed.angle + 4) || prepared.available(cache, 2, offset) {
        world.place_wall(
            placed.level,
            placed.x,
            placed.z,
            WSHAPE0[placed.angle as usize],
            WSHAPE0[offset as usize],
            &prepared.placement,
        );
    }
    if loc.blockwalk {
        if let Some(cmap) = cmap.as_deref_mut() {
            cmap.add_wall(
                placed.x,
                placed.z,
                placed.shape,
                placed.angle,
                loc.blockrange,
            );
        }
    }
}

fn change_wall_decor<W: LocPlacer + ?Sized>(
    cache: &Cache,
    world: &mut W,
    prepared: &mut PreparedLoc,
) {
    let placed = prepared.instance;
    let loc = prepared.loc(cache);
    prepared.apply_hillskew(loc);
    let available = prepared.available(cache, 4, 0);
    match placed.shape {
        LocShape::WALLDECOR_STRAIGHT_NOOFFSET => {
            if available {
                let decor = DecorGeometry {
                    offset: (0, 0),
                    angle: placed.angle * 512,
                    wshape: WSHAPE0[placed.angle as usize],
                };
                world.place_decor(placed.level, placed.x, placed.z, decor, &prepared.placement);
            }
        }
        LocShape::WALLDECOR_STRAIGHT_OFFSET => {
            let mut wallwidth = 16;
            let wall_typecode = world.placed_wall_type(placed.level, placed.x, placed.z);
            if wall_typecode > 0 {
                wallwidth = cache
                    .loc(((wall_typecode >> 14) & 0x7fff) as usize)
                    .wallwidth;
            }
            if available {
                let decor = DecorGeometry {
                    offset: (
                        DECORXOF[placed.angle as usize] * wallwidth,
                        DECORZOF[placed.angle as usize] * wallwidth,
                    ),
                    angle: placed.angle * 512,
                    wshape: WSHAPE0[placed.angle as usize],
                };
                world.place_decor(placed.level, placed.x, placed.z, decor, &prepared.placement);
            }
        }
        LocShape::WALLDECOR_DIAGONAL_OFFSET if available => {
            world.place_decor(
                placed.level,
                placed.x,
                placed.z,
                DecorGeometry {
                    offset: (0, 0),
                    angle: placed.angle,
                    wshape: 256,
                },
                &prepared.placement,
            );
        }
        LocShape::WALLDECOR_DIAGONAL_NOOFFSET if available => {
            world.place_decor(
                placed.level,
                placed.x,
                placed.z,
                DecorGeometry {
                    offset: (0, 0),
                    angle: placed.angle,
                    wshape: 512,
                },
                &prepared.placement,
            );
        }
        LocShape::WALLDECOR_DIAGONAL_BOTH if available => {
            world.place_decor(
                placed.level,
                placed.x,
                placed.z,
                DecorGeometry {
                    offset: (0, 0),
                    angle: placed.angle,
                    wshape: 768,
                },
                &prepared.placement,
            );
        }
        _ => {}
    }
}
