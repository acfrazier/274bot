//! The Guardian Fight-to-Flee line: the Hitpoints a fight must keep to afford
//! its walk out (design V11D 5.3). Pure arithmetic over content facts and one
//! assessed walk. The Combat core reads it; the adapter prices the inputs.
//!
//! The reserve counts the attacks that can land before the player is outside
//! the safety radius. The walk starts after the input lock `L` ends and takes
//! `W` ticks, plus one tick to hand the outcome to the next Guardian pass:
//! `T = 1 + L + W`. The actor launches `N = 1 + floor(T / r)` attacks inside
//! `T`, counting one due at once and one at the horizon, and one more hit can
//! already be queued (`J` settles it). The line adds one further hit, the one
//! that can cross it between two fresh decisions.

use api::condition::POISON_PERIOD;

/// Tick opportunities a queued event hit needs to land. Melee queues its
/// damage when it swings; the golem's projectile lands after
/// `floor((120 + 5) / 60) = 2` script ticks (`npc_combat_melee.rs2:47`,
/// `macro_event_rock_golem.rs2:48,65`). Both settle inside three
/// opportunities, which is shorter than the four-tick attack interval.
pub const SETTLE_TICKS: i32 = 3;

/// The inputs of one Fight-to-Flee line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EscapeCost {
    /// `D`: the greatest hit the event can land, unprotected.
    pub hit: i32,
    /// `r`: the fastest attack interval, at least one tick.
    pub interval: i32,
    /// `W`: the full walking-tick bound of the escape route.
    pub walk: i32,
    /// `L`: the input lock still to run plus the lock of one upkeep bite the
    /// escape can need before it starts.
    pub lock: i32,
    /// Damage of one poison fire, `0` while not poisoned.
    pub poison_fire: i32,
    /// Poison fires still to come, at most.
    pub poison_fires: i32,
    /// Poison damage still to come, at most.
    pub poison_total: i32,
}

impl EscapeCost {
    /// `T`: the ticks from the decision to the first step outside the radius.
    pub fn horizon(&self) -> i32 {
        1i32.saturating_add(self.lock.max(0))
            .saturating_add(self.walk.max(0))
    }

    /// The poison damage that can land inside `ticks`: every fire the span can
    /// hold, capped by the damage that remains. One fire can land on any
    /// tick, so a span holds `floor(ticks / period) + 1` of them.
    pub fn poison_loss(&self, ticks: i32) -> i32 {
        let span = i32::from(POISON_PERIOD);
        let in_span = ticks.max(0) / span + 1;
        self.poison_fire
            .max(0)
            .saturating_mul(self.poison_fires.max(0).min(in_span))
            .min(self.poison_total.max(0))
    }

    /// `N`: the attacks the actor can launch inside the horizon.
    pub fn attacks(&self) -> i32 {
        1i32.saturating_add(self.horizon() / self.interval.max(1))
    }

    /// The Hitpoints the walk out needs from the moment it starts:
    /// `(N + 1) * D + poison_loss(T + J) + 1`.
    pub fn reserve(&self) -> i32 {
        let hits = self
            .attacks()
            .saturating_add(1)
            .saturating_mul(self.hit.max(0));
        hits.saturating_add(self.poison_loss(self.horizon().saturating_add(SETTLE_TICKS)))
            .saturating_add(1)
    }

    /// The line: with no unreserved food, a fight at or below this many
    /// Hitpoints hands over to Flee before another attack.
    pub fn flee_hp(&self) -> i32 {
        self.reserve()
            .saturating_add(self.hit.max(0))
            .saturating_add(self.poison_fire.max(0))
    }
}
