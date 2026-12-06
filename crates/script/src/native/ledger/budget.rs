//! Tick budget, hold phases and scene fences of the native ledger.

use super::*;

/// The observed tick, not the caller's polling rate, replenishes the allowance.
/// This value is slot-owned even when there is no native action ledger.
///
/// It also holds the slot's view of a guardian hold, in the spare bytes of its
/// 24-byte layout (`scene_fence_uses_four_bytes_and_tick_budget_stays_compact`):
/// where the hold stands, whether the player was teleported while it lasted,
/// and the last observed player position that the teleport rule compares.
pub(crate) struct TickBudget {
    /// The last observed tick, or [`NO_TICK`] before the first one.
    pub(super) tick: u64,
    pub(super) scene: SceneFence,
    /// The tick (low 32 bits) and packed tile of the last host frame's player
    /// fix ([`pack_fix`]); `fix == 0` means none was observed.
    pub(super) fix_tick: u32,
    pub(super) fix: u32,
    pub(super) transitions: u8,
    pub(in crate::native) events: u8,
    /// [`HOLD_PHASE_MASK`] bits: where the guardian hold stands; and
    /// [`HOLD_TELEPORTED`].
    pub(super) hold: u8,
}

pub(super) const NO_TICK: u64 = u64::MAX;

impl Default for TickBudget {
    fn default() -> Self {
        Self {
            tick: NO_TICK,
            scene: SceneFence::default(),
            fix_tick: 0,
            fix: 0,
            transitions: 0,
            events: 0,
            hold: 0,
        }
    }
}

/// No hold is pending for the actions.
pub(super) const HOLD_NONE: u8 = 0;
/// The guardian holds the slot: no script tick runs.
pub(super) const HOLD_HELD: u8 = 1;
/// The hold ended and no script tick has run since.
pub(super) const HOLD_ENDED: u8 = 2;
/// The first observed tick after the hold. An in-flight server effect of the
/// guardian's last packet can still land in it, so an interrupted action
/// waits ([`AfterHold::Settling`]).
pub(super) const HOLD_SETTLE: u8 = 3;
/// A later observed tick: the interrupted action re-checks its goal and
/// resumes once ([`AfterHold::Resume`]).
pub(super) const HOLD_RESUME: u8 = 4;
pub(super) const HOLD_PHASE_MASK: u8 = 0b111;
/// The player's position changed by a teleport while the hold lasted.
pub(super) const HOLD_TELEPORTED: u8 = 0x80;

/// Where an action's own tick stands after a guardian hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterHold {
    /// No guardian hold is pending for the actions.
    None,
    /// The first observed tick after the hold: the guardian's last request may
    /// still be taking effect, so an interrupted action only waits.
    Settling,
    /// A later observed tick: an interrupted action re-checks its goal and
    /// re-issues its request at most once (consume with
    /// [`ActionContext::take_hold_resume`](crate::native::ActionContext)).
    Resume,
}

pub(super) const SCENE_KEY_BITS: u32 = 25;
pub(super) const SCENE_KEY_MASK: u32 = (1 << SCENE_KEY_BITS) - 1;
pub(super) const SCENE_SEEN_SHIFT: u32 = SCENE_KEY_BITS;
pub(super) const SCENE_SEEN_MASK: u32 = 0b11 << SCENE_SEEN_SHIFT;
pub(super) const SCENE_ENTERED_BIT: u32 = 1 << 27;

/// What the last observed frame showed of the player's scene.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Seen {
    /// The slot has observed no frame: a run that starts in a scene has not
    /// just entered it.
    #[default]
    Nothing = 0,
    /// Out of game, or the scene was not built.
    Outside = 1,
    /// In a particular observed scene key.
    Scene = 2,
}

/// The engine tracks the zones around the player per level inside the build
/// area (`BuildArea.ts:31-55`): a level change or a rebuilt build area (a
/// new origin) makes every zone around the player newly tracked, and
/// `NetworkPlayer.ts:294-315` then resets each one and resends its loc
/// changes. The scene key uses 25 bits: a known-origin bit, origin zone x and
/// z (11 bits each), and the level (2 bits). Its spare high bits hold the
/// shared scene-entry latch.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct SceneKey(u32);

impl SceneKey {
    pub(super) fn observe(snapshot: Option<&api::snapshot::GameSnapshot>) -> Option<Self> {
        let snapshot = snapshot?;
        if !snapshot.ingame() || snapshot.scene_state() != 2 {
            return None;
        }
        Some(Self::from_parts(
            snapshot.local_player()?.player.network.level,
            snapshot.base(),
        ))
    }

    pub fn from_parts(level: i32, origin: Option<(i32, i32)>) -> Self {
        let level = (level as u32) & 0b11;
        let origin = origin.map_or(0, |(x, z)| {
            (1 << 22) | ((((x as u32) >> 3) & 0x7ff) << 11) | (((z as u32) >> 3) & 0x7ff)
        });
        Self((origin << 2) | level)
    }

    pub(super) fn seen(self) -> Seen {
        match (self.0 & SCENE_SEEN_MASK) >> SCENE_SEEN_SHIFT {
            0 => Seen::Nothing,
            1 => Seen::Outside,
            2 => Seen::Scene,
            _ => unreachable!("SceneFence only stores the three Seen states"),
        }
    }

    pub(super) fn scene(self) -> Self {
        Self(self.0 & SCENE_KEY_MASK)
    }
}

/// Shared native/compat latch packed into SceneKey's spare high bits, so
/// evidence wakes cannot clear scene entry without growing TickBudget.
#[derive(Default)]
pub struct SceneFence(SceneKey);

impl SceneFence {
    pub fn next_tick(&mut self) {
        self.0 .0 &= !SCENE_ENTERED_BIT;
    }

    pub fn observe(&mut self, scene: Option<SceneKey>) {
        let (seen, scene) = match scene {
            Some(scene) => (Seen::Scene, scene),
            None => (Seen::Outside, SceneKey::default()),
        };
        let previous_seen = self.0.seen();
        let previous_scene = self.0.scene();
        let mut entered = self.0 .0 & SCENE_ENTERED_BIT;
        if previous_seen != Seen::Nothing && (previous_seen, previous_scene) != (seen, scene) {
            entered = SCENE_ENTERED_BIT;
        }
        self.0 =
            SceneKey((scene.0 & SCENE_KEY_MASK) | ((seen as u32) << SCENE_SEEN_SHIFT) | entered);
    }

    pub fn entered_scene(&self) -> bool {
        self.0 .0 & SCENE_ENTERED_BIT != 0
    }
}

impl TickBudget {
    const MAX_TRANSITIONS: u8 = 32;

    pub fn observe(&mut self, tick: u64) {
        if self.tick != tick {
            self.tick = tick;
            self.transitions = 0;
            self.events = 0;
            self.scene.next_tick();
            // Each new observed tick moves a finished hold one step on: the
            // first is the settle tick, the next one resumes.
            match self.hold & HOLD_PHASE_MASK {
                HOLD_ENDED => self.set_hold_phase(HOLD_SETTLE),
                HOLD_SETTLE => self.set_hold_phase(HOLD_RESUME),
                _ => {}
            }
        }
    }

    pub(super) fn set_hold_phase(&mut self, phase: u8) {
        self.hold = (self.hold & !HOLD_PHASE_MASK) | phase;
    }

    /// The guardian took the slot (the seat's rising edge).
    pub fn hold_begin(&mut self) {
        self.set_hold_phase(HOLD_HELD);
    }

    /// The guardian released the slot (the seat's falling edge).
    pub fn hold_end(&mut self) {
        if self.hold & HOLD_PHASE_MASK == HOLD_HELD {
            self.set_hold_phase(HOLD_ENDED);
        }
    }

    /// Forget a pending hold: a machine that begins now has not been
    /// interrupted by it.
    pub fn clear_hold(&mut self) {
        self.hold = HOLD_NONE;
    }

    pub fn after_hold(&self) -> AfterHold {
        match self.hold & HOLD_PHASE_MASK {
            HOLD_SETTLE => AfterHold::Settling,
            HOLD_RESUME => AfterHold::Resume,
            _ => AfterHold::None,
        }
    }

    /// Consume the one resume that follows a hold.
    pub fn take_hold_resume(&mut self) -> bool {
        let resume = self.hold & HOLD_PHASE_MASK == HOLD_RESUME;
        if resume {
            self.set_hold_phase(HOLD_NONE);
        }
        resume
    }

    /// Consume the teleport that the finished hold observed, once.
    pub fn take_hold_teleport(&mut self) -> bool {
        let finished = self.hold & HOLD_PHASE_MASK != HOLD_HELD;
        let teleported = self.hold & HOLD_TELEPORTED != 0;
        if finished && teleported {
            self.hold &= !HOLD_TELEPORTED;
            return true;
        }
        false
    }

    /// One host frame's player position. The frame before a hold, every frame
    /// of it and the first after it are compared pairwise: a teleport between
    /// two of them is remembered for [`Self::take_hold_teleport`]. The
    /// position is kept on every frame, held or not, and stays as it was on a
    /// frame with no usable position.
    pub fn observe_fix(&mut self, tick: u64, tile: Option<api::WorldTile>) {
        let Some(fix) = tile.and_then(pack_fix) else {
            return;
        };
        let tick = tick as u32;
        let watching = matches!(self.hold & HOLD_PHASE_MASK, HOLD_HELD | HOLD_ENDED);
        if self.fix != 0 && watching {
            let elapsed = tick.wrapping_sub(self.fix_tick);
            // A wrapped (negative) elapsed count is a restarted tick clock,
            // not time that passed.
            if elapsed < u32::MAX / 2 && is_teleport(unpack_fix(self.fix), unpack_fix(fix), elapsed)
            {
                self.hold |= HOLD_TELEPORTED;
            }
        }
        self.fix_tick = tick;
        self.fix = fix;
    }

    /// One host frame: replenish on a new tick, and mark the tick that first
    /// shows the player on a new level or in a rebuilt build area.
    pub fn observe_frame(&mut self, tick: u64, snapshot: Option<&api::snapshot::GameSnapshot>) {
        self.observe(tick);
        self.scene.observe(SceneKey::observe(snapshot));
    }

    /// This observed tick is the first to show the player on a new level or
    /// in a rebuilt build area. The engine writes the PLAYER_INFO that moves
    /// the player before the resets and loc changes of the zones it now
    /// tracks (`World.ts:1108-1114`, `Zone.ts:157-189`), and the client reads
    /// at most five packets a frame (`client.rs:12497-12501`), so this tick's
    /// locs can still be the old ones. The next observed tick's PLAYER_INFO
    /// arrives after all of them.
    pub fn entered_scene(&self) -> bool {
        self.scene.entered_scene()
    }

    pub(in crate::native) fn transition_available(&self) -> bool {
        self.transitions < Self::MAX_TRANSITIONS
    }

    pub fn transition(&mut self) -> bool {
        if self.transitions == Self::MAX_TRANSITIONS {
            return false;
        }
        self.transitions += 1;
        true
    }

    pub fn event(&mut self, disposal: bool) -> bool {
        if self.events >= if disposal { 5 } else { 1 } {
            return false;
        }
        self.events += 1;
        true
    }
    pub fn batch(&mut self) -> bool {
        if self.events != 0 {
            return false;
        }
        self.events = 5;
        true
    }
}
