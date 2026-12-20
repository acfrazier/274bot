use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use api::snapshot::WorldTile;
use nav_planner::router::{Leg, Route};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Facts {
    pub settings_generation: u64,
    pub active: bool,
    pub base_x: i32,
    pub base_z: i32,
    pub here: Option<WorldTile>,
    pub route: u64,
    pub click: Option<WorldTile>,
    pub trail: u64,
    pub run_on: bool,
}

#[derive(Default)]
pub(crate) struct Cache {
    slots: HashMap<String, Facts>,
    route_fingerprints: HashMap<String, (u64, usize, u64)>,
}

impl Cache {
    pub fn invalidate(&mut self, name: &str) {
        self.slots.remove(name);
        self.route_fingerprints.remove(name);
    }

    /// The route fingerprint, reusing the last hash when the arm's route
    /// generation and the route address are unchanged. A `None` generation
    /// (no walk arm, or a live route) always rehashes.
    pub fn route_fingerprint_cached(
        &mut self,
        name: &str,
        generation: Option<u64>,
        route: Option<&Route>,
    ) -> u64 {
        let (Some(generation), Some(route)) = (generation, route) else {
            return route_fingerprint(route);
        };
        let ptr = std::ptr::addr_of!(*route) as usize;
        if let Some((seen_generation, seen_ptr, cached)) = self.route_fingerprints.get(name) {
            if *seen_generation == generation && *seen_ptr == ptr {
                return *cached;
            }
        }
        let fingerprint = route_fingerprint(Some(route));
        self.route_fingerprints
            .insert(name.to_owned(), (generation, ptr, fingerprint));
        fingerprint
    }

    /// Copy the small fact key before borrowing the route owner. The slot's
    /// frame callback compares it without holding either process-wide lock.
    pub fn last_frame(&self, name: &str) -> Option<Facts> {
        self.slots.get(name).copied()
    }

    /// Record the completed paint, including any trail retirement. Each slot
    /// owns its sequential frame callback.
    pub fn record(&mut self, name: &str, facts: Facts) {
        self.slots.insert(name.to_owned(), facts);
    }
}

/// Per slot: the script route the installed nav paint draws, and the frame
/// mailbox generation already credited. Only a frame the slot's renderer
/// published after the paint was installed counts as a painted frame.
#[cfg(feature = "scenario-luau")]
#[derive(Default)]
pub(crate) struct ScriptPaintCredits {
    slots: HashMap<String, (u64, u64)>,
}

#[cfg(feature = "scenario-luau")]
impl ScriptPaintCredits {
    /// A publish replaced the slot's nav paint. It draws script route
    /// `route`, or no script route. `generation` is the slot's frame
    /// mailbox generation before any frame painted with the new paint.
    pub fn installed(&mut self, name: &str, route: Option<u64>, generation: u64) {
        match route {
            Some(route) => {
                self.slots.insert(name.to_owned(), (route, generation));
            }
            None => self.forget(name),
        }
    }

    /// The slot's frame mailbox reads `generation`. Returns the installed
    /// script route and the number of frames painted with it since the
    /// last look.
    pub fn painted(&mut self, name: &str, generation: u64) -> Option<(u64, u64)> {
        let (route, seen) = self.slots.get_mut(name)?;
        let frames = generation.checked_sub(*seen).filter(|&frames| frames > 0)?;
        *seen = generation;
        Some((*route, frames))
    }

    pub fn forget(&mut self, name: &str) {
        self.slots.remove(name);
    }
}

fn tile_hash<H: Hasher>(tile: WorldTile, state: &mut H) {
    tile.x.hash(state);
    tile.z.hash(state);
    tile.level.hash(state);
}

/// Fingerprint only the route facts visible in the overlay. Requirements and
/// tick cost can change without changing path, caption, or hull geometry.
pub(crate) fn route_fingerprint(route: Option<&Route>) -> u64 {
    let mut state = DefaultHasher::new();
    let Some(route) = route else {
        return state.finish();
    };
    for leg in &route.legs {
        match leg {
            Leg::Walk { tiles } => {
                0u8.hash(&mut state);
                tiles.len().hash(&mut state);
                for &tile in tiles {
                    tile_hash(tile, &mut state);
                }
            }
            Leg::Transport { edge } => {
                1u8.hash(&mut state);
                edge.kind.hash(&mut state);
                tile_hash(edge.at, &mut state);
                tile_hash(edge.to, &mut state);
                edge.loc_id.hash(&mut state);
            }
            Leg::Operate { action } => {
                2u8.hash(&mut state);
                tile_hash(action.at, &mut state);
                action.loc_id.hash(&mut state);
            }
        }
    }
    state.finish()
}

pub(crate) fn trail_fingerprint(path: &[(i32, i32)]) -> u64 {
    let mut state = DefaultHasher::new();
    path.hash(&mut state);
    state.finish()
}
