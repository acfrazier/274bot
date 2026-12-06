use super::*;

/// The first Load request remains the logical owner while native repair walks
/// use their own request IDs. Only an active compatibility walk allocates this.
pub(crate) struct CompatWalk {
    pub(crate) run: api::selected::RunKey,
    pub(crate) request_id: u64,
    pub(crate) generation: u64,
    pub(crate) key: (WorldTile, i32, bool, bool, bool, ZoneExempt),
    pub(crate) exclusions: Option<Arc<ScriptRouteExclusions>>,
    /// Taken once when the direct traveller hands ownership to the API seat.
    pub(crate) outer: Option<script::native::OuterWalk>,
}

/// Ten distinct observed ticks identify a sustained wait before the default
/// 60-tick hop budget. This controls logging only and never delays or retries.
pub(crate) const WALK_NO_PROGRESS_INFO_TICKS: u32 = 10;

pub(crate) struct WalkNoProgress {
    pub(crate) request_id: u64,
    pub(crate) tile: WorldTile,
    pub(crate) last_tick: u32,
    pub(crate) ticks: u32,
    pub(crate) reported: bool,
}

impl Default for WalkNoProgress {
    fn default() -> Self {
        Self {
            request_id: 0,
            tile: WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            last_tick: 0,
            ticks: 0,
            reported: false,
        }
    }
}

impl WalkNoProgress {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Return the tick count once, on the first threshold crossing in an
    /// episode. Repeated snapshots do not count. Movement starts a new episode.
    pub(crate) fn observe(&mut self, request_id: u64, tile: WorldTile, tick: u32) -> Option<u32> {
        if request_id == 0 {
            self.reset();
            return None;
        }
        if self.request_id != request_id {
            self.request_id = request_id;
            self.tile = tile;
            self.last_tick = tick;
            self.ticks = 0;
            self.reported = false;
            return None;
        }

        if self.tile != tile {
            self.tile = tile;
            self.last_tick = tick;
            self.ticks = 0;
            self.reported = false;
            return None;
        }

        let elapsed = nav_executor::TickCount::credit_since(self.last_tick, tick);
        self.last_tick = tick;
        self.ticks = self.ticks.saturating_add(elapsed);
        if !self.reported && self.ticks >= WALK_NO_PROGRESS_INFO_TICKS {
            self.reported = true;
            Some(self.ticks)
        } else {
            None
        }
    }
}
