use super::*;

impl Run {
    /// The profile's game-data trust decision, serialized once.
    pub(super) fn game_data_json(&mut self, play: &Play) -> serde_json::Value {
        self.game_data
            .get_or_insert_with(|| game_data_status_json(play))
            .clone()
    }

    /// One outcome per slot: whether it ever reached `ingame && scene_state
    /// == 2` and its last observed session, scenario and script state.
    fn slot_outcomes(&self, play: &Play) -> Vec<serde_json::Value> {
        let now = Instant::now();
        let statuses = play.statuses();
        let seeds = SEEDS.lock().expect("SEEDS mutex poisoned");
        let seeds = seeds.as_ref();
        self.names
            .iter()
            .map(|name| self.slot_outcome_for(play, name, &statuses, seeds, now))
            .collect()
    }

    /// One slot's outcome record, from its status row, seed and script state.
    fn slot_outcome_for(
        &self,
        play: &Play,
        name: &str,
        statuses: &[crate::SlotStatus],
        seeds: Option<&HashMap<String, Arc<Mutex<Seed>>>>,
        now: Instant,
    ) -> serde_json::Value {
        use crate::memory_slots::{slot_outcome, ScriptView, SeedView, SlotOutcomeInput};
        let seed = seeds
            .and_then(|map| map.get(name))
            .map(|seed| seed.lock().expect("seed mutex poisoned"));
        let status = statuses.iter().find(|s| &s.username == name);
        let script_state = play.script_state(name);
        let qualified_now = self.slot_qualified_now(status, seed.as_ref(), script_state);
        slot_outcome(SlotOutcomeInput {
            name,
            first_ready_s: self
                .ready_latch
                .first_ready(name)
                .map(|at| at.saturating_duration_since(self.started).as_secs_f64()),
            status,
            now,
            seed: seed.as_ref().map(|seed| SeedView {
                status: seed.runner.status(),
                started: seed.started,
                step_names: &seed.step_names,
                last_step: seed.last_step,
            }),
            script: ScriptView {
                state: format!("{script_state:?}"),
                error: play.script_last_error(name),
                runtime: play.memory_script_progress(name),
            },
            qualified_now,
        })
    }

    /// Whether a slot satisfies the run's qualification definition right now.
    fn slot_qualified_now(
        &self,
        status: Option<&crate::SlotStatus>,
        seed: Option<&std::sync::MutexGuard<'_, Seed>>,
        script_state: script::RunState,
    ) -> bool {
        crate::memory_slots::slot_qualified(
            self.config.workload,
            crate::memory_slots::SlotFacts {
                ready_now: status.is_some_and(|s| s.ingame && s.scene_state == 2),
                has_card: self.card.is_some(),
                script_running: script_state == script::RunState::Running,
            },
            seed.map(|seed| (seed.runner.status(), seed.runner.on_start_script()))
                .as_ref()
                .map(|(status, on_start)| (status, *on_start)),
        )
    }

    // Two boundary reads preserve script progress evidence when verbose
    // diagnostic collection is disabled. Never drains logs or sends actions.
    pub(super) fn write_qualification(&mut self, play: &Play, phase: &str) -> Result<(), String> {
        let slots = self.slot_outcomes(play);
        let phases = self
            .gameplay_phases
            .lock()
            .expect("gameplay_phases mutex poisoned");
        if phase == "observe-start"
            && phases.rule != PhaseRule::Ungated
            && !phases.ready(warmup_game_ticks(self.config.warmup))?
        {
            return Err("phase_not_reached:observe_start".into());
        }
        let mut value = serde_json::json!({
            "phase": phase,
            "elapsed_s": self.started.elapsed().as_secs_f64(),
            "ready_ever": self.ready_latch.ever(),
            "slots": slots,
        });
        phases.record(&mut value, warmup_game_ticks(self.config.warmup));
        drop(phases);
        if let Some(arm) = self.q4_frame_arm {
            q4_run_record_metadata(&mut value);
            value["frame_listener_arm"] = arm.as_str().into();
            value["q4_full_bank_rows_expected"] = self.q4_bank_rows.into();
            value["frame_delivery"] =
                frame_delivery_qualification(Instant::now(), phase == "observe-start");
            if let Some(cell) = self.q4_frame_cell {
                value["q4_frame_cell"] = cell.as_str().into();
            }
            value["q4_lifecycle_events"] =
                serde_json::Value::Array(self.q4_lifecycle_events.clone());
        }
        if let Some(gate) = duel_gate_summary() {
            value["duel_gate"] = gate;
        }
        if self.is_gatherer_fleet() {
            if let Some((_, summary)) =
                crate::memory_diagnostics::gatherer_verdict_json(phase == "observe-end")
            {
                value["gatherer_fleet_qualification"] = summary;
            }
        }
        if let Some(arm) = self.luau_arm {
            value["feature_workload"] = arm.as_str().into();
        }
        write_row(&mut self.qualification_output, &value).map_err(|e| e.to_string())
    }

    /// The duel fleet's recorded failure, named with its slot's account,
    /// after the diagnostics it owes when they are enabled.
    pub(super) fn duel_fleet_failure(
        &mut self,
        play: &Play,
        failure: DuelFleetFailure,
    ) -> Result<String, String> {
        let failure = format!("{} ({})", failure.message, self.names[failure.slot]);
        if self.diagnostics {
            self.write_diagnostics(play, Some(&failure))?;
        }
        Ok(failure)
    }

    /// The fail-closed record: which slots ever qualified and where each of
    /// the others stopped. Best effort, and never replaces the failure it
    /// documents.
    pub(super) fn record_failure(&mut self, play: &Play, error: &str) {
        let slots = self.slot_outcomes(play);
        let ready_now = slots
            .iter()
            .filter(|slot| slot["ingame_scene2_now"] == true)
            .count();
        let mut value = serde_json::json!({
            "phase": "failed",
            "error": error,
            "elapsed_s": self.started.elapsed().as_secs_f64(),
            "wanted": self.config.n,
            "ready_now": ready_now,
            "ready_ever": self.ready_latch.ever(),
            "slots": slots,
        });
        if let Some(arm) = self.q4_frame_arm {
            q4_run_record_metadata(&mut value);
            value["frame_listener_arm"] = arm.as_str().into();
            value["q4_full_bank_rows_expected"] = self.q4_bank_rows.into();
            value["frame_delivery"] = frame_delivery_qualification(Instant::now(), false);
            if let Some(cell) = self.q4_frame_cell {
                value["q4_frame_cell"] = cell.as_str().into();
            }
            value["q4_lifecycle_events"] =
                serde_json::Value::Array(self.q4_lifecycle_events.clone());
        }
        self.gameplay_phases
            .lock()
            .expect("gameplay_phases mutex poisoned")
            .record(&mut value, warmup_game_ticks(self.config.warmup));
        if let Some(gate) = duel_gate_summary() {
            value["duel_gate"] = gate;
        }
        if self.is_gatherer_fleet() {
            if let Some((_, summary)) = crate::memory_diagnostics::gatherer_verdict_json(false) {
                value["gatherer_fleet_qualification"] = summary;
            }
        }
        if let Err(write_error) = write_row(&mut self.qualification_output, &value) {
            eprintln!("memory benchmark: could not record slot outcomes: {write_error}");
        }
    }

    pub(super) fn write_diagnostics(
        &mut self,
        play: &Play,
        failure: Option<&str>,
    ) -> Result<(), String> {
        let mut slots = Vec::with_capacity(self.names.len());
        let seeds = SEEDS.lock().expect("SEEDS mutex poisoned");
        for name in &self.names {
            let seed = seeds.as_ref().and_then(|s| s.get(name)).map(|s| {
                let s = s.lock().expect("s mutex poisoned");
                serde_json::json!({"status":format!("{:?}",s.runner.status()),"started":s.started})
            });
            slots.push(serde_json::json!({"name":name,"seed":seed,"state":format!("{:?}",play.script_state(name)),"error":play.script_last_error(name),"runtime":play.memory_script_progress(name),"diagnostics":crate::memory_diagnostics::sample(name)}));
        }
        let row = serde_json::json!({"record":"diagnostics","elapsed_s":self.started.elapsed().as_secs_f64(),"failure":failure,"slots":slots});
        // A separate record type in the diagnostic-only sidecar keeps original
        // Sample consumers and baseline JSONL unchanged.
        write_row(
            self.diagnostic_output.as_mut().expect("diagnostic output"),
            &row,
        )
        .map_err(|e| e.to_string())
    }

    /// Rotate focus every 30s, or keep slot zero for fixed-focus panel cells.
    pub fn focus_index(&self) -> usize {
        if self.render_policy.pins_focus() {
            return 0;
        }
        let n = self.names.len().max(1);
        (self.started.elapsed().as_secs() / 30) as usize % n
    }
}

/// The game-data trust decision as JSON, or null without a server profile.
fn game_data_status_json(play: &Play) -> serde_json::Value {
    play.server_profile()
        .map_or(serde_json::Value::Null, |profile| {
            profile.game_data_status().to_json()
        })
}
