use super::*;

impl ClientBuild {
    /// `finishBuild(world, collision)` from client-ts (ClientBuild.ts
    /// 75-497): the ground-colour/light pass, the layer pass, `pushDown`
    /// for `LinkBelow` tiles, and the occluder pass. `cache` supplies the
    /// flo table, `texture_averages` the per-texture average brightness
    /// (TS `Pix3D.getTextureAverage`; the `Client`-side mirror the renderer
    /// refreshes, since the scene build runs on the sim loop),
    /// `groundh`/`mapl` are the `Client`'s scene grids read through the TS
    /// constructor references. Ends with the `World.shareLight` call (TS
    /// 331) so loc/wall/decor models are lit as the TS `finishBuild` does.
    pub fn finish_build(
        &mut self,
        cache: &Cache,
        texture_averages: &[i32; 50],
        world: &mut World,
        collisions: &mut [Arc<CollisionMap>; 4],
        groundh: &LevelHeightmaps,
        mapl: &[Vec<Vec<u8>>],
    ) {
        Self::apply_collision_and_push_down(world, collisions, mapl, false);

        finish_ground::run(self, cache, texture_averages, world, groundh, mapl);

        // TS 331: `world?.shareLight(64, 768, -50, -10, -50)`. Task 3b:
        // the models live on the render side now, so `finishBuild` only
        // flags the pass; the renderer runs it over its lazily-decoded
        // models on the first frame after the build. A headless client
        // leaves the flag pending and never decodes a model.
        world.share_light_pending = true;

        // Task 5 rule 6: the overlay meshes were only built when headed
        // (`World.overlay_mesh`); the renderer materializes them from the
        // tile stamps on its first frame after the build. A headless
        // client leaves the flag pending and never pays the mesh.
        world.overlay_pending = true;

        Self::push_down_link_below(world, mapl);

        finish_occluder::run(self, world, groundh);
    }

    /// Headless finish path: applies `MapFlag::BLOCK` collision bits and
    /// `LinkBelow` `push_down` (everything `SharedRegionBase::extract` and
    /// headless gameplay consume), skipping the lightmap, 10x10 ground-colour
    /// blend, and occluder passes for a `World` that will be discarded.
    pub fn finish_build_headless(
        world: &mut World,
        collisions: &mut [Arc<CollisionMap>; 4],
        mapl: &[Vec<Vec<u8>>],
    ) {
        Self::apply_collision_and_push_down(world, collisions, mapl, true);
    }

    fn apply_collision_and_push_down(
        world: &mut World,
        collisions: &mut [Arc<CollisionMap>; 4],
        mapl: &[Vec<Vec<u8>>],
        push_down_now: bool,
    ) {
        // TS 76-90: `MapFlag.Block` tiles block their LinkBelow-corrected
        // level's collision grid.
        Self::apply_collision(collisions, mapl);
        if push_down_now {
            Self::push_down_link_below(world, mapl);
        }
    }

    fn apply_collision(collisions: &mut [Arc<CollisionMap>; 4], mapl: &[Vec<Vec<u8>>]) {
        for level in 0..BuildArea::LEVELS {
            for x in 0..BuildArea::SIZE {
                for z in 0..BuildArea::SIZE {
                    Self::apply_collision_tile(collisions, mapl, level, x, z);
                }
            }
        }
    }

    fn apply_collision_tile(
        collisions: &mut [Arc<CollisionMap>; 4],
        mapl: &[Vec<Vec<u8>>],
        level: i32,
        x: i32,
        z: i32,
    ) {
        if mapl[level as usize][x as usize][z as usize] as i32 & MapFlag::BLOCK == 0 {
            return;
        }
        let true_level = if mapl[1][x as usize][z as usize] as i32 & MapFlag::LINK_BELOW != 0 {
            level - 1
        } else {
            level
        };
        if true_level >= 0 {
            Arc::make_mut(&mut collisions[true_level as usize]).block_ground(x, z);
        }
    }

    fn push_down_link_below(world: &mut World, mapl: &[Vec<Vec<u8>>]) {
        // TS 333-339: `LinkBelow` tiles are pushed down a level.
        for x in 0..BuildArea::SIZE {
            for z in 0..BuildArea::SIZE {
                if mapl[1][x as usize][z as usize] as i32 & MapFlag::LINK_BELOW != 0 {
                    world.push_down(x, z);
                }
            }
        }
    }
}
