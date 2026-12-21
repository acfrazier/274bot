//! Host-owned neural combat seat (`api.combat.neural`) and delegated native
//! `CombatSeat` (`api.combat.fight` under `CombatEngineMode::NeuralPolicy`).
use super::*;

impl SlotScript {
    pub(in crate::slot) fn start_api_neural(
        &mut self,
        token: u64,
        config: crate::neural_combat::NeuralCombatConfig,
    ) {
        if !self.surface_active() {
            return;
        }
        let seat = self.api.get_or_insert_with(|| Box::new(ApiSeat::default()));
        if seat.combat.token() == Some(token)
            || seat
                .combat_terminal
                .as_ref()
                .is_some_and(|terminal| terminal.token() == token)
        {
            return;
        }
        if seat.busy() {
            seat.combat_terminal = Some(neural_end(
                token,
                crate::neural_combat::NeuralOutcome::Failed,
                0,
                Some("busy".into()),
            ));
            return;
        }
        seat.combat_page = Some(preparing_page(token));
        seat.combat = CombatSeat::Neural {
            token,
            pending: Some(Box::new(config)),
        };
    }

    /// What this slot's neural combat seat asks of the host.
    pub fn neural_seat(&self) -> crate::neural_combat::NeuralSeatState {
        use crate::neural_combat::NeuralSeatState;
        if let Some(token) = self
            .compiled
            .as_ref()
            .and_then(|run| run.script.neural_combat_token())
        {
            return NeuralSeatState::Running(token);
        }
        match self.api.as_ref().map(|seat| &seat.combat) {
            Some(CombatSeat::Neural {
                token,
                pending: Some(_),
            }) => NeuralSeatState::Pending(*token),
            Some(
                CombatSeat::Neural {
                    token,
                    pending: None,
                }
                | CombatSeat::NativeNeural { token, .. },
            ) => NeuralSeatState::Running(*token),
            _ => NeuralSeatState::Idle,
        }
    }

    /// Pending neural PvE combat offer from a running compiled script (e.g. Quester v2).
    pub fn compiled_neural_offer(&self) -> Option<crate::neural_combat::NativeCombatNeuralOffer> {
        if self.state != RunState::Running {
            return None;
        }
        self.compiled
            .as_ref()
            .and_then(|run| run.script.neural_combat_offer())
    }

    /// Transition a compiled script's offered combat into active neural control.
    pub fn adopt_compiled_neural(&mut self, token: u64) -> bool {
        self.compiled
            .as_mut()
            .is_some_and(|run| run.script.begin_neural_combat(token))
    }

    /// Record that neural policy load failed for a compiled script's combat offer.
    pub fn decline_compiled_neural(&mut self, token: u64) {
        if let Some(run) = self.compiled.as_mut() {
            run.script.decline_neural_combat(token);
        }
    }

    /// Pending native `CombatSeat` (`api.combat.fight`) eligible to delegate to `NeuralCombatHub`:
    /// non-PvP, single attackable NPC ID (`TargetSpec::Ids` of length 1), and no area, custom
    /// radius, or manual spell restrictions that the neural driver cannot enforce.
    pub fn native_combat_neural_offer(
        &self,
    ) -> Option<crate::neural_combat::NativeCombatNeuralOffer> {
        let seat = self.api.as_ref()?;
        let (token, request) = match &seat.combat {
            CombatSeat::AwaitingAdmission {
                token,
                request,
                cancelled: None,
                neural_declined: false,
                ..
            }
            | CombatSeat::Preparing {
                token,
                request,
                cancelled: None,
                neural_declined: false,
                ..
            } => (*token, request),
            _ => return None,
        };
        let defaults = crate::combat::CombatRequest::default();
        if request.pvp
            || !request.area.is_empty()
            || request.spells.is_some()
            || request.radius != defaults.engage_radius
            || request.lost_radius != defaults.lost_radius
        {
            return None;
        }
        let crate::api_combat::TargetSpec::Ids(ids) = &request.target else {
            return None;
        };
        if ids.len() != 1 {
            return None;
        }
        let target_npc_id = ids[0];
        let selected = self.surface_start.as_ref()?.game_data.as_ref()?;
        let row = selected.npc_name(target_npc_id)?;
        if !row.ops.iter().any(|op| op == "Attack") {
            return None;
        }
        Some(crate::neural_combat::NativeCombatNeuralOffer {
            token,
            target_npc_id,
            budget_ticks: request.budget_ticks,
            lock_equip_switches: false,
        })
    }

    /// Transition a pending native `CombatSeat` into `NativeNeural` once `NeuralCombatHub` started.
    pub fn adopt_native_combat_neural(&mut self, token: u64, target_npc_id: Option<i32>) -> bool {
        let Some(seat) = self.api.as_mut() else {
            return false;
        };
        let eligible = matches!(
            &seat.combat,
            CombatSeat::AwaitingAdmission {
                token: live,
                cancelled: None,
                neural_declined: false,
                ..
            } | CombatSeat::Preparing {
                token: live,
                cancelled: None,
                neural_declined: false,
                ..
            } if *live == token
        );
        if !eligible {
            return false;
        }
        let previous = std::mem::replace(
            &mut seat.combat,
            CombatSeat::NativeNeural {
                token,
                target_npc_id,
            },
        );
        if let CombatSeat::Preparing { job, .. } = previous {
            seat.retiring.push(job);
        }
        seat.combat_page = Some(running_page(token, None));
        true
    }

    /// Record that neural policy load failed for a pending native `CombatSeat`, keeping legacy.
    pub fn decline_native_combat_neural(&mut self, token: u64) {
        let Some(seat) = self.api.as_mut() else {
            return;
        };
        match &mut seat.combat {
            CombatSeat::AwaitingAdmission {
                token: live,
                neural_declined,
                ..
            }
            | CombatSeat::Preparing {
                token: live,
                neural_declined,
                ..
            } if *live == token => {
                *neural_declined = true;
            }
            _ => {}
        }
    }

    /// Hand the pending request to the host, which starts its session. The
    /// seat then reads as running until the host reports its end.
    pub fn neural_seat_take_start(
        &mut self,
    ) -> Option<(u64, crate::neural_combat::NeuralCombatConfig)> {
        let seat = self.api.as_mut()?;
        let CombatSeat::Neural { token, pending } = &mut seat.combat else {
            return None;
        };
        let token = *token;
        let config = pending.take()?;
        seat.combat_page = Some(running_page(token, None));
        Some((token, *config))
    }

    /// Settle the seat of request `token` with the host's report. `false`
    /// when no neural request with that token is live: the seat already ended.
    pub fn neural_seat_finish(
        &mut self,
        token: u64,
        outcome: crate::neural_combat::NeuralOutcome,
        ticks: u32,
        error: Option<String>,
    ) -> bool {
        if let Some(run) = self.compiled.as_mut() {
            if run.script.neural_combat_token() == Some(token) {
                return run
                    .script
                    .finish_neural_combat(token, outcome, ticks, error);
            }
        }
        let Some(seat) = self.api.as_mut() else {
            return false;
        };
        let end = match &seat.combat {
            CombatSeat::Neural { token: live, .. } if *live == token => {
                neural_end(token, outcome, ticks, error.map(Into::into))
            }
            CombatSeat::NativeNeural {
                token: live,
                target_npc_id,
            } if *live == token => native_neural_end(token, *target_npc_id, outcome, ticks, error),
            _ => return false,
        };
        seat.combat = CombatSeat::Idle;
        seat.combat_page = None;
        seat.combat_terminal = Some(end);
        self.settle_api_seat_terminals();
        true
    }
}

fn neural_end(
    token: u64,
    outcome: crate::neural_combat::NeuralOutcome,
    ticks: u32,
    error: Option<Arc<str>>,
) -> CombatEnd {
    CombatEnd::Neural {
        token,
        outcome,
        ticks,
        error,
    }
}

fn native_neural_end(
    token: u64,
    target_npc_id: Option<i32>,
    outcome: crate::neural_combat::NeuralOutcome,
    ticks: u32,
    error: Option<String>,
) -> CombatEnd {
    use crate::api_combat::{CombatSummary, InterruptCause, ReportEnd};
    use crate::neural_combat::NeuralOutcome;
    let summary = |end: ReportEnd, reason: Option<&'static str>| CombatSummary {
        end,
        reason: reason.map(Arc::from),
        npc_type: target_npc_id.unwrap_or(-1),
        ticks: u16::try_from(ticks).unwrap_or(u16::MAX),
        swings: 0,
        casts: 0,
        damage_taken: 0,
        food: 0,
        prayer_doses: 0,
        boost_doses: 0,
        antifire_doses: 0,
        protect_switches: 0,
        pvp_source: None,
    };
    match outcome {
        NeuralOutcome::TargetNpcDead => CombatEnd::Fought {
            token,
            report: summary(ReportEnd::Killed, None),
        },
        NeuralOutcome::Flee(reason) => CombatEnd::Fought {
            token,
            report: summary(ReportEnd::Aborted, Some(reason.as_str())),
        },
        NeuralOutcome::PlayerDead => CombatEnd::Fought {
            token,
            report: summary(ReportEnd::Died, None),
        },
        NeuralOutcome::MaxTicks => CombatEnd::Fought {
            token,
            report: summary(ReportEnd::Budget, None),
        },
        NeuralOutcome::Stopped => CombatEnd::Stopped { token },
        NeuralOutcome::LoggedOut => CombatEnd::Interrupted {
            token,
            cause: InterruptCause::Reconnect,
        },
        NeuralOutcome::Failed => CombatEnd::Failed {
            token,
            reason: error
                .unwrap_or_else(|| "neural combat failed".to_owned())
                .into(),
        },
    }
}
