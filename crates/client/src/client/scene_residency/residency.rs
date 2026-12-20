//! Residency control: whether this client keeps a 3D World, hydrating it on
//! demand from the installed region plus the loc overlay.
use super::types::*;
use super::*;

impl Client {
    /// Whether this client keeps a 3D `World` (see
    /// [`Self::set_render_world_wanted`]).
    pub fn render_world_wanted(&self) -> bool {
        self.render_world_wanted
    }

    /// Demand or release the 3D `World`. Releasing drops it at once; the
    /// simulation keeps running from the shared region and this client's
    /// loc overlay. Demanding it while the scene is built hydrates it now,
    /// so a renderer attached this frame paints the current scene; before
    /// the first build an empty world stands in until `map_build`.
    pub fn set_render_world_wanted(&mut self, wanted: bool) {
        self.render_world_wanted = wanted;
        if !wanted {
            self.world = None;
        } else if self.world.is_none() {
            self.hydrate_world();
        }
    }

    /// A renderer is about to read the 3D world: hydrate it when absent. It
    /// stays while `draw` is on (map builds keep it) or while wanted.
    pub fn ensure_render_world(&mut self) {
        if self.world.is_none() {
            self.hydrate_world();
        }
    }

    /// Whether `map_build` keeps a 3D world: wanted, or a head is drawing.
    pub(super) fn world_resident(&self) -> bool {
        self.render_world_wanted || self.draw
    }

    pub fn world(&self) -> Option<&World> {
        self.world.as_deref()
    }

    pub fn world_mut(&mut self) -> Option<&mut World> {
        self.world.as_deref_mut()
    }

    /// Rebuild the 3D `World` from the installed region: the map squares
    /// (re-read from the prepared map archive when the parked bytes were
    /// released), then the loc changes and ground objects since the build.
    pub fn hydrate_world(&mut self) {
        let base = self.region.clone();
        let Some(params) = base.build_params().filter(|_| self.scene_state == 2) else {
            let mut world = Box::new(World::new(
                (*self.groundh).clone(),
                BuildArea::SIZE,
                BuildArea::LEVELS,
                BuildArea::SIZE,
            ));
            world.overlay_mesh = self.draw;
            self.world = Some(world);
            return;
        };
        let mut world = {
            let data = self.square_data();
            self.build_scene(
                &data,
                params,
                None,
                Some(&base),
                SceneBuildMode::Retain {
                    overlay_mesh: self.draw,
                },
            )
            .world
        };
        self.replay_overlay(&mut world);
        self.world = Some(world);
        for (x, z) in self.ground_obj.tiles_on_level(self.minusedlevel) {
            self.show_object(x, z);
        }
        self.minimap_level = -1;
    }

    // ---- region accessors --------------------------------------------

    /// The shared simulation result of the last build.
    pub fn region(&self) -> &Arc<SharedRegionBase> {
        &self.region
    }

    /// Tiles whose locs changed since the last build.
    pub fn loc_overlay(&self) -> &LocOverlay {
        &self.loc_overlay
    }

    /// Bumped by every applied loc change.
    pub fn loc_generation(&self) -> u64 {
        self.loc_generation
    }

    /// Bumped whenever a build (or logout) installs new scene state.
    pub fn region_build_generation(&self) -> u64 {
        self.region_build_generation
    }

    /// Writable collision plane; copies the plane when it is shared.
    pub fn collision_mut(&mut self, level: usize) -> &mut CollisionMap {
        Arc::make_mut(&mut self.collision[level])
    }

    /// Writable heights; copies them when shared.
    pub fn groundh_mut(&mut self) -> &mut LevelHeightmaps {
        Arc::make_mut(&mut self.groundh)
    }

    /// Writable map flags; copies them when shared.
    pub fn mapl_mut(&mut self) -> &mut MapFlags {
        Arc::make_mut(&mut self.mapl)
    }
}
