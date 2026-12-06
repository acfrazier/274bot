//! The walk-wait observation and the borrowed arrival reach that the seat client
//! reads when it settles a walk.

use crate::native::snapshot_source::{NativeFactsInput, ReachViewInput, SnapshotInput};
use crate::native::walk_wait::{HostOutcome, Observation, WalkKey};
use crate::native::WalkCancelReason;
use api::identity::RequestId;
use api::query::{ArrivalProbe, SceneReachOptions};
use api::snapshot::WorldTile;

/// A borrowed view of the same flood ranks the JS adapter reads. No snapshot
/// arrays are copied into the synchronous Luau run.
struct BorrowedReach<'a>(ReachViewInput<'a>);

impl BorrowedReach<'_> {
    fn index(&self, tile: WorldTile) -> Option<usize> {
        let view = self.0;
        if !view.available || view.width <= 0 || view.height <= 0 || tile.level != view.level {
            return None;
        }
        let x = tile.x.checked_sub(view.base_x)?;
        let z = tile.z.checked_sub(view.base_z)?;
        (x >= 0 && z >= 0 && x < view.width && z < view.height)
            .then(|| {
                (x as usize)
                    .checked_mul(view.height as usize)?
                    .checked_add(z as usize)
            })
            .flatten()
    }

    fn bit(&self, words: &[u32], tile: WorldTile) -> bool {
        let Some(index) = self.index(tile) else {
            return false;
        };
        words
            .get(index / 32)
            .is_some_and(|word| word & (1 << (index % 32)) != 0)
    }
}

impl ArrivalProbe for BorrowedReach<'_> {
    fn can_reach_from(
        &self,
        origin: WorldTile,
        destination: WorldTile,
        options: &SceneReachOptions,
    ) -> bool {
        if self
            .index(origin)
            .and_then(|index| self.0.exact_rank.get(index))
            != Some(&0)
        {
            return false;
        }
        let Some(index) = self.index(destination) else {
            return false;
        };
        let (bits, ranks) = if options.adjacent_ok {
            (self.0.reachable_adj, self.0.adjacent_rank)
        } else {
            (self.0.reachable, self.0.exact_rank)
        };
        bits.get(index / 32)
            .is_some_and(|word| word & (1 << (index % 32)) != 0)
            && ranks.get(index).is_some_and(|rank| {
                *rank != u16::MAX && u32::from(*rank) <= options.max_steps.unwrap_or(400)
            })
    }

    fn walkable(&self, tile: WorldTile) -> bool {
        self.bit(self.0.walkable, tile)
    }

    fn probeable(&self, tile: WorldTile) -> bool {
        self.index(tile).is_some()
    }
}

/// One walk wait's host-owned outcome, judged against the run's intent baselines.
pub(super) struct WalkObservation<'a, 's, 'n> {
    pub(super) input: &'a SnapshotInput<'s>,
    pub(super) native: &'a NativeFactsInput<'n>,
    pub(super) token: RequestId,
    pub(super) intent_baseline: u64,
    pub(super) manual_takeover_seq: u64,
}

impl Observation for WalkObservation<'_, '_, '_> {
    fn outcome(&self) -> HostOutcome {
        let native = self.native;
        HostOutcome {
            seq: native.walk_outcome_seq,
            generation: native.walk_outcome_generation,
            request_id: native.walk_outcome_request_id,
            failed: native.walk_outcome_failed,
            blocked: native.walk_outcome_blocked,
            no_path: native.walk_outcome_no_path,
            key: WalkKey {
                tile: WorldTile {
                    x: native.walk_outcome_x,
                    z: native.walk_outcome_z,
                    level: native.walk_outcome_level,
                },
                radius: native.walk_outcome_radius,
                allow_teleports: Some(native.walk_outcome_allow_teleports),
            },
        }
    }

    fn cancelled(&self) -> bool {
        self.input.user_move_intent_seq > self.intent_baseline
            || self.manual_takeover_seq > self.intent_baseline
            || (self.native.walk_outcome_request_id == self.token.get()
                && self.input.walk_outcome_cancel_reason == WalkCancelReason::UserInput)
    }

    fn arrived(&self, key: WalkKey) -> bool {
        let Some(here) = self.input.here else {
            return false;
        };
        let me = WorldTile {
            x: here.x,
            z: here.z,
            level: here.level,
        };
        let reach = BorrowedReach(self.input.reach);
        api::query::is_arrived(me, key.tile, key.radius, || &reach)
    }

    fn moving(&self) -> Option<bool> {
        self.native.local_player_moving
    }
}
