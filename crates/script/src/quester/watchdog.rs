//! Compact no-progress watchdog: warn at three unchanged step boundaries and
//! park at eight. Unlike the slot's wall-clock wedge watchdog and Gatherer's
//! gameplay-tick idle bound, this counts completed/failed Quester boundaries.
//! Lifecycle freezes and releases discard the prior signature/count window.
//! A completed attempt of a budgeted step (see `attempt_completed`) clears the
//! count: that step's own `max_attempts` bounds its retries instead.

use api::selected::FactKey;
use api::WorldTile;
use std::hash::{Hash, Hasher};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchdogAction {
    None,
    Warn,
    Park,
}

#[derive(Default)]
pub struct Watchdog {
    last: u64,
    same: u8,
}

impl Watchdog {
    pub fn unchanged(&self) -> u8 {
        self.same
    }

    /// One attempt of a budgeted step ran and showed its content failure
    /// signal, so it changed the world even though no tracked fact moved.
    /// Clears the unchanged count; the step's `max_attempts` is then the bound.
    pub fn attempt_completed(&mut self) {
        self.same = 0;
    }

    pub fn observe(
        &mut self,
        stage: Option<&FactKey>,
        tile: Option<WorldTile>,
        inv: &[(i32, i32)],
        worn: &[i32],
        combat_xp: i32,
    ) -> WatchdogAction {
        let signature = signature(stage, tile, inv, worn, combat_xp);
        if signature == self.last {
            self.same = self.same.saturating_add(1);
        } else {
            self.last = signature;
            self.same = 0;
        }
        match self.same {
            8.. => WatchdogAction::Park,
            3.. => WatchdogAction::Warn,
            _ => WatchdogAction::None,
        }
    }
}

fn signature(
    stage: Option<&FactKey>,
    tile: Option<WorldTile>,
    inv: &[(i32, i32)],
    worn: &[i32],
    combat_xp: i32,
) -> u64 {
    let mut hasher = rustc_hash();
    if let Some(stage) = stage {
        stage.0.hash(&mut hasher);
    }
    if let Some(tile) = tile {
        tile.x.hash(&mut hasher);
        tile.z.hash(&mut hasher);
        tile.level.hash(&mut hasher);
    }
    inv.hash(&mut hasher);
    worn.hash(&mut hasher);
    combat_xp.hash(&mut hasher);
    hasher.finish()
}

fn rustc_hash() -> impl Hasher {
    std::collections::hash_map::DefaultHasher::new()
}
