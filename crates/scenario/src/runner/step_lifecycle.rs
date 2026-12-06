//! The step lifecycle: begin and reset the current step, arm its observation
//! episodes and host-script state, capture its baselines, and advance to the
//! next step. Split out of the tick machine so the per-poll logic stays
//! focused.

use crate::evidence::GroundGuardEvidence;
use crate::random_episode::RandomEventEpisode;
use crate::{Proof, StepKind};

use super::episode::{
    CombatBankReturnObservation, LampEpisodeObservation, LootTripObservation,
    MazeEpisodeObservation, StallCombatObservation,
};
use super::protects::{protect_window_seed, ProtectWindowObservation};
use super::receipt::{inventory_total, on_maze_square, snapshot_tile};
use super::types::Phase;
use super::ScenarioRunner;

impl ScenarioRunner {
    pub(super) fn begin_step(&mut self, session: u64) {
        self.reset_step_state();
        if matches!(
            self.current_step().wait.arm,
            Proof::FreshChatSincePreviousStep { .. }
        ) {
            // Hand over the baseline latched when the previous step began;
            // the capture below fills it from this step's own start when
            // there is none (first step, or a session boundary between).
            self.fresh_chat_baseline = self.next_fresh_chat_baseline.take();
        }
        self.visited_within = false;
        self.capture_chat_baseline(self.current_step().wait.arm);
        self.capture_next_chat_baseline();
        if matches!(
            self.current_step().wait.arm,
            Proof::GroundItemIdsAbsentNear { .. }
        ) {
            self.ground_guard = Some(GroundGuardEvidence {
                start_tick: self.snapshot.tick(),
                ticks_waited: 0,
                budget_game_ticks: self.current_step().wait.budget_ticks,
                items_seen: Vec::new(),
            });
        }
        self.arm_step_episodes();
        self.begin_script_step();
        self.capture_xp_baseline(self.current_step().wait.arm);
        self.capture_delta_baselines(self.current_step().wait.arm, session);
        if matches!(
            self.current_step().kind,
            StepKind::MakeProduct { .. } | StepKind::EnterAmount { .. }
        ) {
            self.capture_delta_baselines(self.scenario.proof, session);
        }
    }

    /// Clear the per-step latches, route and fresh baselines a new step starts
    /// from.
    fn reset_step_state(&mut self) {
        self.step_sent = false;
        self.step_wait_started = false;
        self.repeat_sent_game_tick = None;
        self.relog_logout_sent = false;
        self.relog_session = None;
        self.relog_left_session = false;
        self.relog_login_wanted = false;
        self.game_ticks_waited = 0;
        self.traveller.clear();
        self.route = None;
        self.route_quest_evidence = None;
        self.fresh_xp_baseline = None;
        self.fresh_chat_baseline = None;
    }

    /// Arm the per-step observation episodes (lamp, maze, stall combat, loot
    /// trips, bank returns, random event) for the current step's kind.
    fn arm_step_episodes(&mut self) {
        self.lamp_episode = match self.current_step().kind {
            StepKind::ObserveLampRedemption { reward_stat, .. } => Some(LampEpisodeObservation {
                reward_baseline: self.stat_xp(reward_stat),
                clear_before_dialogue: !Proof::ActiveContinue
                    .check(&self.snapshot, self.obj_names.as_deref()),
                ..LampEpisodeObservation::default()
            }),
            _ => None,
        };
        self.maze_episode = match self.current_step().kind {
            StepKind::ObserveMazeCompletion { spawns, .. } => {
                let ready = self.snapshot.ingame() && self.snapshot.scene_state() == 2;
                let return_tile = snapshot_tile(&self.snapshot)
                    .filter(|tile| ready && !on_maze_square(*tile, spawns));
                Some(MazeEpisodeObservation {
                    return_tile,
                    reward_baseline: return_tile.map(|_| inventory_total(&self.snapshot)),
                    ..MazeEpisodeObservation::default()
                })
            }
            _ => None,
        };
        self.stall_combat = matches!(
            self.current_step().kind,
            StepKind::ObserveStallCombat { .. }
        )
        .then_some(StallCombatObservation::FirstSession);
        self.loot_trips = matches!(
            self.current_step().kind,
            StepKind::ObserveStyleAcrossLootTrips { .. }
        )
        .then(LootTripObservation::default);
        self.combat_bank_returns = matches!(
            self.current_step().kind,
            StepKind::ObserveCombatAcrossBankReturns { .. }
        )
        .then_some(CombatBankReturnObservation {
            bank_generation: self.snapshot.bank_session_generation(),
            ..CombatBankReturnObservation::default()
        });
        if let StepKind::ObserveRandomEvent { cell } = self.current_step().kind {
            // The cells run on the 289 engine (`tools/engine-patches/289`);
            // missing content data leaves the evade range unknown, which the
            // oracle reports instead of guessing.
            let data = api::game_data::for_revision(client::io::ClientRevision::R289).ok();
            self.random_event = Some(RandomEventEpisode::new(cell).with_game_data(data));
        }
    }

    /// The StopScript/StartScript host-script steps: clear or arm the script
    /// state, the protect window, the death baseline and the seeded XP watch.
    fn begin_script_step(&mut self) {
        if matches!(self.current_step().kind, StepKind::StopScript) {
            self.host_script.script_idle = false;
            self.host_script.script_started = false;
            self.host_script.script_receipts.clear();
        }
        if matches!(self.current_step().kind, StepKind::StartScript) {
            self.host_script.script_started = true;
            self.host_script.script_running = false;
            self.host_script.script_receipts.clear();
            if let Some(seeded) = protect_window_seed(&self.scenario) {
                self.protect_window = Some(ProtectWindowObservation::new(seeded));
            }
            self.death_chat_baseline = self
                .scenario
                .settings
                .fail_on_death
                .then(|| crate::tutorial::chat_baseline(&self.snapshot));
            // Several skills can advance before their sequential watches
            // begin (a catching Guard can die before the first cake is stolen).
            // Seed XP is excluded; fresh return-trip watches stay step-local.
            self.xp_baselines.clear();
            for index in self.step + 1..self.scenario.steps.len() {
                let proof = self.scenario.steps[index].wait.arm;
                if matches!(proof, Proof::StatXpGain { .. }) {
                    self.capture_xp_baseline(proof);
                }
            }
            if matches!(self.scenario.proof, Proof::StatXpGain { .. }) {
                self.capture_xp_baseline(self.scenario.proof);
            }
        }
    }

    pub(super) fn capture_delta_baselines(&mut self, proof: Proof, session: u64) {
        proof.capture_delta_baselines(&self.snapshot, session, &mut self.delta_baselines);
    }

    pub(super) fn advance_step(&mut self, session: u64) {
        self.step += 1;
        if self.step >= self.scenario.steps.len() {
            if !matches!(self.scenario.proof, Proof::FreshStatXpGain { .. }) {
                self.capture_xp_baseline(self.scenario.proof);
            }
            self.phase = Phase::Proving;
        } else {
            self.begin_step(session);
        }
    }

    /// Seed complete: ingame, scene 2, a mainland build base, and the
    /// requested mainland landing. The tutorial island's build base is also
    /// `>= 3000`, so the base heuristic alone cannot release the gate.
    pub(super) fn seed_done(&self) -> bool {
        if !self.snapshot.ingame() || self.snapshot.scene_state() != 2 {
            return false;
        }
        if !self.require_mainland_base {
            return true;
        }
        if !self.seed_arrival_observed {
            return false;
        }
        let base_ok = self
            .snapshot
            .base()
            .is_some_and(|(bx, bz)| bx >= 3000 && bz >= 3000);
        let on_grid = match (self.nav_world.as_ref(), self.snapshot.tile()) {
            (Some(w), Some((x, z, l))) => {
                let o = w.collision.origin;
                l == o.level
                    && x >= o.x
                    && z >= o.z
                    && x < o.x + w.collision.width as i32
                    && z < o.z + w.collision.height as i32
            }
            // No world loaded: fall back to the base heuristic; a `Walk`
            // step fails with a clear "no nav world" message later.
            (None, _) => true,
            (Some(_), None) => false,
        };
        base_ok && on_grid
    }
}
