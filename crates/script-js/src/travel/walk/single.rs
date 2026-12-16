//! The single native walk: options, the begin step and the `Walk` machine.

use super::*;

/// Request-level walk overrides: avoid/cross zones and the two consent overrides.
#[derive(Default)]
pub struct WalkOptions {
    pub avoid: Vec<InspectAvoidWire>,
    pub cross: Vec<String>,
    pub allow_prereq_dialogue: Option<bool>,
    pub allow_quest_start: Option<bool>,
}

impl WalkOptions {
    pub(in crate::travel) fn is_empty(&self) -> bool {
        self.avoid.is_empty()
            && self.cross.is_empty()
            && self.allow_prereq_dialogue.is_none()
            && self.allow_quest_start.is_none()
    }
}

/// Everything one native walk request is armed with, short of the context.
pub(in crate::travel) struct WalkBegin {
    pub(in crate::travel) dest: WorldTile,
    pub(in crate::travel) radius: i32,
    pub(in crate::travel) timeout_ms: u64,
    pub(in crate::travel) allow_teleports: bool,
    pub(in crate::travel) options: WalkOptions,
    pub(in crate::travel) compat_tile_intent: bool,
    pub(in crate::travel) track_door_crossing: bool,
}

/// One native walk: arrival check, then the settled outcome. Frozen
/// `walkResilient`'s baked `walkTo`; `walk-hops` and `walk-resilient` share it.
pub struct Walk {
    pub(in crate::travel) token: u64,
    pub(in crate::travel) dest: WorldTile,
    pub(in crate::travel) radius: i32,
    pub(in crate::travel) allow_teleports: bool,
    pub(in crate::travel) options: Option<Box<WalkOptions>>,
    pub(in crate::travel) compat_tile_intent: bool,
    pub(in crate::travel) track_door_crossing: bool,
}

impl Walk {
    /// Compat `Traversal` walks preserve a walkable requested tile as route end.
    pub fn begin_compat_avoiding(
        dest: WorldTile,
        radius: i32,
        timeout_ms: u64,
        allow_teleports: bool,
        options: WalkOptions,
        host: &mut dyn Host,
    ) -> Result<Self, bool> {
        Self::begin_with_intent(
            WalkBegin {
                dest,
                radius,
                timeout_ms,
                allow_teleports,
                options,
                compat_tile_intent: true,
                track_door_crossing: false,
            },
            host,
        )
    }

    pub(in crate::travel) fn begin_opening_segment(
        dest: WorldTile,
        radius: i32,
        timeout_ms: u64,
        compat_tile_intent: bool,
        host: &mut dyn Host,
    ) -> Result<Self, bool> {
        let track_door_crossing = host.has(LOG);
        Self::begin_with_intent(
            WalkBegin {
                dest,
                radius,
                timeout_ms,
                allow_teleports: false,
                options: WalkOptions::default(),
                compat_tile_intent,
                track_door_crossing,
            },
            host,
        )
    }

    pub(in crate::travel) fn begin_with_intent(
        begin: WalkBegin,
        host: &mut dyn Host,
    ) -> Result<Self, bool> {
        let WalkBegin {
            dest,
            radius,
            timeout_ms,
            allow_teleports,
            options,
            compat_tile_intent,
            track_door_crossing,
        } = begin;
        host.take_repath();
        if here().is_none() {
            return Err(false);
        }

        if host.arrived(dest, radius) {
            return Err(true);
        }

        let token = host
            .walk_wait(&json!({
                "op": "begin",
                "x": dest.x,
                "z": dest.z,
                "level": dest.level,
                "radius": radius,
                "allow_teleports": allow_teleports,
                "intent_baseline": host.user_move_intent_baseline(),
            }))
            .as_u64()
            .unwrap_or(0);
        let options = (!options.is_empty()).then(|| Box::new(options));
        let walk = Self {
            token,
            dest,
            radius,
            allow_teleports,
            options,
            compat_tile_intent,
            track_door_crossing,
        };
        host.emit(walk.request());
        host.clock().arm(timeout_ms);
        Ok(walk)
    }
    /// Stop the old follow and submit a fresh route request while preserving
    /// the walk's overall deadline.
    pub fn repath(&mut self, host: &mut dyn Host) -> bool {
        if here().is_none() {
            return false;
        }
        let WorldTile { x, z, level } = self.dest;
        let token = host
            .walk_wait(&json!({
                "op": "begin",
                "x": x,
                "z": z,
                "level": level,
                "radius": self.radius,
                "allow_teleports": self.allow_teleports,
                "intent_baseline": host.user_move_intent_baseline(),
            }))
            .as_u64()
            .unwrap_or(0);
        if token == 0 {
            return false;
        }
        let previous = self.token;
        self.token = token;
        host.emit(InteractReq::AbortWalk {
            request_id: previous,
        });
        host.emit(self.request());
        true
    }

    /// `Some(settled)` once the walk wait settled or timed out. A timeout
    /// stops the host follow (as a returned frozen `walkResilient` has
    /// stopped its walker). The bool is the wait's value, not `isArrived`:
    /// a closest terminal is true here and the ladder re-checks arrival.
    pub fn step(&self, host: &mut dyn Host) -> Option<bool> {
        host.walk_wait_update_baseline(self.token, host.user_move_intent_baseline());
        let settled = host
            .walk_wait(&json!({ "op": "settled", "token": self.token }))
            .as_bool()
            .unwrap_or(false);
        if settled {
            return Some(
                host.walk_wait(&json!({ "op": "value", "token": self.token }))
                    .as_bool()
                    .unwrap_or(false),
            );
        }
        if host.walk_wait_take_rearm(self.token) {
            host.emit(self.request());
        }
        if !host.clock().bound_reached() {
            return None;
        }
        self.abort(host);
        Some(false)
    }

    pub fn abort(&self, host: &mut dyn Host) {
        host.emit(self.release());
    }

    /// The host walk this wait is for.
    pub(in crate::travel) fn request(&self) -> InteractReq {
        let WorldTile { x, z, level } = self.dest;
        let (avoid, cross, allow_prereq_dialogue, allow_quest_start) =
            self.options.as_ref().map_or_else(
                || (Vec::new(), Vec::new(), None, None),
                |options| {
                    (
                        options.avoid.clone(),
                        options.cross.clone(),
                        options.allow_prereq_dialogue,
                        options.allow_quest_start,
                    )
                },
            );
        if self.radius > 0 {
            InteractReq::WalkNear {
                x,
                z,
                level,
                radius: self.radius,
                compat_tile_intent: self.compat_tile_intent,
                allow_teleports: self.allow_teleports,
                allow_wilderness: true,
                allow_bank_fetch: true,
                request_id: self.token,
                track_door_crossing: self.track_door_crossing,
                cross,
                avoid,
                allow_prereq_dialogue,
                allow_quest_start,
                allow_danger_zones: false,
            }
        } else {
            InteractReq::Walk {
                x,
                z,
                level,
                allow_teleports: self.allow_teleports,
                allow_wilderness: true,
                allow_bank_fetch: true,
                request_id: self.token,
                track_door_crossing: self.track_door_crossing,
                avoid,
                cross,
                allow_prereq_dialogue,
                allow_quest_start,
                allow_danger_zones: false,
            }
        }
    }

    /// The op that stops this walk's host follow.
    pub fn release(&self) -> InteractReq {
        InteractReq::AbortWalk {
            request_id: self.token,
        }
    }

    pub fn no_path(&self, host: &dyn Host) -> bool {
        host.walk_wait(&json!({ "op": "no-path", "token": self.token }))
            .as_bool()
            .unwrap_or(false)
    }
    /// The settled walk ended frozen `'blocked'`: the host follow stood next
    /// to a route end the live scene refuses (`WalkExecutor.ts:1092–1094`).
    pub fn blocked(&self, host: &dyn Host) -> bool {
        host.walk_wait(&json!({ "op": "blocked", "token": self.token }))
            .as_bool()
            .unwrap_or(false)
    }
}

pub(in crate::travel) struct SceneStep {
    pub(in crate::travel) last_issued: Instant,
    pub(in crate::travel) last_tile: WorldTile,
    pub(in crate::travel) delay_left: u8,
}

pub(in crate::travel) struct UnstickStep {
    pub(in crate::travel) target: WorldTile,
    pub(in crate::travel) last_issued: Instant,
    pub(in crate::travel) last_tile: WorldTile,
    pub(in crate::travel) delay_left: u8,
}

impl SceneStep {
    pub(in crate::travel) fn should_reclick(&self, current: WorldTile, now: Instant) -> bool {
        current == self.last_tile
            || now.saturating_duration_since(self.last_issued)
                >= Duration::from_millis(SCENE_RECLICK_MS)
    }
}

pub(in crate::travel) enum Phase {
    NeedWalk,
    Walking(Walk),
    Scene(SceneStep),
    UnstickDoor {
        tile: WorldTile,
        name: String,
    },
    UnstickStep(UnstickStep),
    Backoff,
    /// The verify probe's `inspect-route` token.
    Verify {
        token: u64,
    },
    /// Frozen `Traversal.walkTo`'s `recoverBoatFare` (`Traversal.ts:89`)
    /// after a failed baked walk.
    BoatFare(Box<crate::travel::boat_fare::Recover>),
}
