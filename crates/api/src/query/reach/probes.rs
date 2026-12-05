use super::*;

/// Collision probes used by the shared walk-arrival rule. Cached scene views
/// answer from their origin's flood ranks; packed goals use the same bounded
/// collision BFS without retaining a scene or adding per-bot state.
pub trait ArrivalProbe {
    fn can_reach_from(
        &self,
        origin: WorldTile,
        destination: WorldTile,
        options: &SceneReachOptions,
    ) -> bool;
    fn walkable(&self, tile: WorldTile) -> bool;
    fn probeable(&self, tile: WorldTile) -> bool;
}

impl ArrivalProbe for ReachQueryView {
    fn can_reach_from(
        &self,
        origin: WorldTile,
        destination: WorldTile,
        options: &SceneReachOptions,
    ) -> bool {
        self.flooded_from(origin) && self.can_reach(destination, options)
    }

    fn walkable(&self, tile: WorldTile) -> bool {
        ReachQueryView::walkable(self, tile)
    }

    fn probeable(&self, tile: WorldTile) -> bool {
        ReachQueryView::probeable(self, tile)
    }
}

/// A borrowed collision surface for packed arrival goals. Scratch is reused
/// across candidate probes and dropped with this call-local adapter. At most
/// eight neighbours per permitted expansion can enter its queue/visited set.
pub struct CollisionArrivalProbe<F> {
    collision_at: F,
    scratch: std::cell::RefCell<ReachScratch>,
}

impl<F: Fn(WorldTile) -> Option<i32>> CollisionArrivalProbe<F> {
    pub fn new(collision_at: F) -> Self {
        Self {
            collision_at,
            scratch: std::cell::RefCell::new(ReachScratch::default()),
        }
    }
}

impl<F: Fn(WorldTile) -> Option<i32>> ArrivalProbe for CollisionArrivalProbe<F> {
    fn can_reach_from(
        &self,
        origin: WorldTile,
        destination: WorldTile,
        options: &SceneReachOptions,
    ) -> bool {
        if origin.level != destination.level
            || (!options.adjacent_ok && !self.walkable(destination) && origin != destination)
        {
            return false;
        }
        let flags = |x, z| {
            (self.collision_at)(WorldTile {
                x,
                z,
                level: origin.level,
            })
        };
        let reach: LocalReach<'_, dyn Fn(i32, i32) -> Option<i32>> = LocalReach {
            flags: &flags,
            from: (origin.x, origin.z),
            to: (destination.x, destination.z),
            max_steps: options.max_steps.unwrap_or(400),
            adjacent_ok: options.adjacent_ok,
        };
        can_reach_local(&reach, &mut self.scratch.borrow_mut())
    }

    fn walkable(&self, tile: WorldTile) -> bool {
        flags_open((self.collision_at)(tile), CollisionFlag::SQ_BLOCKED)
    }

    fn probeable(&self, tile: WorldTile) -> bool {
        (self.collision_at)(tile).is_some()
    }
}
