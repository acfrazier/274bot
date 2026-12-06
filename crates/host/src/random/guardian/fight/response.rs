//! The response side of a saved Fight (design V11D 7.1): the typed response
//! row of the current publication, derived from the active event and the
//! Evade run's combat state.
use super::*;

impl Guardian {
    /// The typed response row of this publication (design V11D 7.1).
    pub(crate) fn derive_response(
        &self,
        event: Option<&DetectedRandom>,
        toggle: bool,
    ) -> Option<RandomResponse> {
        let event = event?;
        if !toggle {
            return Some(RandomResponse {
                state: ResponseState::HandlingOff,
                reason: None,
            });
        }
        let active = self.active.as_ref();
        if active.is_some_and(|active| matches!(active.owner, Owner::Script { .. })) {
            return Some(RandomResponse {
                state: ResponseState::ScriptOwned,
                reason: None,
            });
        }
        match event.kind {
            RandomKind::Pick => Some(RandomResponse {
                state: ResponseState::Picking,
                reason: None,
            }),
            RandomKind::Evade => Some(self.derive_evade_response(event)),
            _ => None,
        }
    }

    /// The response row of an Evade-kind event: the run's combat state and,
    /// when not fighting, why the fight will not go on.
    fn derive_evade_response(&self, event: &DetectedRandom) -> RandomResponse {
        let run = self.evade_run_in_flight().copied().unwrap_or_default();
        let excluded = self
            .episode_fight
            .then(|| api::random::fight_eligibility(&event.name));
        let released = self.evade.as_ref().is_some_and(|state| state.gave_up);
        let state = if released {
            ResponseState::Stopped
        } else if run.response.in_combat() {
            ResponseState::Fighting
        } else {
            ResponseState::Fleeing
        };
        let reason = self.evade_reason(released, run, excluded.flatten());
        RandomResponse { state, reason }
    }

    /// Why the fight will not go on: the episode budget, the run's own
    /// recorded reason, or the event's fight exclusion.
    fn evade_reason(
        &self,
        released: bool,
        run: EvadeRun,
        excluded: Option<api::random::FightEligibility>,
    ) -> Option<ResponseReason> {
        if released {
            return Some(ResponseReason::ExhaustedBudget);
        }
        if run.response.in_combat() {
            return None;
        }
        if let Some(why) = run.why {
            return Some(why);
        }
        match excluded {
            Some(api::random::FightEligibility::Excluded(api::random::FightExclusion::Swarm)) => {
                Some(ResponseReason::Immune)
            }
            Some(api::random::FightEligibility::Excluded(
                api::random::FightExclusion::StrangePlant,
            )) => Some(ResponseReason::NotFought),
            _ => None,
        }
    }
}
