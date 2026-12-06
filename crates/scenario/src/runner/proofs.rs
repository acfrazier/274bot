//! Proof evaluation: snapshot predicates against the runner's baselines and host-fed latches, plus the client-backed Varbit/menu path.

use api::snapshot::{varbit_value, VarbitObservation, VarbitUnavailable};
use client::client::Client;

use super::types::Phase;
use super::ScenarioRunner;
use crate::{Proof, StepKind};

impl ScenarioRunner {
    /// Whether `proof` holds on this tick: snapshot predicates against the
    /// runner's XP baselines, File-card receipts against the host-fed latch.
    pub(super) fn holds(&self, proof: Proof) -> bool {
        if self.on_stop_script() && !self.host_script.script_idle {
            return false;
        }
        match proof {
            Proof::CameraDelta => self
                .key_run
                .as_ref()
                .is_some_and(|run| run.camera_delta(&self.snapshot)),
            Proof::ActorChatStyle { .. }
            | Proof::OverheadText { .. }
            | Proof::OverheadTextLifetime { .. } => self
                .actor_observer
                .as_ref()
                .is_some_and(|observer| observer.holds(proof)),
            Proof::All(proofs) => proofs.iter().all(|proof| self.holds(*proof)),
            Proof::ClueProtectWindow { .. } => self
                .protect_window
                .as_ref()
                .is_some_and(|window| window.ready(&self.snapshot, self.obj_names.as_deref())),
            Proof::VisitedWithin { .. } => self.visited_within,
            other => self.holds_fallback(other),
        }
    }

    /// Host-script receipts and world-speed confirmation; the chat-freshness
    /// proofs and the delta-context fallback chain on.
    fn holds_fallback(&self, proof: Proof) -> bool {
        match proof {
            Proof::ScriptIdle => self.host_script.script_idle,
            Proof::ScriptRunning => self.host_script.script_running,
            Proof::ScriptReceipt { prefix } => self
                .host_script
                .script_receipts
                .iter()
                .any(|row| row.starts_with(prefix)),
            // Freshness needs the runner's pre-send baseline; a bare
            // snapshot check would accept a stale matching line.
            Proof::WorldSpeedChanged { ms } => self.speed_chat_baseline.is_some_and(|baseline| {
                crate::quest_fast::tick_speed_confirmed(&self.snapshot, baseline, ms)
            }),
            other => self.holds_chat_proof(other),
        }
    }

    /// The chat-freshness proofs; anything else falls to the snapshot
    /// delta-context check.
    fn holds_chat_proof(&self, proof: Proof) -> bool {
        match proof {
            Proof::FreshTutorial => match self.fresh_chat_baseline {
                Some(baseline) => crate::tutorial::tutorial_confirmed(&self.snapshot, baseline),
                None => false,
            },
            Proof::FreshChat { needle } | Proof::FreshChatSincePreviousStep { needle } => {
                match self.fresh_chat_baseline {
                    Some(baseline) => {
                        crate::proof::fresh_chat_contains(&self.snapshot, baseline, needle)
                    }
                    None => false,
                }
            }
            Proof::FreshQuestCompletion {
                chat_needle,
                main_root_component_id,
                component_id,
                text,
            } => self.fresh_chat_baseline.is_some_and(|baseline| {
                crate::proof::fresh_quest_completion_contains(
                    &crate::proof::FreshQuestCompletionInputs {
                        chat_lines: self.snapshot.chat_lines(),
                        widgets: self.snapshot.widgets(),
                        baseline,
                        chat_needle,
                        main_root_component_id,
                        component_id,
                        text,
                    },
                )
            }),
            other => other.check_with_delta_context(
                &self.snapshot,
                self.obj_names.as_deref(),
                Some(&self.xp_baselines),
                self.fresh_xp_baseline,
                Some(&self.delta_baselines),
            ),
        }
    }

    pub(super) fn armed_actor(&self) -> Option<api::snapshot::ActorSelector> {
        let step = match self.phase {
            Phase::Running => self.scenario.steps.get(self.step),
            Phase::Proving => self.scenario.steps.last(),
            _ => None,
        }?;
        match step.kind {
            StepKind::ObserveActor { actor } => Some(actor),
            _ => None,
        }
    }

    /// Whether the current or just-completed step requested menu observation.
    fn menu_observation_armed(&self) -> bool {
        match self.phase {
            Phase::Running => matches!(self.current_step().kind, StepKind::ObserveMenu),
            Phase::Proving => self
                .scenario
                .steps
                .last()
                .is_some_and(|step| matches!(step.kind, StepKind::ObserveMenu)),
            _ => false,
        }
    }

    /// Client-backed proofs require their named observation step. Other proofs
    /// retain the allocation-free snapshot and host-receipt checks.
    pub(super) fn holds_with_client(
        &self,
        proof: Proof,
        client: &Client,
    ) -> Result<bool, VarbitUnavailable> {
        if let Proof::VarbitEquals {
            id,
            value,
            observed_base_varp,
        } = proof
        {
            if self.on_stop_script() && !self.host_script.script_idle {
                return Ok(false);
            }
            let result = varbit_value(&self.snapshot, &client.cache, id)?;
            let observed = match result.observation {
                VarbitObservation::Unknown {
                    base_varp,
                    base_value,
                } => {
                    let witness = observed_base_varp
                        .ok_or(VarbitUnavailable::UnobservedBaseVarp { id, base_varp })?;
                    witness.varp_id == base_varp && witness.value == base_value
                }
            };
            return Ok(observed && result.value == value);
        }
        let query = match (self.menu_observation_armed(), proof) {
            (true, Proof::MenuHasEntry { operation, target }) => {
                Some(api::snapshot::MenuEntryQuery { operation, target })
            }
            _ => None,
        };
        let menu_holds = api::query::menu_has_entry(client, query);
        if matches!(proof, Proof::MenuHasEntry { .. }) {
            return Ok(menu_holds);
        }
        Ok(self.holds(proof))
    }
}
