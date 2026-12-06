//! Timer phase of the herding NPC and the home wait of a walk back to its spawn.
use super::*;
use std::num::NonZeroU64;

#[derive(Default)]
pub(super) struct TimerPhase {
    baa_tick: u64,
    observed: bool,
    baa_visible: bool,
    /// Expected script tick of the latest Prod, for the timer-tick log.
    pub(super) prod_script: Option<NonZeroU64>,
}

impl TimerPhase {
    pub(super) fn observe(&mut self, overhead: Option<&str>, now: u64) {
        if let Some((result, cause)) = self.timer_tick(overhead, now) {
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "herd-timer-tick tick={now} result={result} cause={cause} overhead={overhead:?} prod_script_tick={:?}",
                self.prod_script,
            );
        }
        let baa = overhead == Some(TIMER_SAY);
        if baa && !self.baa_visible {
            self.baa_tick = now;
            self.observed = true;
            let next = now.saturating_add(RECOVERY_TICKS);
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "herd-timer tick={now} next_tick={next} arrival_submit_tick={} still_submit_tick={}",
                next - prod_script_lag(true),
                next - prod_script_lag(false),
            );
        }
        self.baa_visible = baa;
    }

    /// Classify an expected timer tick. The timer says `Baa` in the NPC phase
    /// and a Prod script that runs later in the same tick says `BAAAAA!`
    /// (World.ts:367,378). The tick's last SAY is the one the client shows.
    pub(super) fn timer_tick(
        &self,
        overhead: Option<&str>,
        now: u64,
    ) -> Option<(&'static str, &'static str)> {
        if !self.observed
            || now == self.baa_tick
            || !(now - self.baa_tick).is_multiple_of(RECOVERY_TICKS)
        {
            return None;
        }
        Some(match overhead {
            Some(PROD_SAY) => (
                "hit",
                "Prod speech replaced the timer speech on the timer tick",
            ),
            Some(TIMER_SAY) => (
                "miss",
                match self.prod_script.map(NonZeroU64::get) {
                    Some(script) if script == now => {
                        "the Prod due on this tick did not run after the timer"
                    }
                    Some(script) if script < now => "the last Prod ran before this timer tick",
                    Some(_) => "the last Prod is due after this timer tick",
                    None => "no Prod was sent",
                },
            ),
            _ => ("unseen", "neither timer nor Prod speech is visible"),
        })
    }

    /// The first timer tick after `now`. The fixed period is retained when
    /// Prod speech overwrites the timer speech.
    pub(super) fn next_timer(&self, now: u64) -> Option<u64> {
        self.observed
            .then(|| now + RECOVERY_TICKS - now.saturating_sub(self.baa_tick) % RECOVERY_TICKS)
    }

    /// Hold an action whose Prod script would run one to three ticks before
    /// the next timer tick. That timer starts wandering again after the Prod
    /// (diseased_sheep.rs2:113), and its 1/8 wander roll replaces the Prod's
    /// one-tile waypoint (Npc.ts:720-726; PathingEntity.ts:259-262). A Prod
    /// whose script runs on the timer tick runs after it and sets mode none
    /// again (diseased_sheep.rs2:83).
    pub(super) fn holds(&self, script: u64, now: u64) -> bool {
        self.next_timer(now).is_some_and(|timer| {
            (1..=MAX_PHASE_SHIFT_TICKS).contains(&timer.saturating_sub(script))
        })
    }

    /// A still player sends at timer - 1; a player who arrived on this tick
    /// sends at timer - 2. Both scripts run on the timer tick.
    pub(super) fn wait_for_prod(&self, now: u64, moved_on_submit: bool) -> bool {
        self.holds(now + prod_script_lag(moved_on_submit), now)
    }

    /// Click a one-step stand at timer - 3, so that the player arrives at
    /// timer - 2 and sends the Prod on that arrival tick. Its reach check then
    /// runs at timer - 1, before the wander roll.
    pub(super) fn pace_stand(&self, now: u64) -> bool {
        self.holds(now + STAND_STEP_TICKS + prod_script_lag(true), now)
    }
}

/// A sheep that steps on every tick is walking to a wander destination near
/// its spawn (Npc.ts:705-728). A Prod sent from a stand cardinal to its tile
/// at submit is checked one tick later, after its next step. A diagonal player
/// then gets "I can't reach that!" (Player.ts:423,1290-1296). Wait for it to
/// stop instead. The walk is at most the Chebyshev distance to the spawn plus
/// `wanderrange` steps, at one tile per tick (Npc.ts:420-422).
#[derive(Clone, Copy)]
pub(super) struct HomeWait {
    pub(super) until: NonZeroU64,
    pub(super) bound: u32,
}

impl HomeWait {
    pub(super) fn new(plan: &Config, npc: WorldTile, now: u64) -> Self {
        let home = (npc.x - plan.anchor.x)
            .abs()
            .max((npc.z - plan.anchor.z).abs())
            .saturating_add(plan.wanderrange.max(0));
        // One more tick observes the stop.
        let bound = u32::try_from(home).unwrap_or(0).saturating_add(1);
        Self {
            until: NonZeroU64::new(now.saturating_add(u64::from(bound)))
                .expect("the bound is at least one tick"),
            bound,
        }
    }

    pub(super) fn started(&self) -> u64 {
        self.until.get() - u64::from(self.bound)
    }
}
