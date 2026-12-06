use super::*;

pub(super) fn observe_air_locked(
    state: &mut PairWatchState,
    account: &str,
    observation: AirObservation,
    session_boundary: bool,
) {
    let current = std::mem::take(state);
    *state = match current {
        PairWatchState::Ready { case, mut a, mut b }
            if a.account == account || b.account == account =>
        {
            let latest = (!session_boundary).then_some(observation);
            if a.account == account {
                a.latest_air = latest;
            } else {
                b.latest_air = latest;
            }
            PairWatchState::Ready { case, a, b }
        }
        PairWatchState::Running {
            a_account,
            b_account,
            mut witness,
            duel_weapon_id,
            ready_for_retry,
        } if a_account == account || b_account == account => {
            if session_boundary {
                PairWatchState::Failed {
                    error: "pair core session boundary after Start".into(),
                    evidence: Some(runtime_evidence(&witness)),
                }
            } else {
                feed_air_observation(&mut witness, a_account == account, observation);
                PairWatchState::Running {
                    a_account,
                    b_account,
                    witness,
                    duel_weapon_id,
                    ready_for_retry,
                }
            }
        }
        other => other,
    };
}

/// Feeds one air-case observation to the slot's witness: `a_side` names the `a` slot.
fn feed_air_observation(
    witness: &mut PairRuntimeWitness,
    a_side: bool,
    observation: AirObservation,
) {
    match witness {
        PairRuntimeWitness::Air(pair) if a_side => pair.master.observe(observation),
        PairRuntimeWitness::Air(pair) => pair.runner.observe(observation),
        PairRuntimeWitness::Mule(pair) if a_side => pair.crafter.observe(observation),
        PairRuntimeWitness::Mule(pair) => pair.mule.observe(observation),
        PairRuntimeWitness::Flax(_) | PairRuntimeWitness::Duel(_) => {}
    }
}

pub(super) fn observe_flax_locked(
    state: &mut PairWatchState,
    account: &str,
    observation: FlaxObservation,
    session_boundary: bool,
) {
    let current = std::mem::take(state);
    *state = match current {
        PairWatchState::Ready { case, mut a, mut b }
            if a.account == account || b.account == account =>
        {
            if session_boundary {
                if a.account == account {
                    a.latest_flax = None;
                } else {
                    b.latest_flax = None;
                }
            } else if a.account == account {
                a.latest_flax = Some(observation);
            } else {
                b.latest_flax = Some(observation);
            }
            PairWatchState::Ready { case, a, b }
        }
        PairWatchState::Running {
            a_account,
            b_account,
            mut witness,
            duel_weapon_id,
            ready_for_retry,
        } if a_account == account || b_account == account => {
            if session_boundary {
                PairWatchState::Failed {
                    error: "pair core session boundary after Start".into(),
                    evidence: Some(runtime_evidence(&witness)),
                }
            } else {
                if let PairRuntimeWitness::Flax(pair) = &mut witness {
                    if a_account == account {
                        pair.runner.observe(observation);
                    } else {
                        pair.spinner.observe(observation);
                    }
                }
                PairWatchState::Running {
                    a_account,
                    b_account,
                    witness,
                    duel_weapon_id,
                    ready_for_retry,
                }
            }
        }
        other => other,
    };
}

pub(super) fn observe_duel_locked(
    state: &mut PairWatchState,
    account: &str,
    observation: DuelObservation,
    session_boundary: bool,
) {
    let current = std::mem::take(state);
    *state = match current {
        PairWatchState::Ready { case, mut a, mut b }
            if a.account == account || b.account == account =>
        {
            if session_boundary {
                if a.account == account {
                    a.latest_duel = None;
                } else {
                    b.latest_duel = None;
                }
            } else if a.account == account {
                a.latest_duel = Some(observation);
            } else {
                b.latest_duel = Some(observation);
            }
            PairWatchState::Ready { case, a, b }
        }
        PairWatchState::Running {
            a_account,
            b_account,
            mut witness,
            duel_weapon_id,
            ready_for_retry,
        } if a_account == account || b_account == account => {
            if session_boundary {
                PairWatchState::Failed {
                    error: "pair core session boundary after Start".into(),
                    evidence: Some(runtime_evidence(&witness)),
                }
            } else {
                if let PairRuntimeWitness::Duel(pair) = &mut witness {
                    if a_account == account {
                        pair.a.observe(observation);
                    } else {
                        pair.b.observe(observation);
                    }
                }
                PairWatchState::Running {
                    a_account,
                    b_account,
                    witness,
                    duel_weapon_id,
                    ready_for_retry,
                }
            }
        }
        other => other,
    };
}
