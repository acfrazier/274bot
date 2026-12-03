use super::*;

impl Run {
    pub fn has_script_card(&self) -> bool {
        self.card.is_some()
    }

    pub(super) fn is_gatherer_fleet(&self) -> bool {
        self.config.n > 1 && self.scenario_name.as_deref() == Some("gatherer")
    }

    /// `false` keeps the seed's Start pending while a settings copy owns admission.
    pub(super) fn start_script(&self, play: &Play, name: &str) -> Result<bool, String> {
        let Some(card) = &self.card else {
            return Ok(true);
        };
        let ScriptCard {
            catalog,
            bag: card_bag,
            loadouts,
        } = card;
        let Some(card) = catalog else {
            // Avoid cloning the settings bag while a settings copy holds
            // admission; the dispatcher rechecks the lock, so a racing hold
            // stays fail-closed.
            let start_hold = play
                .scripting
                .script_start_hold
                .lock()
                .map_err(|_| "script start hold unavailable".to_string())?;
            if start_hold.upgrade().is_some() {
                return Ok(false);
            }
            drop(start_hold);
            #[cfg(feature = "luau")]
            if self.luau_arm == Some(LuauGathererArm::Luau) {
                return match play.script_start_luau_typed(
                    name,
                    LUAU_GATHERER_SOURCE.to_owned(),
                    Some(card_bag.as_ref().clone()),
                ) {
                    Ok(()) => Ok(true),
                    Err(script::StartLoadError::Waiting(_)) => Ok(false),
                    Err(error) => Err(format!("luau_gatherer_start_failed:{name}:{error}")),
                };
            }
            return match play.script_start_typed(
                name,
                script::gatherer::CARD.id,
                card_bag.as_ref().clone(),
            ) {
                Ok(()) => Ok(true),
                Err(script::StartLoadError::Waiting(_)) => Ok(false),
                Err(error) => Err(format!("gatherer_native_start_failed:{name}:{error}")),
            };
        };
        // This fixture-owned loadout path starts the slot directly; take the
        // same hold lock as dispatch_start through the slot call, so publishing
        // a copy cannot race admission.
        let start_hold = play
            .scripting
            .script_start_hold
            .lock()
            .map_err(|_| "script start hold unavailable".to_string())?;
        if start_hold.upgrade().is_some() {
            return Ok(false);
        }
        if self.scenario_name.as_deref() == Some("thiever")
            && std::env::var("BOT_MEMORY_SUSTAIN").as_deref() == Ok("1")
        {
            let mut bag = card_bag.as_ref().clone();
            bag.insert("banking".into(), serde_json::json!("Auto"));
            bag.insert("loadout".into(), serde_json::json!("Memory food"));
            bag.insert("foodWithdraw".into(), serde_json::json!(22));
            bag.insert("bankAtFood".into(), serde_json::json!(3));
            let slot = crate::script_slot_or_insert(&play.scripting.scripts, name);
            let mut slot = slot.lock().expect("slot mutex poisoned");
            let loadouts: Arc<[api::loadout::Loadout]> =
                vec![api::loadout::Loadout::new("Memory food").with_carry("Lobster", 1)].into();
            let start = crate::script_runtime::js_surface_start_for_account(
                Arc::clone(card),
                name,
                Some(Arc::new(bag)),
                play.game_data(),
                play.named_banks(),
                loadouts,
                Arc::clone(&play.nav.wilderness_rules),
            );
            slot.start_surface(start)
                .map_err(|error| error.to_string())?;
            drop(slot);
            play.wake(name);
            return Ok(true);
        }
        // Fixtures must not read the operator's saved loadouts.
        let slot = crate::script_slot_or_insert(&play.scripting.scripts, name);
        let mut slot = slot.lock().expect("slot mutex poisoned");
        let start = crate::script_runtime::js_surface_start_for_account(
            Arc::clone(card),
            name,
            Some(Arc::clone(card_bag)),
            play.game_data(),
            play.named_banks(),
            Arc::clone(loadouts),
            Arc::clone(&play.nav.wilderness_rules),
        );
        slot.start_surface(start)
            .map_err(|error| error.to_string())?;
        drop(slot);
        play.wake(name);
        Ok(true)
    }

    pub(super) fn observe_readiness(&mut self, ready: usize, now: Instant) {
        if self.config.workload == Workload::Idle
            && self.qualification_complete.is_none()
            && self.all_ready_since.is_none()
            && ready == self.config.n
        {
            // Idle warmup already includes the readiness settle hold. Its game
            // clock must begin at that same boundary, not after the hold.
            self.gameplay_phases
                .lock()
                .expect("gameplay_phases mutex poisoned")
                .arm();
        }
        update_stable_all_ingame(
            &mut self.all_ready_since,
            &mut self.all_ingame,
            ready,
            self.config.n,
            now,
        );
    }

    /// Next benchmark poll for a frontend without a continuous redraw loop.
    /// Reuse the sampling cadence, and never return an already-past deadline.
    pub fn next_poll_deadline(&self, now: Instant) -> Instant {
        (self.last_sample.unwrap_or(now) + SAMPLE_INTERVAL).max(now)
    }

    fn q4_scripts_are(&self, play: &Play, expected: script::RunState) -> bool {
        self.names
            .iter()
            .all(|name| play.script_state(name) == expected)
    }

    fn record_q4_lifecycle_event(&mut self, play: &Play, now: Instant, event: &str) {
        let scripts = self
            .names
            .iter()
            .map(|name| {
                serde_json::json!({
                    "account": name,
                    "state": format!("{:?}", play.script_state(name)),
                })
            })
            .collect::<Vec<_>>();
        let elapsed_s = self
            .observing
            .map(|started| now.duration_since(started).as_secs_f64());
        self.q4_lifecycle_events.push(serde_json::json!({
            "event": event,
            "elapsed_s": elapsed_s,
            "scripts": scripts,
            "frame_delivery": frame_delivery_qualification(now, false),
        }));
    }

    pub(super) fn drive_q4_lifecycle(
        &mut self,
        play: &Play,
        now: Instant,
        observing: Instant,
    ) -> Result<(), String> {
        match self.q4_frame_cell {
            Some(Q4FrameCell::Pause) => {
                let elapsed = now.duration_since(observing);
                if self.q4_pause_request_at.is_none() && elapsed >= Q4_PAUSE_AFTER {
                    if !self.q4_scripts_are(play, script::RunState::Running) {
                        return Err("q4_pause_started_from_nonrunning_script".into());
                    }
                    self.record_q4_lifecycle_event(play, now, "pause_requested");
                    for name in &self.names {
                        play.script_pause(name);
                    }
                    self.q4_pause_request_at = Some(now);
                }
                if let Some(requested) = self.q4_pause_request_at {
                    if self.q4_pause_started_at.is_none() {
                        if self.q4_scripts_are(play, script::RunState::Paused) {
                            self.q4_pause_started_at = Some(now);
                            self.q4_pause_counts = Some(
                                frame_delivery_observations(&self.names)
                                    .ok_or("q4_pause_counters_unavailable")?,
                            );
                            self.record_q4_lifecycle_event(play, now, "paused");
                        } else if now.duration_since(requested) >= Q4_PAUSE_RESUME_TIMEOUT {
                            return Err("q4_pause_state_not_observed".into());
                        }
                    }
                }
                if let Some(paused_at) = self.q4_pause_started_at {
                    if self.q4_pause_resume_requested_at.is_none()
                        && now.duration_since(paused_at) >= Q4_PAUSE_FOR
                    {
                        if !self.q4_scripts_are(play, script::RunState::Paused) {
                            return Err("q4_script_left_paused_state_before_resume".into());
                        }
                        // Operator pause parks ScriptRunner work, not BotHost
                        // frames: `BotHost.onFrame` fires every client loop
                        // (`BotHost.ts:48-55`) and AccountLeveler checks
                        // `ScriptRunner.state` itself, so every bot keeps
                        // receiving frames.
                        let before = self
                            .q4_pause_counts
                            .as_ref()
                            .ok_or("q4_pause_counters_unavailable")?;
                        let during = frame_delivery_observations(&self.names)
                            .ok_or("q4_pause_counters_unavailable")?;
                        if before.iter().any(|(name, observation)| {
                            during
                                .get(name)
                                .is_none_or(|current| current.delivered <= observation.delivered)
                        }) {
                            return Err("q4_listener_not_delivered_while_script_paused".into());
                        }
                        self.record_q4_lifecycle_event(play, now, "resume_requested");
                        for name in &self.names {
                            play.script_resume(name);
                        }
                        self.q4_pause_resume_requested_at = Some(now);
                    }
                }
                if let Some(requested) = self.q4_pause_resume_requested_at {
                    if self.q4_resume_counts.is_none() {
                        if self.q4_scripts_are(play, script::RunState::Running) {
                            self.q4_resume_counts = Some(
                                frame_delivery_observations(&self.names)
                                    .ok_or("q4_resume_counters_unavailable")?,
                            );
                            self.record_q4_lifecycle_event(play, now, "resumed");
                        } else if now.duration_since(requested) >= Q4_PAUSE_RESUME_TIMEOUT {
                            return Err("q4_resume_state_not_observed".into());
                        }
                    }
                }
            }
            Some(Q4FrameCell::Stop) => {
                if self.q4_stop_counts.is_none() && now.duration_since(observing) >= Q4_STOP_AFTER {
                    if !self.q4_scripts_are(play, script::RunState::Running) {
                        return Err("q4_stop_started_from_nonrunning_script".into());
                    }
                    self.record_q4_lifecycle_event(play, now, "stop_requested");
                    for name in &self.names {
                        play.script_stop(name);
                    }
                    // A Load slot reaps its isolate asynchronously, and a
                    // Stopping slot gets no client frame, so these counts are
                    // final.
                    self.q4_stop_counts = Some(
                        frame_delivery_observations(&self.names)
                            .ok_or("q4_stop_counters_unavailable")?,
                    );
                    self.q4_stop_requested_at = Some(now);
                }
                if let Some(requested) = self.q4_stop_requested_at {
                    if self.q4_scripts_are(play, script::RunState::Idle) {
                        self.q4_stop_requested_at = None;
                        self.record_q4_lifecycle_event(play, now, "stopped");
                    } else if now.duration_since(requested) >= Q4_STOP_IDLE_TIMEOUT {
                        return Err("q4_script_idle_state_not_observed_after_stop".into());
                    }
                }
            }
            Some(
                Q4FrameCell::ZeroListeners
                | Q4FrameCell::OneListener
                | Q4FrameCell::Removal
                | Q4FrameCell::BusyFullBankSampling,
            )
            | None => {}
        }
        Ok(())
    }

    pub(super) fn q4_expected_active(&self) -> Option<usize> {
        Self::q4_expected_active_for(
            self.q4_frame_cell,
            self.config.n,
            self.q4_pause_request_at.is_some(),
            self.q4_pause_started_at.is_some(),
            self.q4_pause_resume_requested_at.is_some(),
            self.q4_resume_counts.is_some(),
            self.q4_stop_counts.is_some(),
        )
    }

    pub(super) fn q4_expected_active_for(
        cell: Option<Q4FrameCell>,
        bot_count: usize,
        pause_requested: bool,
        pause_started: bool,
        resume_requested: bool,
        resume_counts: bool,
        stop_counts: bool,
    ) -> Option<usize> {
        match cell {
            Some(Q4FrameCell::Pause) if !pause_requested => Some(bot_count),
            Some(Q4FrameCell::Pause) if !pause_started || (resume_requested && !resume_counts) => {
                None
            }
            Some(Q4FrameCell::Pause) if resume_counts => Some(bot_count),
            Some(Q4FrameCell::Pause) => Some(0),
            Some(Q4FrameCell::Stop) if stop_counts => Some(0),
            Some(_) | None => Some(bot_count),
        }
    }

    pub(super) fn validate_q4_cell_end(&self, play: &Play) -> Result<(), String> {
        let cell = self.q4_frame_cell.ok_or("q4_cell_missing")?;
        let observations =
            frame_delivery_observations(&self.names).ok_or("q4_frame_counters_unavailable")?;
        if observations
            .values()
            .any(|observation| observation.pending != 0)
        {
            return Err("q4_pending_frame_work_at_observe_end".into());
        }
        match cell {
            Q4FrameCell::ZeroListeners => {
                if observations
                    .values()
                    .any(|observation| observation.attempted == 0 || observation.delivered != 0)
                {
                    return Err("q4_zero_listener_delivery_mismatch".into());
                }
            }
            Q4FrameCell::OneListener | Q4FrameCell::BusyFullBankSampling => {
                if observations.values().any(|observation| {
                    observation.attempted == 0 || observation.delivered != observation.attempted
                }) {
                    return Err("q4_one_listener_delivery_mismatch".into());
                }
            }
            Q4FrameCell::Removal => {
                // The removal delay counts from each bot's script start, so an
                // early bot can remove its listener before observation. The
                // proof uses lifetime counts: frames delivered before removal,
                // none after, still attempted, still Running.
                if frame_delivery_removal_stable(&self.names) != Some(true)
                    || observations
                        .values()
                        .any(|observation| observation.attempted <= observation.delivered)
                    || !self.q4_scripts_are(play, script::RunState::Running)
                {
                    return Err("q4_listener_removal_not_proven".into());
                }
            }
            Q4FrameCell::Pause => {
                let resumed = self
                    .q4_resume_counts
                    .as_ref()
                    .ok_or("q4_pause_resume_not_proven")?;
                if !self.q4_scripts_are(play, script::RunState::Running)
                    || observations.iter().any(|(name, observation)| {
                        resumed
                            .get(name)
                            .is_none_or(|after| observation.delivered <= after.delivered)
                    })
                {
                    return Err("q4_listener_not_delivered_after_resume".into());
                }
            }
            Q4FrameCell::Stop => {
                let stopped = self.q4_stop_counts.as_ref().ok_or("q4_stop_not_proven")?;
                if !self.q4_scripts_are(play, script::RunState::Idle)
                    || observations.iter().any(|(name, observation)| {
                        stopped
                            .get(name)
                            .is_none_or(|at_stop| observation.delivered != at_stop.delivered)
                    })
                {
                    return Err("q4_listener_delivered_after_stop".into());
                }
            }
        }
        Ok(())
    }

    /// Record the Q4 probe markers from the script lines the frontend session
    /// took on its last poll (`(slot, line)`); the session drains the logs, so
    /// the run must read that copy rather than drain them itself.
    pub fn observe_script_lines(&self, lines: &[(String, String)]) {
        if self.q4_frame_arm.is_none() {
            return;
        }
        for (name, line) in lines {
            if self.names.contains(name) {
                collect_script_bank_row(name, line);
            }
        }
    }

    /// Return the script-reported bank row count observed by a test run.
    #[cfg(feature = "test-support")]
    pub fn observed_script_bank_rows_for_test(&self, name: &str) -> Option<usize> {
        FRAME_DELIVERY
            .lock()
            .expect("frame delivery lock poisoned")
            .as_ref()
            .and_then(|slots| slots.get(name))
            .and_then(|counters| counters.bank_rows_from_script)
    }
}
