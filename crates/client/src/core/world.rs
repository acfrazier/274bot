//! The **sim half** of the scene world (Task 3 split of
//! `dash3d/world.rs`): per-tile typecodes, `Square` placement, collision
//! adjacency, ground heights and the pick-arm state. `Client.world` is this
//! struct; `tryMove`/`doAction`/`interact_with_loc` and the scene build
//! (`ClientBuild.add_loc`/`finish_build`) only ever touch this half, so a
//! headless bot runs the full sim with no renderer and no decoded models.
//!
//! The render half (`render::world::RenderWorld`) owns the 3D pass
//! machinery (`render_all`/`fill`, the visibility backing, occluders,
//! minimap ground pass) and reads `Client.world` for the per-tile data.
//! The per-tile structs (`Wall`/`Decor`/`Sprite`/`GroundObject`/
//! `GroundDecor`) keep only typecodes, placement and the small decode
//! ints (heights, LOC_ANIM state); the **models themselves are resolved
//! lazily by the render side** (Task 3b), so a client that never draws
//! never decodes a model. Per-frame render stamps (`Square.draw_front`,
//! `Sprite.cycle`, ...) still ride on the sim tiles like they did in the
//! Task 3 split.
//!
//! `share_light` moved to the render half with the models. `finish_build`
//! sets `share_light_pending`; the renderer runs the pass on its first
//! frame after a build (a headless client leaves it pending forever).

use crate::dash3d::{
    Decor, GroundDecor, GroundObject, GroundStamp, LocLayer, Occlude, Sprite, Square, Wall,
};

pub const OCCLUDER_LEVELS: usize = 4;
pub const MAX_OCCLUDERS: usize = 500;
pub const MAX_DYNAMIC_SPRITES: usize = 5000;
pub const MAX_ACTIVE_OCCLUDERS: usize = 500;

/// `levelHeightmaps[level][x][z]` ground heights, sized
/// `[maxLevel][maxTileX + 1][maxTileZ + 1]` (one extra row/column of corners).
pub type LevelHeightmaps = Vec<Vec<Vec<i32>>>;

/// Flat 3D tile grid `[level][x][z]` backed by a single contiguous allocation.
pub(crate) struct FlatSquares {
    levels: usize,
    width: usize,
    depth: usize,
    data: Box<[Option<Box<Square>>]>,
}

impl FlatSquares {
    fn new(levels: usize, width: usize, depth: usize) -> Self {
        let len = levels * width * depth;
        let mut data = Vec::with_capacity(len);
        data.resize_with(len, || None);
        Self {
            levels,
            width,
            depth,
            data: data.into_boxed_slice(),
        }
    }

    #[inline]
    fn idx(&self, level: usize, x: usize, z: usize) -> usize {
        debug_assert!(level < self.levels && x < self.width && z < self.depth);
        (level * self.width + x) * self.depth + z
    }

    #[inline]
    pub(crate) fn slot(&self, level: usize, x: usize, z: usize) -> &Option<Box<Square>> {
        &self.data[self.idx(level, x, z)]
    }

    #[inline]
    pub(crate) fn slot_mut(
        &mut self,
        level: usize,
        x: usize,
        z: usize,
    ) -> &mut Option<Box<Square>> {
        let idx = self.idx(level, x, z);
        &mut self.data[idx]
    }

    #[inline]
    pub(crate) fn get(&self, level: i32, x: i32, z: i32) -> Option<&Square> {
        if level < 0 || x < 0 || z < 0 {
            return None;
        }
        let (l, ux, uz) = (level as usize, x as usize, z as usize);
        if l >= self.levels || ux >= self.width || uz >= self.depth {
            return None;
        }
        self.data[(l * self.width + ux) * self.depth + uz].as_deref()
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, level: i32, x: i32, z: i32) -> Option<&mut Square> {
        if level < 0 || x < 0 || z < 0 {
            return None;
        }
        let (l, ux, uz) = (level as usize, x as usize, z as usize);
        if l >= self.levels || ux >= self.width || uz >= self.depth {
            return None;
        }
        self.data[(l * self.width + ux) * self.depth + uz].as_deref_mut()
    }

    #[inline]
    fn clear(&mut self) {
        for slot in &mut self.data {
            *slot = None;
        }
    }

    #[inline]
    fn iter(&self) -> std::slice::Iter<'_, Option<Box<Square>>> {
        self.data.iter()
    }

    #[inline]
    fn iter_mut(&mut self) -> std::slice::IterMut<'_, Option<Box<Square>>> {
        self.data.iter_mut()
    }

    #[cfg(test)]
    fn level_slice(&self, level: usize) -> &[Option<Box<Square>>] {
        let plane = self.width * self.depth;
        &self.data[level * plane..(level + 1) * plane]
    }
}

/// The sim half of the scene world. See the module docs for what stays
/// here versus `render::world::RenderWorld`.
pub struct World {
    pub(crate) min_level: i32,
    pub(crate) max_tile_level: i32,
    pub(crate) max_tile_x: i32,
    pub(crate) max_tile_z: i32,
    /// Read by the render pass (`render_quick_ground`, the `render_all`
    /// visibility gate) and mirrored by `Client::map_build` after the
    /// load/fade pass (Java shares the one array between Client and World).
    pub(crate) groundh: LevelHeightmaps,
    /// Boxed so an empty tile is 8 bytes, not a 680-byte `Square`. Fifty
    /// skip-paint clients otherwise keep ~29 MB of unused tile structs each.
    pub(crate) squares: FlatSquares,
    /// The sprite arena: tiles hold arena indices, matching the TS sharing
    /// of one sprite object across every tile it spans. The render pass
    /// (`fill`) reads the same arena for the scene sprites.
    pub(crate) sprites: Vec<Option<Sprite>>,
    pub(crate) free_dynamic_sprites: Vec<usize>,
    last_sprite: Option<usize>,
    pub(crate) dynamic_count: i32,
    /// Temporary render entity indices. Materialized on first draw use,
    /// retained across frames, and released by `dematerialize_overlay`.
    pub(crate) dynamic_sprites: Vec<Option<usize>>,
    /// Occluder table. Written by the sim build (`ClientBuild::finish_build`
    /// `set_occlude`), consumed by the render pass (`calc_occlude`). Per-
    /// scene mutable state (the TS `World.occluders`/`numOccluders`
    /// statics). Heap-backed because a by-value `[[Option<Occlude>; 500]; 4]`
    /// overflows small test-thread stacks in debug builds.
    pub(crate) num_occluders: [i32; OCCLUDER_LEVELS],
    pub(crate) occluders: Vec<Option<Occlude>>,
    /// Pick-arm state: `doAction` (sim) arms a ground click, the render
    /// pass raycasts it and writes `ground_x`/`ground_z`, and `game_loop`
    /// (sim) consumes the answer into a `MOVE_GAMECLICK` walk. The state is
    /// genuinely shared across the boundary, so it stays on the sim half.
    pub click: bool,
    pub click_x: i32,
    pub click_y: i32,
    pub ground_x: i32,
    pub ground_z: i32,
    /// Bumped by `reset_map`; the render side clears its lazy model cache
    /// when it changes (Task 3b).
    pub(crate) build_generation: u64,
    /// Bumped when static scenery is actually added or removed, and when
    /// the map is reset. Snapshot loc rebuilds consume this so a queued
    /// LOC_DEL/add that does not bump tile `model_stamp` still dirties the
    /// API loc cache after the packet's scene gen was already consumed.
    /// Dynamic sprites never touch it.
    static_loc_generation: u64,
    /// Set by `ClientBuild::finish_build` in place of the old sim-side
    /// `share_light` call; the render side runs the share-light pass over
    /// its lazily-resolved models on the first frame after a build
    /// (`render_all` consumes it via `take_share_light_pending`). A
    /// headless client never consumes it and never decodes a model.
    pub share_light_pending: bool,
    /// `set_ground` mesh gate (rule 6 of the head design): when false, the
    /// overlay `Ground`/`QuickGround` meshes are not built — unheaded slots
    /// keep only the compact `Square.overlay_stamp` typecodes.
    /// `Client::map_build` mirrors `Client.draw` here before `finish_build`.
    /// Defaults true so direct `set_ground` callers (tests) build the mesh
    /// as before.
    pub overlay_mesh: bool,
    /// Set by `ClientBuild::finish_build` next to `share_light_pending`;
    /// the render side materializes the overlay meshes from the tile stamps
    /// on its first frame after a build (`prepare_scene` consumes it via
    /// `take_overlay_pending`). A headless client leaves it pending forever.
    pub overlay_pending: bool,
}

impl World {
    pub fn new(groundh: LevelHeightmaps, max_tile_z: i32, max_level: i32, max_tile_x: i32) -> Self {
        let squares =
            FlatSquares::new(max_level as usize, max_tile_x as usize, max_tile_z as usize);
        World {
            min_level: 0,
            max_tile_level: max_level,
            max_tile_x,
            max_tile_z,
            groundh,
            squares,
            sprites: Vec::new(),
            free_dynamic_sprites: Vec::new(),
            last_sprite: None,
            dynamic_count: 0,
            dynamic_sprites: Vec::new(),
            num_occluders: [0; OCCLUDER_LEVELS],
            occluders: (0..OCCLUDER_LEVELS * MAX_OCCLUDERS).map(|_| None).collect(),
            click: false,
            click_x: 0,
            click_y: 0,
            ground_x: -1,
            ground_z: -1,
            // A fresh world starts at generation 0 so a fresh `RenderWorld`
            // (which also starts at 0) does not clear its model cache on the
            // first `render_all`; every `map_build` calls `reset_map`, which
            // bumps it and invalidates the render-side cache. The
            // constructor needs no reset (all grids are already empty).
            build_generation: 0,
            static_loc_generation: 0,
            share_light_pending: false,
            overlay_mesh: true,
            overlay_pending: false,
        }
    }

    pub fn reset_map(&mut self) {
        // Process-unique, so a renderer that outlives this world never
        // mistakes a rebuilt world for the scene its caches hold.
        static NEXT_BUILD_GENERATION: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        self.build_generation =
            NEXT_BUILD_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.bump_static_loc_generation();

        self.squares.clear();

        for l in 0..OCCLUDER_LEVELS {
            for o in 0..self.num_occluders[l] as usize {
                self.occluders[l * MAX_OCCLUDERS + o] = None;
            }
            self.num_occluders[l] = 0;
        }

        for sprite in self.dynamic_sprites.iter_mut() {
            *sprite = None;
        }
        self.dynamic_count = 0;
        self.sprites.clear();
        self.free_dynamic_sprites.clear();
        self.last_sprite = None;
    }

    /// Materialize Java's empty-square painter dependencies for every revision.
    pub fn fill_base_level(&mut self, level: i32) {
        self.min_level = level;
        // Java's base-level fills materialize empty squares even before geometry
        // has been added.
        for x in 0..self.max_tile_x {
            for z in 0..self.max_tile_z {
                self.squares
                    .slot_mut(level as usize, x as usize, z as usize)
                    .get_or_insert_with(|| Box::new(Square::new(level, x, z)));
            }
        }
    }

    pub fn push_down(&mut self, stx: i32, stz: i32) {
        let (ux, uz) = (stx as usize, stz as usize);
        let below = self.squares.slot_mut(0, ux, uz).take();

        for level in 0..3usize {
            let above = self.squares.slot_mut(level + 1, ux, uz).take();
            let tile = self.squares.slot_mut(level, ux, uz);
            *tile = above;
            if let Some(tile) = tile {
                tile.level -= 1;

                for i in 0..tile.sprite_count as usize {
                    if let Some(sprite_index) = tile.sprite(i) {
                        if let Some(sprite) = self.sprites[sprite_index].as_mut() {
                            if (sprite.typecode >> 29) & 0x3 == 2
                                && sprite.min_tile_x == stx
                                && sprite.min_tile_z == stz
                            {
                                sprite.level -= 1;
                            }
                        }
                    }
                }
            }
        }

        let tile = self
            .squares
            .slot_mut(0, ux, uz)
            .get_or_insert_with(|| Box::new(Square::new(0, stx, stz)));
        tile.linked_square = below;

        *self.squares.slot_mut(3, ux, uz) = None;
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "TS `World.setOcclude` argument list; also called by the world integration tests"
    )]
    pub fn set_occlude(
        &mut self,
        level: i32,
        r#type: i32,
        min_x: i32,
        min_y: i32,
        min_z: i32,
        max_x: i32,
        max_y: i32,
        max_z: i32,
    ) {
        let count = self.num_occluders[level as usize] as usize;
        if count >= MAX_OCCLUDERS {
            return;
        }
        self.occluders[level as usize * MAX_OCCLUDERS + count] = Some(Occlude::new(
            min_x / 128,
            max_x / 128,
            min_z / 128,
            max_z / 128,
            r#type,
            min_x,
            max_x,
            min_z,
            max_z,
            min_y,
            max_y,
        ));
        self.num_occluders[level as usize] += 1;
    }

    pub fn set_layer(&mut self, level: i32, stx: i32, stz: i32, draw_level: i32) {
        if let Some(tile) = self
            .squares
            .slot_mut(level as usize, stx as usize, stz as usize)
        {
            tile.draw_level = draw_level;
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "TS `World.setGround` argument list; also called by the renderer and the integration tests"
    )]
    pub fn set_ground(
        &mut self,
        level: i32,
        x: i32,
        z: i32,
        shape: i32,
        rotation: i32,
        texture: i32,
        height_sw: i32,
        height_se: i32,
        height_ne: i32,
        height_nw: i32,
        colour_sw: i32,
        colour_se: i32,
        colour_ne: i32,
        colour_nw: i32,
        colour2_sw: i32,
        colour2_se: i32,
        colour2_ne: i32,
        colour2_nw: i32,
        overlay: i32,
        underlay: i32,
    ) {
        for l in (0..=level).rev() {
            let slot = self.squares.slot_mut(l as usize, x as usize, z as usize);
            if slot.is_none() {
                *slot = Some(Box::new(Square::new(l, x, z)));
            }
        }

        let tile = self
            .squares
            .slot_mut(level as usize, x as usize, z as usize);
        let Some(tile) = tile else { return };

        // Rule 6 of the head design: the sim always records the overlay
        // typecodes (`overlay_stamp`); the render-only mesh is built now
        // only when headed. An unheaded build materializes it on attach.
        let stamp = GroundStamp::new(
            shape, rotation, texture, height_sw, height_se, height_ne, height_nw, colour_sw,
            colour_se, colour_ne, colour_nw, colour2_sw, colour2_se, colour2_ne, colour2_nw,
            overlay, underlay,
        );
        tile.overlay_stamp = Some(Box::new(stamp));
        if self.overlay_mesh && !crate::render::budget::RenderBudget::is_scoped() {
            stamp.apply_to(tile);
        } else if self.overlay_mesh {
            // A host build records only inputs. Its render owner admits the
            // complete mesh payload before the first materializing paint.
            self.overlay_pending = true;
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "TS `World.setGroundDecor` argument list; also called by the renderer and the integration tests"
    )]
    pub fn set_ground_decor(
        &mut self,
        tile_level: i32,
        tile_x: i32,
        tile_z: i32,
        y: i32,
        typecode: i32,
        typecode2: i32,
        h_sw: i32,
        h_se: i32,
        h_ne: i32,
        h_nw: i32,
    ) {
        let tile = self
            .squares
            .slot_mut(tile_level as usize, tile_x as usize, tile_z as usize);
        if tile.is_none() {
            *tile = Some(Box::new(Square::new(tile_level, tile_x, tile_z)));
        }
        if let Some(tile) = tile {
            tile.ground_decor = Some(Box::new(GroundDecor::new(
                y,
                tile_x * 128 + 64,
                tile_z * 128 + 64,
                typecode,
                typecode2,
                h_sw,
                h_se,
                h_ne,
                h_nw,
            )));
            tile.gd_model_stamp = tile.gd_model_stamp.wrapping_add(1);
        }
    }

    pub fn del_ground_decor(&mut self, level: i32, x: i32, z: i32) {
        let Some(tile) = self
            .squares
            .slot_mut(level as usize, x as usize, z as usize)
        else {
            return;
        };
        tile.ground_decor = None;
        tile.gd_model_stamp = tile.gd_model_stamp.wrapping_add(1);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "TS `World.setObj` argument list; also called by the world integration tests"
    )]
    pub fn set_obj(
        &mut self,
        stx: i32,
        stz: i32,
        y: i32,
        level: i32,
        typecode: i32,
        top: Option<(i32, i32)>,
        middle: Option<(i32, i32)>,
        bottom: Option<(i32, i32)>,
    ) {
        let tile = self
            .squares
            .slot_mut(level as usize, stx as usize, stz as usize);
        if tile.is_none() {
            *tile = Some(Box::new(Square::new(level, stx, stz)));
        }
        if let Some(tile) = tile {
            tile.ground_object = Some(Box::new(GroundObject::new(
                y,
                stx * 128 + 64,
                stz * 128 + 64,
                typecode,
                top,
                middle,
                bottom,
            )));
            tile.obj_model_stamp = tile.obj_model_stamp.wrapping_add(1);
        }
    }

    pub fn del_obj(&mut self, level: i32, x: i32, z: i32) {
        let Some(tile) = self
            .squares
            .slot_mut(level as usize, x as usize, z as usize)
        else {
            return;
        };
        tile.ground_object = None;
        tile.obj_model_stamp = tile.obj_model_stamp.wrapping_add(1);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "TS `World.setWall` argument list; also called by the renderer and the integration tests"
    )]
    pub fn set_wall(
        &mut self,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        y: i32,
        angle1: i32,
        angle2: i32,
        typecode1: i32,
        typecode2: i32,
        h_sw: i32,
        h_se: i32,
        h_ne: i32,
        h_nw: i32,
    ) {
        for l in (0..=level).rev() {
            let slot = self
                .squares
                .slot_mut(l as usize, tile_x as usize, tile_z as usize);
            if slot.is_none() {
                *slot = Some(Box::new(Square::new(l, tile_x, tile_z)));
            }
        }

        let tile = self
            .squares
            .slot_mut(level as usize, tile_x as usize, tile_z as usize);
        if let Some(tile) = tile {
            tile.wall = Some(Box::new(Wall::new(
                y,
                tile_x * 128 + 64,
                tile_z * 128 + 64,
                angle1,
                angle2,
                typecode1,
                typecode2,
                h_sw,
                h_se,
                h_ne,
                h_nw,
            )));
            tile.wall_model_stamp = tile.wall_model_stamp.wrapping_add(1);
        }
    }

    pub fn del_wall(&mut self, level: i32, x: i32, z: i32) {
        let Some(tile) = self
            .squares
            .slot_mut(level as usize, x as usize, z as usize)
        else {
            return;
        };
        tile.wall = None;
        tile.wall_model_stamp = tile.wall_model_stamp.wrapping_add(1);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "TS `World.setDecor` argument list; also called by the renderer and the integration tests"
    )]
    pub fn set_decor(
        &mut self,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        y: i32,
        offset_x: i32,
        offset_z: i32,
        typecode: i32,
        typecode2: i32,
        angle: i32,
        wshape: i32,
        h_sw: i32,
        h_se: i32,
        h_ne: i32,
        h_nw: i32,
    ) {
        for l in (0..=level).rev() {
            let slot = self
                .squares
                .slot_mut(l as usize, tile_x as usize, tile_z as usize);
            if slot.is_none() {
                *slot = Some(Box::new(Square::new(l, tile_x, tile_z)));
            }
        }

        let tile = self
            .squares
            .slot_mut(level as usize, tile_x as usize, tile_z as usize);
        if let Some(tile) = tile {
            tile.decor = Some(Box::new(Decor::new(
                y,
                tile_x * 128 + offset_x + 64,
                tile_z * 128 + offset_z + 64,
                wshape,
                angle,
                typecode,
                typecode2,
                h_sw,
                h_se,
                h_ne,
                h_nw,
            )));
            tile.decor_model_stamp = tile.decor_model_stamp.wrapping_add(1);
        }
    }

    pub fn del_decor(&mut self, level: i32, x: i32, z: i32) {
        let Some(tile) = self
            .squares
            .slot_mut(level as usize, x as usize, z as usize)
        else {
            return;
        };
        tile.decor = None;
        tile.decor_model_stamp = tile.decor_model_stamp.wrapping_add(1);
    }

    pub fn move_decor(&mut self, level: i32, x: i32, z: i32, offset: i32) {
        let Some(tile) = self
            .squares
            .slot_mut(level as usize, x as usize, z as usize)
        else {
            return;
        };
        let Some(decor) = tile.decor.as_deref_mut() else {
            return;
        };

        let sx = x * 128 + 64;
        let sz = z * 128 + 64;
        decor.x = sx + (((decor.x - sx) * offset) / 16);
        decor.z = sz + (((decor.z - sz) * offset) / 16);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "TS `World.addScenery` argument list; also called by the renderer and the integration tests"
    )]
    pub fn add_scenery(
        &mut self,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        y: i32,
        typecode: i32,
        info: i32,
        width: i32,
        length: i32,
        yaw: i32,
        h_sw: i32,
        h_se: i32,
        h_ne: i32,
        h_nw: i32,
    ) -> bool {
        let scene_x = tile_x * 128 + width * 64;
        let scene_z = tile_z * 128 + length * 64;
        let sprite = Sprite::new(
            level,
            y,
            scene_x,
            scene_z,
            yaw,
            tile_x,
            tile_x + width - 1,
            tile_z,
            tile_z + length - 1,
            typecode,
            info,
            h_sw,
            h_se,
            h_ne,
            h_nw,
        );
        let added = self.set_sprite(sprite, false).is_some();
        if added {
            self.bump_static_loc_generation();
        }
        added
    }

    /// `addDynamic` from client-ts: place a dynamic sprite (players/npcs/
    /// projectiles/spot-anims) and return its arena index so the render
    /// side can attach the (already-built, entity-state) `SceneModel` to
    /// its parallel `sprite_models` arena.
    #[expect(
        clippy::too_many_arguments,
        reason = "TS `World.addDynamic` argument list; called by the renderer and the integration tests"
    )]
    pub fn add_dynamic(
        &mut self,
        level: i32,
        x: i32,
        y: i32,
        z: i32,
        typecode: i32,
        yaw: i32,
        padding: i32,
        forward_padding: bool,
    ) -> Option<usize> {
        let mut x0 = x - padding;
        let mut z0 = z - padding;
        let mut x1 = x + padding;
        let mut z1 = z + padding;

        if forward_padding {
            if yaw > 640 && yaw < 1408 {
                z1 += 128;
            }
            if yaw > 1152 && yaw < 1920 {
                x1 += 128;
            }
            if !(384..=1664).contains(&yaw) {
                z0 -= 128;
            }
            if yaw > 128 && yaw < 896 {
                x0 -= 128;
            }
        }

        x0 /= 128;
        z0 /= 128;
        x1 /= 128;
        z1 /= 128;

        let sprite = Sprite::new(level, y, x, z, yaw, x0, x1, z0, z1, typecode, 0, 0, 0, 0, 0);
        self.set_sprite(sprite, true)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "TS `World.addDynamic2` argument list; called by the renderer's entity pass"
    )]
    pub fn add_dynamic2(
        &mut self,
        level: i32,
        x: i32,
        y: i32,
        z: i32,
        min_tile_x: i32,
        min_tile_z: i32,
        max_tile_x: i32,
        max_tile_z: i32,
        typecode: i32,
        yaw: i32,
    ) -> Option<usize> {
        let sprite = Sprite::new(
            level, y, x, z, yaw, min_tile_x, max_tile_x, min_tile_z, max_tile_z, typecode, 0, 0, 0,
            0, 0,
        );
        self.set_sprite(sprite, true)
    }

    pub fn del_loc(&mut self, level: i32, x: i32, z: i32) {
        let index = {
            let tile = self
                .squares
                .slot(level as usize, x as usize, z as usize)
                .as_ref();
            let Some(tile) = tile else { return };
            let mut found = None;
            for l in 0..tile.sprite_count as usize {
                if let Some(idx) = tile.sprite(l) {
                    if let Some(sprite) = &self.sprites[idx] {
                        if (sprite.typecode >> 29) & 0x3 == 2
                            && sprite.min_tile_x == x
                            && sprite.min_tile_z == z
                        {
                            found = Some(idx);
                            break;
                        }
                    }
                }
            }
            found
        };
        if let Some(index) = index {
            self.del_sprite(index);
            self.bump_static_loc_generation();
        }
    }

    /// Observation generation for static scenery add/remove/reset. Render
    /// stamps and dynamic sprite reuse do not use this counter.
    pub fn static_loc_generation(&self) -> u64 {
        self.static_loc_generation
    }

    fn bump_static_loc_generation(&mut self) {
        self.static_loc_generation = self.static_loc_generation.wrapping_add(1);
    }

    /// Read access to one tile (`squares` is private; the scene tests and
    /// `mapBuild`-adjacent queries read through this).
    #[inline]
    pub fn square(&self, level: i32, x: i32, z: i32) -> Option<&Square> {
        self.squares
            .slot(level as usize, x as usize, z as usize)
            .as_deref()
    }

    /// `groundh[level][x][z]` read (guarded like `ground_h`; the field is
    /// `pub(crate)` for `Client::map_build`, external tests read through
    /// this).
    pub fn groundh_at(&self, level: i32, x: i32, z: i32) -> i32 {
        ground_h(self, level, x, z)
    }

    /// Number of live dynamic sprites (`dynamic_sprites` is private).
    pub fn dynamic_count(&self) -> i32 {
        self.dynamic_count
    }

    /// Bytes reserved for transient draw-sprite indices, excluding allocator overhead.
    /// This diagnostic does not count the simulation's shared sprite arena.
    pub fn dynamic_sprite_storage_bytes(&self) -> usize {
        self.dynamic_sprites.capacity() * std::mem::size_of::<Option<usize>>()
    }

    pub fn get_wall(&self, level: i32, x: i32, z: i32) -> Option<&Wall> {
        self.squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
            .and_then(|tile| tile.wall.as_deref())
    }

    pub fn get_wall_mut(&mut self, level: i32, x: i32, z: i32) -> Option<&mut Wall> {
        self.squares
            .slot_mut(level as usize, x as usize, z as usize)
            .as_mut()
            .and_then(|tile| tile.wall.as_deref_mut())
    }

    pub fn get_decor(&self, level: i32, x: i32, z: i32) -> Option<&Decor> {
        self.squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
            .and_then(|tile| tile.decor.as_deref())
    }

    pub fn get_decor_mut(&mut self, level: i32, x: i32, z: i32) -> Option<&mut Decor> {
        self.squares
            .slot_mut(level as usize, x as usize, z as usize)
            .as_mut()
            .and_then(|tile| tile.decor.as_deref_mut())
    }

    pub fn get_scene(&self, level: i32, x: i32, z: i32) -> Option<&Sprite> {
        let tile = self
            .squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()?;
        for l in 0..tile.sprite_count as usize {
            if let Some(idx) = tile.sprite(l) {
                if let Some(sprite) = &self.sprites[idx] {
                    if (sprite.typecode >> 29) & 0x3 == 2
                        && sprite.min_tile_x == x
                        && sprite.min_tile_z == z
                    {
                        return Some(sprite);
                    }
                }
            }
        }
        None
    }

    pub fn get_scene_mut(&mut self, level: i32, x: i32, z: i32) -> Option<&mut Sprite> {
        let tile = self
            .squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()?;
        let mut found = None;
        for l in 0..tile.sprite_count as usize {
            if let Some(idx) = tile.sprite(l) {
                if let Some(sprite) = &self.sprites[idx] {
                    if (sprite.typecode >> 29) & 0x3 == 2
                        && sprite.min_tile_x == x
                        && sprite.min_tile_z == z
                    {
                        found = Some(idx);
                        break;
                    }
                }
            }
        }
        self.sprites[found?].as_mut()
    }

    pub fn get_gd(&self, level: i32, x: i32, z: i32) -> Option<&GroundDecor> {
        self.squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
            .and_then(|tile| tile.ground_decor.as_deref())
    }

    pub fn get_gd_mut(&mut self, level: i32, x: i32, z: i32) -> Option<&mut GroundDecor> {
        self.squares
            .slot_mut(level as usize, x as usize, z as usize)
            .as_mut()
            .and_then(|tile| tile.ground_decor.as_deref_mut())
    }

    pub fn wall_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
            .and_then(|tile| tile.wall.as_deref())
            .map_or(0, |wall| wall.typecode)
    }

    pub fn decor_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
            .and_then(|tile| tile.decor.as_deref())
            .map_or(0, |decor| decor.typecode)
    }

    /// `Client.groundObj[level][x][z]` presence for the minimap dots (TS
    /// minimapDraw 11317-11325). Bounds-checked like `tile_at`.
    pub fn ground_object_at(&self, level: i32, x: i32, z: i32) -> Option<&GroundObject> {
        tile_at(&self.squares, level, x, z).and_then(|tile| tile.ground_object.as_deref())
    }

    pub fn scene_type(&self, level: i32, x: i32, z: i32) -> i32 {
        let Some(tile) = self
            .squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
        else {
            return 0;
        };
        for l in 0..tile.sprite_count as usize {
            if let Some(idx) = tile.sprite(l) {
                if let Some(sprite) = &self.sprites[idx] {
                    if (sprite.typecode >> 29) & 0x3 == 2
                        && sprite.min_tile_x == x
                        && sprite.min_tile_z == z
                    {
                        return sprite.typecode;
                    }
                }
            }
        }
        0
    }

    pub fn gd_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
            .and_then(|tile| tile.ground_decor.as_deref())
            .map_or(0, |gd| gd.typecode)
    }

    pub fn type_code2(&self, level: i32, x: i32, z: i32, typecode: i32) -> i32 {
        let Some(tile) = self
            .squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
        else {
            return -1;
        };
        if let Some(wall) = &tile.wall {
            if wall.typecode == typecode {
                return wall.typecode2 & 0xff;
            }
        }
        if let Some(decor) = &tile.decor {
            if decor.typecode == typecode {
                return decor.typecode2 & 0xff;
            }
        }
        if let Some(gd) = &tile.ground_decor {
            if gd.typecode == typecode {
                return gd.typecode2 & 0xff;
            }
        }
        for i in 0..tile.sprite_count as usize {
            if let Some(idx) = tile.sprite(i) {
                if let Some(sprite) = &self.sprites[idx] {
                    if sprite.typecode == typecode {
                        return sprite.typecode2 & 0xff;
                    }
                }
            }
        }
        -1
    }

    /// The arena index of the scene sprite on a tile (`get_scene`'s
    /// match), for the render side / tests to attach the sprite's model to
    /// the parallel `sprite_models` arena.
    pub fn scene_sprite_index(&self, level: i32, x: i32, z: i32) -> Option<usize> {
        let tile = self
            .squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()?;
        for l in 0..tile.sprite_count as usize {
            if let Some(idx) = tile.sprite(l) {
                if let Some(sprite) = &self.sprites[idx] {
                    if (sprite.typecode >> 29) & 0x3 == 2
                        && sprite.min_tile_x == x
                        && sprite.min_tile_z == z
                    {
                        return Some(idx);
                    }
                }
            }
        }
        None
    }

    /// The most recently inserted sprite index, including a reused dynamic
    /// slot. Render-side models attach through this or add_dynamic's result.
    pub fn last_sprite_index(&self) -> Option<usize> {
        self.last_sprite
    }

    /// Generation of a tile loc layer for the renderer's lazy model cache.
    /// Scene sprites carry their generation on the sprite instead.
    pub fn loc_model_stamp(&self, level: i32, x: i32, z: i32, layer: i32) -> i32 {
        tile_at(&self.squares, level, x, z)
            .map(|t| match layer {
                LocLayer::WALL => t.wall_model_stamp,
                LocLayer::WALL_DECOR => t.decor_model_stamp,
                LocLayer::GROUND_DECOR => t.gd_model_stamp,
                _ => unreachable!("scene sprite stamps live on the sprite"),
            })
            .unwrap_or(i32::MIN)
    }
    /// `World.setSprite` from client-ts: link `sprite` into every tile of its
    /// `min_tile`..=`max_tile` footprint, or place nothing when the footprint
    /// leaves the map or a tile already holds five sprites.
    fn set_sprite(&mut self, sprite: Sprite, dynamic: bool) -> Option<usize> {
        let level = sprite.level;
        let (min_tile_x, max_tile_x) = (sprite.min_tile_x, sprite.max_tile_x);
        let (min_tile_z, max_tile_z) = (sprite.min_tile_z, sprite.max_tile_z);
        for tx in min_tile_x..=max_tile_x {
            for tz in min_tile_z..=max_tile_z {
                if tx < 0 || tz < 0 || tx >= self.max_tile_x || tz >= self.max_tile_z {
                    return None;
                }
                if let Some(tile) = self.squares.slot(level as usize, tx as usize, tz as usize) {
                    if tile.sprite_count >= 5 {
                        return None;
                    }
                }
            }
        }

        let index = if dynamic {
            self.free_dynamic_sprites.pop()
        } else {
            None
        }
        .unwrap_or_else(|| {
            let index = self.sprites.len();
            self.sprites.push(None);
            index
        });
        self.last_sprite = Some(index);
        self.sprites[index] = Some(sprite);

        for tx in min_tile_x..=max_tile_x {
            for tz in min_tile_z..=max_tile_z {
                let mut spans = 0i32;
                if tx > min_tile_x {
                    spans |= 0x1;
                }
                if tx < max_tile_x {
                    spans += 0x4;
                }
                if tz > min_tile_z {
                    spans += 0x8;
                }
                if tz < max_tile_z {
                    spans += 0x2;
                }

                for l in (0..=level).rev() {
                    let slot = self.squares.slot_mut(l as usize, tx as usize, tz as usize);
                    if slot.is_none() {
                        *slot = Some(Box::new(Square::new(l, tx, tz)));
                    }
                }

                let tile = self
                    .squares
                    .slot_mut(level as usize, tx as usize, tz as usize);
                if let Some(tile) = tile {
                    tile.set_sprite(tile.sprite_count as usize, Some(index));
                    tile.sprite_span[tile.sprite_count as usize] = spans;
                    tile.sprite_spans |= spans;
                    tile.sprite_count += 1;
                    // A sprite does not invalidate the tile's wall/decor/
                    // ground-decor/obj model cache: those resolve from the
                    // tile typecodes, while scene sprites resolve from the
                    // sprite's own `model_stamp` (dynamic sprites attach via
                    // `set_sprite_model`). Bumping here made a moving
                    // player/NPC re-decode the tile's already-lit wall as an
                    // unlit model, which emitted no faces — the black-wall
                    // bug.
                }
            }
        }

        if dynamic {
            if self.dynamic_sprites.is_empty() {
                self.dynamic_sprites = vec![None; MAX_DYNAMIC_SPRITES];
            }
            self.dynamic_sprites[self.dynamic_count as usize] = Some(index);
            self.dynamic_count += 1;
        }

        Some(index)
    }

    /// Invalidate only the loc layer whose animation state changed.
    pub fn bump_loc_stamp(&mut self, level: i32, x: i32, z: i32, layer: i32) {
        if let Some(tile) = tile_at_mut(&mut self.squares, level, x, z) {
            let stamp = match layer {
                LocLayer::WALL => &mut tile.wall_model_stamp,
                LocLayer::WALL_DECOR => &mut tile.decor_model_stamp,
                LocLayer::GROUND_DECOR => &mut tile.gd_model_stamp,
                _ => unreachable!("scene sprite stamps live on the sprite"),
            };
            *stamp = stamp.wrapping_add(1);
        }
    }

    /// The render side's pending share-light flag (set by `finish_build`);
    /// consumed by the first `render_all` after a build.
    pub fn take_share_light_pending(&mut self) -> bool {
        let pending = self.share_light_pending;
        self.share_light_pending = false;
        pending
    }

    /// The render side's pending overlay-materialize flag (set by
    /// `finish_build`); consumed by the first `prepare_scene` after a
    /// build, which then runs `materialize_overlay`.
    pub fn take_overlay_pending(&mut self) -> bool {
        let pending = self.overlay_pending;
        self.overlay_pending = false;
        pending
    }

    pub(crate) fn overlay_heap_allocations(&self, include_pending: bool) -> usize {
        let mut allocations = 0usize;
        for square in self.squares.iter() {
            let mut cursor = square.as_deref();
            while let Some(tile) = cursor {
                if tile.ground.is_some()
                    || (include_pending
                        && tile.quick_ground.is_none()
                        && tile.overlay_stamp.as_ref().is_some_and(|stamp| {
                            stamp.shape != crate::dash3d::TerrainOverlayShape::PLAIN
                                && stamp.shape != crate::dash3d::TerrainOverlayShape::DIAGONAL
                        }))
                {
                    allocations = allocations.saturating_add(1);
                }
                cursor = tile.linked_square.as_deref();
            }
        }
        allocations
    }

    /// Actual render-only allocations kept on the simulation world's tiles.
    /// The inline quick-ground and square storage already belong to the sim.
    pub fn render_storage_bytes(&self) -> usize {
        self.overlay_heap_allocations(false) * std::mem::size_of::<crate::dash3d::Ground>()
            + self.dynamic_sprite_storage_bytes()
            + self.free_dynamic_sprites.capacity() * std::mem::size_of::<usize>()
            + self.sprites.capacity() * std::mem::size_of::<Option<Sprite>>()
    }

    /// Materialize the render-only overlay meshes from the tile stamps
    /// (`Square.overlay_stamp`) an unheaded `set_ground` recorded, so an
    /// attached renderer paints the same overlay a headed build wrote.
    /// Idempotent: tiles that already carry a mesh (headed build or an
    /// earlier attach) are left alone, as are their pushed-down linked
    /// squares (a `push_down` moves the old level-0 tile off the grid).
    pub fn materialize_overlay(&mut self) {
        for slot in self.squares.iter_mut() {
            let mut cursor = slot.as_mut();
            while let Some(tile) = cursor {
                if let Some(stamp) = tile.overlay_stamp.as_deref().copied() {
                    stamp.apply_to(tile);
                }
                cursor = tile.linked_square.as_mut();
            }
        }
    }

    /// Drop the render-only overlay meshes (`Square.ground`/
    /// `quick_ground`) a headed build or attach wrote, keeping the compact
    /// `overlay_stamp` typecodes (rule 6 of the head design): a head
    /// detach (`draw` off) must not leave headed data on the sim. Re-arms
    /// `overlay_pending` so the next attach's `prepare_scene` re-runs
    /// `materialize_overlay` from the stamps, and `share_light_pending`
    /// because loc models died with the renderer. Also removes any transient
    /// draw sprites and releases their index storage. Repeated calls are harmless.
    pub fn dematerialize_overlay(&mut self) {
        for slot in self.squares.iter_mut() {
            let mut cursor = slot.as_mut();
            while let Some(tile) = cursor {
                if tile.overlay_stamp.is_some() {
                    tile.ground = None;
                    tile.quick_ground = None;
                }
                cursor = tile.linked_square.as_mut();
            }
        }
        // A draw-off edge ends the lifetime of the transient render list.
        // Clean any interrupted frame before dropping its index storage.
        for i in 0..self.dynamic_count as usize {
            if let Some(index) = self.dynamic_sprites[i].take() {
                self.release_dynamic_sprite(index);
            }
        }
        self.dynamic_count = 0;
        self.dynamic_sprites = Vec::new();
        if crate::render::budget::RenderBudget::is_scoped() {
            self.free_dynamic_sprites = Vec::new();
            let retained = self
                .sprites
                .iter()
                .rposition(Option::is_some)
                .map_or(0, |last| last + 1);
            self.sprites.truncate(retained);
            self.sprites.shrink_to_fit();
        }
        self.overlay_pending = true;
        self.share_light_pending = true;
    }

    /// Called only by render teardown after a dynamic sprite's frame ends.
    /// Static scenery indices are never recycled.
    pub(crate) fn release_dynamic_sprite(&mut self, index: usize) {
        if self.sprites.get(index).is_some_and(|slot| slot.is_some()) {
            self.del_sprite(index);
            self.free_dynamic_sprites.push(index);
        }
    }

    pub(crate) fn del_sprite(&mut self, index: usize) {
        let Some(sprite) = self.sprites.get(index).and_then(|s| s.as_ref()) else {
            return;
        };
        let min_x = sprite.min_tile_x;
        let max_x = sprite.max_tile_x;
        let min_z = sprite.min_tile_z;
        let max_z = sprite.max_tile_z;
        let level = sprite.level;

        for tx in min_x..=max_x {
            for tz in min_z..=max_z {
                let Some(tile) = self
                    .squares
                    .slot_mut(level as usize, tx as usize, tz as usize)
                else {
                    continue;
                };

                for i in 0..tile.sprite_count as usize {
                    if tile.sprite(i) == Some(index) {
                        tile.sprite_count -= 1;
                        for j in i..tile.sprite_count as usize {
                            tile.set_sprite(j, tile.sprite(j + 1));
                            tile.sprite_span[j] = tile.sprite_span[j + 1];
                        }
                        tile.set_sprite(tile.sprite_count as usize, None);
                        break;
                    }
                }

                tile.sprite_spans = 0;
                for i in 0..tile.sprite_count as usize {
                    tile.sprite_spans |= tile.sprite_span[i];
                }
            }
        }

        self.sprites[index] = None;
    }

    /// `updateMousePicking(mouseX, mouseY)` from client-ts: arm the pick and
    /// reset the ground answer. Stays on the sim half — `doAction` (sim)
    /// arms it with the click coords; the render pass raycasts it and
    /// writes `ground_x`/`ground_z` for `game_loop` (sim) to consume.
    pub fn update_mouse_picking(&mut self, mouse_x: i32, mouse_y: i32) {
        self.click = true;
        self.click_x = mouse_x;
        self.click_y = mouse_y;
        self.ground_x = -1;
        self.ground_z = -1;
    }
}

/// Guarded tile lookup; the free function keeps the borrow scoped to the
/// `squares` field so the fill loop can touch other `World` fields between
/// tile accesses (a `&mut self` helper would hold the whole struct).
#[inline]
pub(crate) fn tile_at(squares: &FlatSquares, level: i32, x: i32, z: i32) -> Option<&Square> {
    squares.get(level, x, z)
}

#[inline]
pub(crate) fn tile_at_mut(
    squares: &mut FlatSquares,
    level: i32,
    x: i32,
    z: i32,
) -> Option<&mut Square> {
    squares.get_mut(level, x, z)
}

/// `groundh[level][x][z]` read (guarded; TS typed-array OOB is undefined).
pub(crate) fn ground_h(world: &World, level: i32, x: i32, z: i32) -> i32 {
    if level < 0 || x < 0 || z < 0 {
        return 0;
    }
    world
        .groundh
        .get(level as usize)
        .and_then(|l| l.get(x as usize))
        .and_then(|r| r.get(z as usize))
        .copied()
        .unwrap_or(0)
}

#[cfg(test)]
mod size_tests {
    use super::World;
    use crate::dash3d::Square;

    #[test]
    fn empty_tile_grid_is_pointer_sized() {
        let tiles = 4 * 104 * 104;
        let grid = tiles * std::mem::size_of::<Option<Box<Square>>>();
        assert_eq!(
            std::mem::size_of::<Option<Box<Square>>>(),
            8,
            "empty tiles must be a pointer, not an inlined Square"
        );
        assert!(
            std::mem::size_of::<Square>() < 200,
            "occupied Square must stay compact, got {}",
            std::mem::size_of::<Square>()
        );
        assert!(
            grid < 400_000,
            "boxed empty grid should be ~346 KB, got {grid}"
        );
    }

    #[test]
    fn fill_base_level_materializes_empty_squares() {
        let max_level = 1;
        let max_tile_x = 104;
        let max_tile_z = 104;
        let groundh = vec![
            vec![vec![0i32; max_tile_z as usize + 1]; max_tile_x as usize + 1];
            max_level as usize
        ];
        let mut w = World::new(groundh, max_tile_z, max_level, max_tile_x);
        w.fill_base_level(0);
        let mut n = 0usize;
        for x in 0..max_tile_x {
            for z in 0..max_tile_z {
                if w.square(0, x, z).is_some() {
                    n += 1;
                }
            }
        }
        assert_eq!(
            n,
            max_tile_x as usize * max_tile_z as usize,
            "base plane must be materialized, got {n} squares"
        );
        assert_eq!(w.min_level, 0);
    }

    #[test]
    fn base_fill_creates_empty_squares_and_preserves_existing_contents() {
        let mut world = World::new(vec![vec![vec![0; 4]; 5]; 2], 3, 2, 4);
        let mut occupied = Square::new(1, 1, 2);
        occupied.draw_level = 7;
        *world.squares.slot_mut(1, 1, 2) = Some(Box::new(occupied));

        world.fill_base_level(1);
        assert_eq!(world.min_level, 1);
        assert!(world.squares.level_slice(1).iter().all(Option::is_some));
        assert!(world.squares.level_slice(0).iter().all(Option::is_none));
        assert_eq!(world.square(1, 1, 2).unwrap().draw_level, 7);

        world.fill_base_level(1);
        assert_eq!(world.square(1, 1, 2).unwrap().draw_level, 7);
        world.reset_map();
        world.fill_base_level(1);
        assert!(world.squares.level_slice(1).iter().all(Option::is_some));
    }
}

#[cfg(test)]
mod sprite_reuse_tests {
    use super::*;

    /// A level-0 sprite covering the single tile `(tile, tile)`, centred on
    /// it, with `typecode`.
    fn tile_sprite(tile: i32, typecode: i32) -> Sprite {
        let centre = tile * 128 + 64;
        Sprite::new(
            0, 0, centre, centre, 0, tile, tile, tile, tile, typecode, 0, 0, 0, 0, 0,
        )
    }

    #[test]
    fn dynamic_sprite_slots_stay_bounded_across_frames() {
        let mut world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        assert_eq!(world.dynamic_sprite_storage_bytes(), 0);
        let mut render = crate::render::world::RenderWorld::new();
        let static_index = world.set_sprite(tile_sprite(0, 1), false).unwrap();
        assert_eq!(world.dynamic_sprite_storage_bytes(), 0);
        for _ in 0..1000 {
            let index = world.set_sprite(tile_sprite(1, 2), true).unwrap();
            render
                .set_sprite_model(&world, index, None)
                .expect("unscoped sprite clear stays within its render budget");
            assert_eq!(world.last_sprite_index(), Some(index));
            render.remove_sprites(&mut world);
            assert!(world.sprites[static_index].is_some());
            assert_eq!(world.square(0, 1, 1).unwrap().sprite_count, 0);
            assert_eq!(world.dynamic_count(), 0);
            assert_eq!(
                world.dynamic_sprite_storage_bytes(),
                MAX_DYNAMIC_SPRITES * std::mem::size_of::<Option<usize>>()
            );
        }
        assert_eq!(
            world.sprites.len(),
            2,
            "one static and one reusable dynamic slot"
        );
        // Repeated teardown cannot enqueue the same free index twice.
        render.remove_sprites(&mut world);
        assert_eq!(world.free_dynamic_sprites.len(), 1);
        world.reset_map();
        assert!(world.free_dynamic_sprites.is_empty());
        assert_eq!(world.last_sprite_index(), None);
        assert_eq!(world.set_sprite(tile_sprite(0, 3), true), Some(0));
        let independent = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        assert!(independent.sprites.is_empty());
        assert!(independent.free_dynamic_sprites.is_empty());
    }

    #[test]
    fn detach_releases_draw_storage_and_keeps_static_scene_for_reattach() {
        let mut world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        let static_index = world.set_sprite(tile_sprite(0, 1), false).unwrap();
        let dynamic = world.set_sprite(tile_sprite(1, 2), true).unwrap();
        let generation = world.static_loc_generation();
        assert_eq!(world.dynamic_count(), 1);
        assert!(world.dynamic_sprite_storage_bytes() > 0);
        world.dematerialize_overlay();
        world.dematerialize_overlay();
        assert_eq!(world.dynamic_sprite_storage_bytes(), 0);
        assert_eq!(world.dynamic_count(), 0);
        assert_eq!(world.static_loc_generation(), generation);
        assert!(world.sprites[static_index].is_some());
        assert!(world.sprites[dynamic].is_none());
        assert_eq!(world.square(0, 1, 1).unwrap().sprite_count, 0);
        assert_eq!(world.free_dynamic_sprites, [dynamic]);
        let reattached = world.set_sprite(tile_sprite(1, 2), true).unwrap();
        assert_eq!(reattached, dynamic);
        // A map reset discards old render indices before arena indices can
        // be reused by the replacement scene.
        world.reset_map();
        let replacement = world.set_sprite(tile_sprite(0, 3), false).unwrap();
        world.dematerialize_overlay();
        assert_eq!(world.dynamic_sprite_storage_bytes(), 0);
        assert!(world.sprites[replacement].is_some());
    }
}

#[cfg(test)]
mod static_loc_observation_tests {
    use super::*;

    fn tiny_world() -> World {
        World::new(vec![vec![vec![0; 8]; 8]; 1], 7, 1, 7)
    }

    fn scene_typecode(id: i32) -> i32 {
        0x4000_0000 | (id << 14)
    }

    #[test]
    fn static_add_and_remove_bump_generation() {
        let mut world = tiny_world();
        assert_eq!(world.static_loc_generation(), 0);

        assert!(world.add_scenery(0, 2, 3, 0, scene_typecode(9), 10, 1, 1, 0, 0, 0, 0, 0));
        assert_eq!(world.static_loc_generation(), 1);
        assert!(world.get_scene(0, 2, 3).is_some());

        world.del_loc(0, 2, 3);
        assert_eq!(world.static_loc_generation(), 2);
        assert!(world.get_scene(0, 2, 3).is_none());
    }

    #[test]
    fn no_op_and_failed_static_ops_do_not_bump() {
        let mut world = tiny_world();
        world.del_loc(0, 2, 3);
        assert_eq!(world.static_loc_generation(), 0);

        assert!(!world.add_scenery(0, 20, 20, 0, scene_typecode(1), 10, 1, 1, 0, 0, 0, 0, 0));
        assert_eq!(world.static_loc_generation(), 0);

        for id in 0..5 {
            assert!(world.add_scenery(0, 1, 1, 0, scene_typecode(id), 10, 1, 1, 0, 0, 0, 0, 0));
        }
        let gen = world.static_loc_generation();
        assert_eq!(gen, 5);
        assert!(!world.add_scenery(0, 1, 1, 0, scene_typecode(5), 10, 1, 1, 0, 0, 0, 0, 0));
        assert_eq!(world.static_loc_generation(), gen);
    }

    #[test]
    fn multi_tile_static_loc_bumps_once() {
        let mut world = tiny_world();
        assert!(world.add_scenery(0, 2, 2, 0, scene_typecode(4), 10, 2, 2, 0, 0, 0, 0, 0));
        assert_eq!(world.static_loc_generation(), 1);
        world.del_loc(0, 2, 2);
        assert_eq!(world.static_loc_generation(), 2);
        assert!(world.get_scene(0, 2, 2).is_none());
    }

    #[test]
    fn dynamic_churn_does_not_bump_static_generation() {
        let mut world = tiny_world();
        assert!(world.add_scenery(0, 1, 1, 0, scene_typecode(8), 10, 1, 1, 0, 0, 0, 0, 0));
        let gen = world.static_loc_generation();
        let index = world
            .add_dynamic(0, 192, 0, 192, scene_typecode(2), 0, 0, false)
            .expect("dynamic sprite");
        world.release_dynamic_sprite(index);
        assert_eq!(world.static_loc_generation(), gen);
        assert!(world.get_scene(0, 1, 1).is_some());
    }

    #[test]
    fn reset_map_bumps_static_generation() {
        let mut world = tiny_world();
        assert!(world.add_scenery(0, 1, 1, 0, scene_typecode(8), 10, 1, 1, 0, 0, 0, 0, 0));
        world.reset_map();
        assert_eq!(world.static_loc_generation(), 2);
        assert!(world.get_scene(0, 1, 1).is_none());
        world.reset_map();
        assert_eq!(world.static_loc_generation(), 3);
    }
}

#[cfg(test)]
mod overlay_scope_tests {
    use super::*;
    use crate::dash3d::TerrainOverlayShape;
    use crate::render::budget::{RenderBudget, RenderBudgetLimits};

    fn ground_world() -> World {
        World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4)
    }

    fn stamp_plain(world: &mut World) {
        world.set_ground(
            0,
            1,
            1,
            TerrainOverlayShape::PLAIN,
            0,
            -1,
            0,
            0,
            0,
            0,
            100,
            100,
            100,
            100,
            100,
            100,
            100,
            100,
            0,
            0,
        );
    }

    #[test]
    fn set_ground_under_scope_records_inputs_without_materializing_mesh() {
        let budget = RenderBudget::new(RenderBudgetLimits::new(
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ));
        let _scope = budget.scope();
        let mut world = ground_world();
        stamp_plain(&mut world);
        let (stamped, quick, ground) = match world.square(0, 1, 1) {
            Some(tile) => (
                tile.overlay_stamp.is_some(),
                tile.quick_ground.is_some(),
                tile.ground.is_some(),
            ),
            None => panic!("scoped set_ground must create the stamped tile"),
        };
        assert!(stamped, "scoped set_ground records the overlay inputs");
        assert!(
            !quick && !ground,
            "scoped set_ground must not materialize the render mesh"
        );
        assert!(
            world.overlay_pending,
            "scoped set_ground flags the pending host attach"
        );
    }

    #[test]
    fn set_ground_unscoped_still_materializes_mesh() {
        let mut world = ground_world();
        stamp_plain(&mut world);
        let (stamped, quick) = match world.square(0, 1, 1) {
            Some(tile) => (tile.overlay_stamp.is_some(), tile.quick_ground.is_some()),
            None => panic!("unscoped set_ground must create the stamped tile"),
        };
        assert!(stamped, "legacy set_ground records the overlay inputs");
        assert!(
            quick,
            "unscoped legacy set_ground materializes the render mesh"
        );
        assert!(
            !world.overlay_pending,
            "legacy set_ground leaves nothing pending"
        );
    }
}
