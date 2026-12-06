//! Witness-backed gate evaluations: the Clue duel, KQ fleet, gnome radius and
//! duel round-trip arms of `NamedPredicateGate::evaluate`.

use super::params::{
    ClueDuelStatusSettledParams, ClueFleetWitnessHandle, DuelRoundTripHandle,
    GnomeRadiusWitnessHandle, KqFleetWitnessHandle, PredicateContext, PredicateVerdict,
};

pub(super) fn eval_clue_duel_identities(
    w: &ClueFleetWitnessHandle,
    ctx: PredicateContext<'_>,
) -> PredicateVerdict {
    let mut witness = w.inner.lock().expect("clue witness mutex");
    witness.start();
    witness.observe(0, ctx.snapshot);
    if witness.identities_ready() {
        PredicateVerdict::Pass
    } else {
        PredicateVerdict::Fail {
            reason: "clue_duel_identities: two distinct visible accounts not yet observed".into(),
        }
    }
}

pub(super) fn eval_clue_duel_handshake(
    w: &ClueFleetWitnessHandle,
    ctx: PredicateContext<'_>,
) -> PredicateVerdict {
    let mut witness = w.inner.lock().expect("clue witness mutex");
    witness.observe(0, ctx.snapshot);
    if witness.handshake_complete() {
        PredicateVerdict::Pass
    } else {
        PredicateVerdict::Fail {
            reason: "clue_duel_handshake: lobby, offer, confirm (rules 1024), and pen not complete for both slots"
                .into(),
        }
    }
}

pub(super) fn eval_clue_duel_trail(
    w: &ClueFleetWitnessHandle,
    ctx: PredicateContext<'_>,
) -> PredicateVerdict {
    let mut witness = w.inner.lock().expect("clue witness mutex");
    witness.observe(0, ctx.snapshot);
    if witness.trail_complete() {
        PredicateVerdict::Pass
    } else {
        PredicateVerdict::Fail {
            reason: "clue_duel_trail: casket, clue consumption, forfeit, reward, and return not complete"
                .into(),
        }
    }
}

pub(super) fn eval_clue_duel_reward_banked(
    w: &ClueFleetWitnessHandle,
    ctx: PredicateContext<'_>,
) -> PredicateVerdict {
    let mut witness = w.inner.lock().expect("clue witness mutex");
    witness.observe(0, ctx.snapshot);
    if witness.complete() {
        PredicateVerdict::Pass
    } else {
        PredicateVerdict::Fail {
            reason: format!(
                "clue_duel_reward_banked: reward not banked with both HP unchanged ({})",
                witness.terminal_summary()
            ),
        }
    }
}

pub(super) fn eval_clue_duel_status_settled(
    p: &ClueDuelStatusSettledParams,
    ctx: PredicateContext<'_>,
) -> PredicateVerdict {
    let mut witness = p.witness.inner.lock().expect("clue witness mutex");
    witness.observe(0, ctx.snapshot);
    if witness.status_wait_done(ctx.snapshot.tick(), p.ticks) {
        PredicateVerdict::Pass
    } else {
        PredicateVerdict::Fail {
            reason: format!(
                "clue_duel_status_settled: waiting for {} observed ticks after close (tick={})",
                p.ticks,
                ctx.snapshot.tick()
            ),
        }
    }
}

pub(super) fn eval_kq_identities(
    w: &KqFleetWitnessHandle,
    ctx: PredicateContext<'_>,
) -> PredicateVerdict {
    let mut witness = w.inner.lock().expect("KQ witness mutex");
    witness.start();
    witness.observe(0, ctx.snapshot);
    if witness.identities_ready() {
        PredicateVerdict::Pass
    } else {
        PredicateVerdict::Fail {
            reason: format!(
                "kq_identities: four distinct account sessions not yet observed ({})",
                witness.terminal_summary()
            ),
        }
    }
}

pub(super) fn eval_kq_first_descent(
    w: &KqFleetWitnessHandle,
    ctx: PredicateContext<'_>,
) -> PredicateVerdict {
    let mut witness = w.inner.lock().expect("KQ witness mutex");
    witness.observe(0, ctx.snapshot);
    if witness.first_descent() {
        PredicateVerdict::Pass
    } else {
        PredicateVerdict::Fail {
            reason: format!("kq_first_descent: unmet ({})", witness.terminal_summary()),
        }
    }
}

pub(super) fn eval_kq_first_combat(
    w: &KqFleetWitnessHandle,
    ctx: PredicateContext<'_>,
) -> PredicateVerdict {
    let mut witness = w.inner.lock().expect("KQ witness mutex");
    witness.observe(0, ctx.snapshot);
    if witness.first_combat() {
        PredicateVerdict::Pass
    } else {
        PredicateVerdict::Fail {
            reason: format!("kq_first_combat: unmet ({})", witness.terminal_summary()),
        }
    }
}

pub(super) fn eval_kq_first_kill_banked(
    w: &KqFleetWitnessHandle,
    ctx: PredicateContext<'_>,
) -> PredicateVerdict {
    let mut witness = w.inner.lock().expect("KQ witness mutex");
    witness.observe(0, ctx.snapshot);
    if witness.first_kill_bank() {
        PredicateVerdict::Pass
    } else {
        PredicateVerdict::Fail {
            reason: format!(
                "kq_first_kill_banked: unmet ({})",
                witness.terminal_summary()
            ),
        }
    }
}

pub(super) fn eval_kq_second_descent(
    w: &KqFleetWitnessHandle,
    ctx: PredicateContext<'_>,
) -> PredicateVerdict {
    let mut witness = w.inner.lock().expect("KQ witness mutex");
    witness.observe(0, ctx.snapshot);
    if witness.second_descent() {
        PredicateVerdict::Pass
    } else {
        PredicateVerdict::Fail {
            reason: format!("kq_second_descent: unmet ({})", witness.terminal_summary()),
        }
    }
}

pub(super) fn eval_kq_safe_complete(
    w: &KqFleetWitnessHandle,
    ctx: PredicateContext<'_>,
) -> PredicateVerdict {
    let mut witness = w.inner.lock().expect("KQ witness mutex");
    witness.observe(0, ctx.snapshot);
    if witness.complete() {
        PredicateVerdict::Pass
    } else {
        PredicateVerdict::Fail {
            reason: format!("kq_safe_complete: unmet ({})", witness.terminal_summary()),
        }
    }
}

pub(super) fn eval_kq_finish_ready(
    w: &KqFleetWitnessHandle,
    ctx: PredicateContext<'_>,
) -> PredicateVerdict {
    let mut witness = w.inner.lock().expect("KQ witness mutex");
    witness.observe(0, ctx.snapshot);
    if witness.finish_ready() {
        PredicateVerdict::Pass
    } else {
        PredicateVerdict::Fail {
            reason: format!("kq_finish_ready: unmet ({})", witness.terminal_summary()),
        }
    }
}

pub(super) fn eval_gnome_radius_respected(
    w: &GnomeRadiusWitnessHandle,
    ctx: PredicateContext<'_>,
) -> PredicateVerdict {
    let observed = w
        .inner
        .lock()
        .expect("gnome radius witness mutex")
        .observe_detailed(ctx.snapshot);
    match observed {
        Ok(()) => PredicateVerdict::Pass,
        Err(reason) => PredicateVerdict::Fail { reason },
    }
}

pub(super) fn eval_duel_round_trip(
    w: &DuelRoundTripHandle,
    ctx: PredicateContext<'_>,
) -> PredicateVerdict {
    let observed = w
        .inner
        .lock()
        .expect("duel witness mutex")
        .observe_detailed(ctx.snapshot);
    match observed {
        Ok(()) => PredicateVerdict::Pass,
        Err(reason) => PredicateVerdict::Fail { reason },
    }
}
