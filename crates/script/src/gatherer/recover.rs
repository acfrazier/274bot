//! Verified recovery sequencing; bank and walk work remains in the shared machines.
use super::*;
use crate::gatherer::oneop::{OneOp, OneOpArgs};
use crate::gatherer::RecoveryState;
use crate::native::NativeTick;
use std::sync::Arc;
use std::time::Duration;

impl Gatherer {
    pub(super) fn advance_recovery(&mut self, state: RecoveryState, tick: &mut NativeTick<'_>) {
        self.retained.recovery = state;
        self.dirty = true;
        self.sync_retained(tick);
    }

    pub(super) fn latch_recovery(&mut self, tick: &mut NativeTick<'_>) {
        let exceeded = crate::native::death::death_cap_exceeded(
            u16::from(self.retained.deaths),
            self.settings().max_deaths,
        );
        let repeated = self.retained.deaths > 0
            && (self.retained.recovery != RecoveryState::Idle || !self.retained.haul_since_death);
        self.cancel_active();
        self.hazard_escape = None;
        self.trip = TripStep::Idle;
        self.scratch.needs = None;
        self.scratch.parked = None;
        self.scratch.replan_once = false;
        self.scratch.rebuild_park_request = false;
        self.observed_progress = None;
        self.proof_evidence = 0;
        self.tool = ToolState {
            id: -1,
            worn: false,
        };
        self.respawn_deadline = Some(tick.cx.active_now() + Duration::from_secs(20));
        self.respawn_settle = None;
        self.proving_runs = 0;
        self.recovery_reprovisions = 0;
        self.proof_evidence = 0;
        self.scratch.return_arrival_retries = 0;
        self.clear_transient_retries();
        self.reset_walk_retry();
        self.needs_validate = true;
        self.retained.deaths = self.retained.deaths.saturating_add(1);
        self.retained.haul_since_death = false;
        self.advance_recovery(RecoveryState::Pending { step: 1 }, tick);
        self.set_event("death observed; inventory unknown");
        if exceeded {
            self.fail("max-deaths", "maximum deaths exceeded; Stop/Start required");
        } else if repeated {
            self.fail("died-again", "died before a recovered haul completed");
        } else if self.settings().death_policy.eq_ignore_ascii_case("Stop") {
            self.fail(
                "died",
                "death observed; Start again after reviewing recovery settings",
            );
        }
    }

    pub(super) fn begin_recovery_eat(&mut self, tick: &mut NativeTick<'_>) -> bool {
        let Some(food) = &self.prepared.supply.food else {
            return false;
        };
        let snapshot = tick.cx.snapshot();
        let (Some(stats), Some(inventory)) = (snapshot.stats(), snapshot.inventory()) else {
            return false;
        };
        let Some(hp) = stats.value.iter().find(|stat| stat.index == 3) else {
            return false;
        };
        let below = if self.settings().eat_below == 0 {
            hp.base.saturating_add(1) / 2
        } else {
            self.settings().eat_below
        };
        let held = inventory
            .value
            .iter()
            .filter(|row| row.def.id == food.id)
            .map(|row| row.count)
            .sum::<i32>();
        let Some(heal) = crate::combat::guard::shared_tables_ref()
            .and_then(|tables| tables.food(food.id))
            .map(|fact| fact.heal)
        else {
            return false;
        };
        if held == 0
            || !crate::combat::policy::eats_food(
                crate::combat::policy::EatInputs {
                    hp: hp.effective,
                    hp_max: hp.base,
                    danger: Some(0),
                    burst: Some(0),
                    poison_fire: 0,
                    eat_floor: below,
                    tick: 0,
                    top_up: false,
                },
                heal,
            )
            || !self.fence.reserve(1)
        {
            return false;
        }
        let args = OneOpArgs::eat(&food.name, food.id, held);
        match tick.actions.begin::<OneOp>(args, &mut tick.cx) {
            Ok(handle) => {
                self.active = Active::Tend(handle);
                self.set_event("eating at boundary");
            }
            Err(error) => self.action_failure(error),
        }
        true
    }

    pub(super) fn poll_recovery(&mut self, tick: &mut NativeTick<'_>) {
        let RecoveryState::Pending { step } = self.retained.recovery else {
            return;
        };
        if step == 1 {
            self.poll_respawn(tick);
            return;
        }
        if self.recovery_held(tick) {
            return;
        }
        self.recovery_step(step, tick);
    }

    /// Observes the respawn: restored HP on the respawn square, then a settle.
    fn poll_respawn(&mut self, tick: &mut NativeTick<'_>) {
        let deadline = *self
            .respawn_deadline
            .get_or_insert_with(|| tick.cx.active_now() + Duration::from_secs(20));
        let snapshot = tick.cx.snapshot();
        let respawned = snapshot
            .here()
            .is_some_and(|here| crate::native::death::RESPAWN_SQUARE.contains(here.value))
            && snapshot
                .stats()
                .is_some_and(|stats| hitpoints_restored(stats.value));
        if self.respawn_settle.is_none() && respawned {
            self.respawn_settle = Some(tick.cx.evidence().tick.saturating_add(3));
            self.set_event("respawn observed; settling");
        }
        if self
            .respawn_settle
            .is_some_and(|until| tick.cx.evidence().tick >= until)
        {
            self.advance_recovery(RecoveryState::Pending { step: 2 }, tick);
        } else if self.respawn_settle.is_none() && tick.cx.active_now() >= deadline {
            self.fail(
                "respawn-not-observed",
                "restored HP at the respawn square was not observed",
            );
        }
    }

    /// True while an owner, the settings, validation or a failure holds the
    /// recovery step this frame.
    fn recovery_held(&mut self, tick: &mut NativeTick<'_>) -> bool {
        if !self.active_matches_none() {
            self.poll_active(tick);
            return true;
        }
        if self.fence.sealed {
            self.set_event("waiting for the next tick");
            return true;
        }
        if let Some(revision) = self.apply_pending(false) {
            tick.output.settings_applied(revision);
        }
        if self.needs_validate {
            match self.validate(&mut tick.cx) {
                Validation::Pending => return true,
                Validation::Ready => self.needs_validate = false,
            }
        }
        if self.failure.is_some() {
            return true;
        }
        self.active_matches_none() && self.begin_recovery_eat(tick)
    }

    fn recovery_step(&mut self, step: u8, tick: &mut NativeTick<'_>) {
        match step {
            2 => self.advance_recovery(RecoveryState::Pending { step: 3 }, tick),
            3 => self.recovery_supply(tick),
            4 => self.recovery_reprovision(tick),
            5 => self.recovery_return(tick),
            _ => unreachable!("invalid retained Gatherer recovery step"),
        }
    }

    /// Step 3: the same admission as a live boundary (N7). A known
    /// shortage parks; a Hint or an unknown bank earns one scan.
    fn recovery_supply(&mut self, tick: &mut NativeTick<'_>) {
        if self.trip != TripStep::Idle {
            self.begin_trip(tick);
            return;
        }
        let snapshot = tick.cx.snapshot();
        let (Some(_), Some(_), Some(_), Some(_)) = (
            snapshot.stats(),
            snapshot.inventory(),
            snapshot.equipment(),
            snapshot.inventory_capacity(),
        ) else {
            return;
        };
        if self.admit_supply(&tick.cx) {
            return;
        }
        if snapshot
            .bank_session()
            .is_some_and(|session| session.value.open)
        {
            self.scratch.needs = Some(Arc::from([]));
            self.advance_trip(TripStep::Supply {
                return_to_work: false,
                deposit_products: false,
            });
        } else {
            self.advance_recovery(RecoveryState::Pending { step: 4 }, tick);
            self.needs_validate = true;
        }
    }

    fn recovery_reprovision(&mut self, tick: &mut NativeTick<'_>) {
        if self.trip == TripStep::Idle {
            self.advance_recovery(RecoveryState::Pending { step: 5 }, tick);
            return;
        }
        if self.recovery_reprovisions != 0 {
            self.fail("supply-missing", "supply-missing:tool after reprovision");
            return;
        }
        self.recovery_reprovisions += 1;
        self.advance_recovery(RecoveryState::Pending { step: 3 }, tick);
    }

    fn recovery_return(&mut self, tick: &mut NativeTick<'_>) {
        if self.poll_walk_recovery(tick) {
            return;
        }
        self.return_to_resources(tick);
        if matches!(self.active, Active::Walk(_)) {
            self.set_event("returning after death");
        }
    }

    pub(super) fn finish_recovery_return(&mut self, tick: &mut NativeTick<'_>) {
        if !self.resource_return_arrived(tick) {
            if self.scratch.return_arrival_retries < MAX_RETURN_ARRIVAL_RETRIES {
                self.scratch.return_arrival_retries =
                    self.scratch.return_arrival_retries.saturating_add(1);
                let attempt = self.scratch.return_arrival_retries;
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Info,
                    "gatherer-recovery-return-retry attempt={attempt}/{MAX_RETURN_ARRIVAL_RETRIES}",
                );
                self.target = None;
                self.needs_validate = true;
                self.set_event("recovery return stand not yet reached; retrying walk");
                return;
            }
            self.fail(
                "return-failed",
                "arrival at the resource observation stand must be observed",
            );
            return;
        }
        self.scratch.return_arrival_retries = 0;
        self.clear_transient_retries();
        self.proving_runs = 0;
        self.proof_evidence = 0;
        self.advance_recovery(RecoveryState::Proving, tick);
        self.target = None;
        self.needs_validate = true;
        self.set_event("returned; proving fresh product and XP");
    }
}

/// Whether the hitpoints stat is restored to its base at the respawn.
fn hitpoints_restored(stats: &[StatView]) -> bool {
    stats.iter().any(|stat| {
        stat.name.eq_ignore_ascii_case("hitpoints") && stat.base > 0 && stat.effective == stat.base
    })
}
