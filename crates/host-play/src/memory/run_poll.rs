use super::*;

impl Run {
    /// Drive warmup/observe/lifecycle. `Ok(true)` when teardown finished. A
    /// failure is recorded per slot before it is returned, because both
    /// frontends exit on it.
    pub fn poll(&mut self, play: &Play) -> Result<bool, String> {
        let result = self.poll_inner(play, None);
        if let Err(error) = &result {
            self.record_failure(play, error);
        }
        result
    }

    /// Sample the headed owner's real mailboxes only when a benchmark row is due.
    #[cfg(feature = "render-diagnostics")]
    pub fn poll_with_render_samples(
        &mut self,
        play: &Play,
        mut sample: impl FnMut(&str) -> Option<serde_json::Value>,
    ) -> Result<bool, String> {
        let result = self.poll_inner(play, Some(&mut sample));
        if let Err(error) = &result {
            self.record_failure(play, error);
        }
        result
    }

    /// Put a test run at the terminal observation boundary without a live server.
    #[cfg(feature = "test-support")]
    pub fn finish_for_test(&mut self) {
        self.teardown = Some(Instant::now());
        self.config.teardown = Duration::ZERO;
    }

    fn poll_inner(
        &mut self,
        play: &Play,
        mut render_sample: Option<&mut RenderHeadSample<'_>>,
    ) -> Result<bool, String> {
        let now = Instant::now();
        let sample_due = self
            .last_sample
            .is_none_or(|sample| now.duration_since(sample) >= Duration::from_secs(1));
        if self.q4_frame_arm.is_some() && sample_due {
            let observed_rows = frame_delivery_bank_rows(&self.names);
            if self.observing.is_some() {
                if observed_rows != self.q4_bank_rows {
                    return Err(format!(
                        "q4_full_bank_rows_changed: expected={:?} observed={observed_rows:?}",
                        self.q4_bank_rows
                    ));
                }
            } else {
                self.q4_bank_rows = observed_rows;
            }
        }
        let statuses = play.statuses();
        self.ready_latch.observe(&statuses, now);
        let ready = statuses
            .iter()
            .filter(|s| s.ingame && s.scene_state == 2)
            .count();

        self.observe_readiness(ready, now);

        let gatherer_fleet = self.is_gatherer_fleet();
        let gatherer_active = gatherer_fleet && self.teardown.is_none();
        if gatherer_active {
            if let Some(selected) = play.game_data() {
                if let Some(catalog) = api::gather_methods::cached(&selected) {
                    crate::memory_diagnostics::gatherer_catalog(catalog);
                }
            }
            for name in &self.names {
                let native_status = play.script_native_status(name);
                crate::memory_diagnostics::gatherer_native_status(
                    name,
                    play.script_state(name),
                    native_status.as_deref(),
                );
                if let Some(error) = play.script_last_error(name) {
                    crate::memory_diagnostics::gatherer_script_error(name, &error);
                }
            }
        }
        let mut seeded = 0usize;
        let mut proved = 0usize;
        if self.config.workload != Workload::Idle {
            let map = {
                let seeds = SEEDS.lock().expect("SEEDS mutex poisoned");
                seeds
                    .as_ref()
                    .cloned()
                    .ok_or("memory seeds not installed")?
            };
            for name in &self.names {
                let seed_arc = map
                    .get(name)
                    .ok_or_else(|| format!("missing seed for {name}"))?
                    .clone();
                let (status, on_start, already_started, duel) = {
                    let mut seed = seed_arc.lock().expect("seed_arc mutex poisoned");
                    if seed.runner.take_relog_login() {
                        if let Some(arm) = play.arm(name) {
                            arm.arm_explicit_login();
                        }
                    }
                    let status = seed.runner.status();
                    if let scenario::RunnerStatus::Running { step, .. } = &status {
                        seed.last_step = Some(*step);
                    }
                    (
                        status,
                        seed.runner.on_start_script(),
                        seed.started,
                        seed.duel.clone(),
                    )
                };
                if let Some(failure) = duel.as_ref().and_then(|duel| duel.gate.failure()) {
                    return Err(self.duel_fleet_failure(play, failure)?);
                }
                match status {
                    scenario::RunnerStatus::Failed(msg) => {
                        let failure = if gatherer_fleet {
                            format!("gatherer_missing_evidence:scenario_runner:{name}:{msg}")
                        } else {
                            format!("benchmark seed/proof failed for {name}: {msg}")
                        };
                        if self.diagnostics {
                            self.write_diagnostics(play, Some(&failure))?;
                        }
                        return Err(failure);
                    }
                    scenario::RunnerStatus::Passed => {
                        seeded += 1;
                        proved += 1;
                    }
                    _ if on_start => {
                        seeded += 1;
                        if !already_started {
                            // A duel slot Starts only on a permit granted once
                            // every other slot has reported clear since this
                            // request.
                            let permitted =
                                match duel.as_ref().map(|duel| duel.gate.poll_start(duel.slot)) {
                                    None | Some(StartPermit::Granted) => true,
                                    Some(StartPermit::Wait) => false,
                                    Some(StartPermit::Refused(failure)) => {
                                        return Err(self.duel_fleet_failure(play, failure)?);
                                    }
                                };
                            if permitted && self.start_script(play, name)? {
                                let mut seed = seed_arc.lock().expect("seed_arc mutex poisoned");
                                seed.started = true;
                                if gatherer_fleet {
                                    seed.runner.observe_script_running();
                                    crate::memory_diagnostics::gatherer_started(name);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                if let Some(error) = play.script_last_error(name) {
                    let failure = if gatherer_fleet {
                        format!("gatherer_native_failure:{name}:{error}")
                    } else {
                        format!("{name}: {error}")
                    };
                    if self.diagnostics {
                        self.write_diagnostics(play, Some(&failure))?;
                    }
                    return Err(failure);
                }
            }
        }
        if gatherer_active {
            match crate::memory_diagnostics::gatherer_verdict_current() {
                Some(crate::memory_diagnostics::GathererVerdict::Pending) => proved = 0,
                Some(crate::memory_diagnostics::GathererVerdict::Pass { .. }) => {
                    proved = self.config.n;
                }
                Some(crate::memory_diagnostics::GathererVerdict::Fail(error)) => {
                    if self.diagnostics {
                        self.write_diagnostics(play, Some(&error))?;
                    }
                    return Err(error);
                }
                None => {
                    return Err("gatherer_missing_evidence:collector_unavailable".into());
                }
            }
        }

        let active = self
            .names
            .iter()
            .filter(|name| play.script_state(name) == script::RunState::Running)
            .count();
        let q4_bank_rows = self.q4_bank_rows;
        let q4_ready = self.q4_frame_arm.is_none() || q4_bank_rows.is_some();

        // Unseeded idle: stable ingame readiness only. Seeded idle: seed
        // completed, no scripts. Active/lifecycle: all ready, seeded,
        // XP-proved, and scripts up.
        let established = if self.config.workload == Workload::SeededIdle {
            ready == self.config.n && seeded == self.config.n && active == 0
        } else if self.card.is_none() {
            ready == self.config.n
        } else {
            ready == self.config.n
                && seeded == self.config.n
                && proved == self.config.n
                && active == self.config.n
        };
        let established = established && q4_ready;

        if self.qualification_complete.is_none() && established {
            if let Some(all_ingame) = self.all_ingame {
                self.qualification_complete = Some(qualification_timestamp(
                    self.config.workload,
                    all_ingame,
                    now,
                ));
                if self.config.workload != Workload::Idle {
                    self.gameplay_phases
                        .lock()
                        .expect("gameplay_phases mutex poisoned")
                        .arm();
                }
            }
        }
        let phase_gated = self
            .gameplay_phases
            .lock()
            .expect("gameplay_phases mutex poisoned")
            .rule
            != PhaseRule::Ungated;
        let phase_ready = if self.observing.is_none() && phase_gated {
            self.gameplay_phases
                .lock()
                .expect("gameplay_phases mutex poisoned")
                .ready(warmup_game_ticks(self.config.warmup))?
        } else {
            true
        };
        let frame_boundary_ready = self.observing.is_some()
            || self.q4_frame_arm.is_none()
            || frame_delivery_pending_zero();
        let qualify_bound = if self.scenario_name.as_deref() == Some("duel_arena") {
            DUEL_FLEET_DEADLINE
        } else {
            Duration::from_secs(1800)
        };
        if phase_gated && self.observing.is_none() && self.started.elapsed() > qualify_bound {
            return Err("phase_not_reached:qualification_timeout".into());
        }
        if self.qualification_complete.is_none() && self.started.elapsed() > qualify_bound {
            if gatherer_fleet {
                return Err("gatherer_missing_evidence:qualification_timeout".into());
            }
            return Err(format!(
                "blocked: ready={ready} seeded={seeded} proved={proved} wanted={} ever_ready={}",
                self.config.n,
                self.ready_latch.ever()
            ));
        }
        if self.observing.is_none()
            && phase_ready
            && frame_boundary_ready
            && self
                .qualification_complete
                .is_some_and(|t| t.elapsed() >= self.config.warmup)
        {
            if !established {
                return Err("workload did not remain ready through warmup".into());
            }
            if self.q4_frame_arm.is_some() {
                self.q4_bank_rows = q4_bank_rows;
            }
            self.write_qualification(play, "observe-start")?;
            #[cfg(feature = "memory-profile")]
            for name in &self.names {
                crate::work_oracle_profile::begin_window(name);
            }
            self.observing = Some(now);
        }
        if let Some(observing) = self.observing {
            if self.q4_frame_arm.is_some() && self.teardown.is_none() {
                self.drive_q4_lifecycle(play, now, observing)?;
                let active_now = self
                    .names
                    .iter()
                    .filter(|name| play.script_state(name) == script::RunState::Running)
                    .count();
                if self
                    .q4_expected_active()
                    .is_some_and(|expected| active_now != expected)
                {
                    return Err(format!(
                        "q4_listener_probe_state_mismatch: cell={:?} active={active_now} expected={:?}",
                        self.q4_frame_cell,
                        self.q4_expected_active()
                    ));
                }
                if self.q4_frame_cell == Some(Q4FrameCell::Removal)
                    && sample_due
                    && frame_delivery_removal_stable(&self.names) == Some(false)
                {
                    return Err("q4_listener_delivered_after_removal".into());
                }
            }
            if self.config.workload == Workload::Lifecycle
                && self.teardown.is_none()
                && observing.elapsed() < self.config.observe
            {
                let cycle = observing.elapsed().as_secs() / 60;
                let should_stop = cycle % 2 == 1;
                if cycle != self.lifecycle_cycle {
                    for name in &self.names {
                        if should_stop {
                            if gatherer_fleet {
                                crate::memory_diagnostics::gatherer_planned_stop(name);
                            }
                            play.script_stop(name);
                        } else {
                            let admitted = self.start_script(play, name)?;
                            if gatherer_fleet {
                                if !admitted {
                                    return Err(format!(
                                        "gatherer_lifecycle_start_not_admitted:{name}"
                                    ));
                                }
                                crate::memory_diagnostics::gatherer_planned_start(name);
                            }
                        }
                    }
                    self.stopped = should_stop;
                    self.lifecycle_cycle = cycle;
                }
            }
            if observing.elapsed() >= self.config.observe && self.teardown.is_none() {
                if gatherer_fleet
                    && !self.stopped
                    && !matches!(
                        crate::memory_diagnostics::gatherer_verdict_current(),
                        Some(crate::memory_diagnostics::GathererVerdict::Pass { .. })
                    )
                {
                    return Err("gatherer_restart_incomplete_at_observe_end".into());
                }
                if self.q4_frame_arm.is_some() && !frame_delivery_pending_zero() {
                    return Ok(false);
                }
                if self.q4_frame_arm.is_some() {
                    self.validate_q4_cell_end(play)?;
                }
                self.write_qualification(play, "observe-end")?;
                #[cfg(feature = "memory-profile")]
                {
                    self.work_eat_threshold_capture = Some(close_work_observation(&self.names));
                }
                for name in &self.names {
                    play.script_stop(name);
                }
                self.stopped = true;
                self.teardown = Some(now);
            }
        }

        if sample_due {
            let (allocs, alloc_bytes, live_bytes) = rust_allocator_counts();
            let metrics = script_js::runtime::memory_profile::snapshots();
            let sum = |key: &str| metrics.iter().filter_map(|m| m[key].as_u64()).sum::<u64>();
            let live = sum("v8_live");
            let sampled = metrics
                .iter()
                .filter(|m| m["v8_live"] == 1 && m["v8_heap_samples"].as_u64().unwrap_or(0) > 0)
                .count() as u64;
            let gpu = client::profiling::gpu_bytes();
            let sample = Sample {
                frontend: self.frontend.into(),
                n: self.config.n,
                workload: self.config.workload,
                elapsed_s: self.started.elapsed().as_secs_f64(),
                phase: if self.teardown.is_some() {
                    "teardown".into()
                } else if self.observing.is_some() {
                    "observe".into()
                } else if self.qualification_complete.is_some() {
                    "warmup".into()
                } else {
                    "seed".into()
                },
                ready,
                active,
                resident_bytes: crate::current_resident_bytes(),
                // sample_process first field is peak. Windows: never Some(0)
                // (fail/zero → None). Unix: preserve prior Some(sample.0)
                // including Some(0) when getrusage/sentinel yields 0.
                peak_resident_bytes: {
                    let peak = crate::sample_process().0;
                    #[cfg(windows)]
                    {
                        if peak == 0 {
                            None
                        } else {
                            Some(peak)
                        }
                    }
                    #[cfg(not(windows))]
                    {
                        Some(peak)
                    }
                },
                rust_allocations: (!cfg!(feature = "memory-profile-no-alloc")).then_some(allocs),
                rust_allocated_bytes: (!cfg!(feature = "memory-profile-no-alloc"))
                    .then_some(alloc_bytes),
                rust_live_bytes: (!cfg!(feature = "memory-profile-no-alloc")).then_some(live_bytes),
                snapshot_inflight_bytes: Some(sum("snapshot_inflight_bytes")),
                snapshot_inflight_capacity: Some(sum("snapshot_inflight_capacity")),
                v8_used_bytes: (live == sampled).then(|| sum("v8_used_bytes")),
                v8_total_bytes: (live == sampled).then(|| sum("v8_total_bytes")),
                gpu_tracked_bytes: Some(gpu.buffers + gpu.textures),
                native_allocator: native_allocator_sample(),
            };
            let mut value = sample.to_json();
            if let Some(arm) = self.q4_frame_arm {
                q4_run_record_metadata(&mut value);
                value["frame_listener_arm"] = arm.as_str().into();
                value["q4_full_bank_rows_expected"] = self.q4_bank_rows.into();
                value["frame_delivery"] = frame_delivery_samples(now);
                if let Some(cell) = self.q4_frame_cell {
                    value["q4_frame_cell"] = cell.as_str().into();
                    // Running scripts this row must show: the pause and stop
                    // cells park them on purpose (0 while paused or after
                    // stop, null in a transition the run itself bounds).
                    value["q4_expected_active"] = self.q4_expected_active().into();
                }
            }
            let cpu = process_cpu_seconds();
            value["process_cpu_user_s"] = cpu.map(|v| v.0).into();
            value["process_cpu_system_s"] = cpu.map(|v| v.1).into();
            value["allocation_counting"] = (!cfg!(feature = "memory-profile-no-alloc")).into();
            value["diagnostic_sidecar"] = self.diagnostics.into();
            value["benchmark_scenario"] = match self.luau_arm {
                Some(arm) => arm.as_str().into(),
                None => self.scenario_name.clone().into(),
            };
            if let Some(arm) = self.luau_arm {
                // The feature-lane fields of the release memory A/B; only a
                // Luau run reports VM bytes, since the control has no VM.
                let (luau_runs, luau_used) = self
                    .names
                    .iter()
                    .filter_map(|name| play.memory_script_metrics(name))
                    .filter_map(|metrics| metrics["used_bytes"].as_u64())
                    .fold((0usize, 0u64), |(runs, bytes), used| {
                        (runs + 1, bytes + used)
                    });
                value["feature_workload"] = arm.as_str().into();
                value["feature_ready"] = ready.into();
                value["feature_active"] = luau_runs.into();
                value["feature_proved"] = if proved == self.config.n {
                    luau_runs
                } else {
                    0
                }
                .into();
                value["feature_continuing"] = active.into();
                value["feature_not_used"] = (luau_runs == 0).into();
                value["luau_used_bytes"] = luau_used.into();
            }
            if let Some(plan) = &self.raster_plan {
                value["requested_raster_plan"] = serde_json::json!(plan);
            }
            value["contention_qualification"] = (self.config.n > 1
                && matches!(
                    self.scenario_name.as_deref(),
                    Some("moss_giant_bank_start" | "gatherer")
                ))
            .into();
            value["all_bots_ingame_scene2_s"] = self
                .all_ingame
                .map(|ready| ready.duration_since(self.started).as_secs_f64())
                .into();
            value["qualification_complete_s"] = self
                .qualification_complete
                .map(|ready| ready.duration_since(self.started).as_secs_f64())
                .into();
            let host_timings = host::performance_profile::snapshots();
            value["host_profile_slots"] = host_timings.len().into();
            value["host_loop_total_ns"] = host_timings
                .iter()
                .map(|timing| timing.loop_ns)
                .sum::<u64>()
                .into();
            value["host_observe_total_ns"] = host_timings
                .iter()
                .map(|timing| timing.observe_ns)
                .sum::<u64>()
                .into();
            value["host_raster_total_ns"] = host_timings
                .iter()
                .map(|timing| timing.raster_ns)
                .sum::<u64>()
                .into();
            #[cfg(feature = "memory-profile")]
            {
                value["work_oracle_profile"] = crate::work_oracle_profile::snapshots();
                value["eat_threshold_capture"] = self
                    .work_eat_threshold_capture
                    .clone()
                    .unwrap_or_else(|| account_eat_threshold_capture_rows(&self.names));
            }
            PANEL_CALLBACKS.write_snapshot(&mut value);
            // Requested mode metadata only — not observed GPU/cadence proof.
            value["single_renderer"] = self.single_renderer.into();
            value["render_policy"] = self.render_policy.as_str().into();
            value["render_policy_requested"] = true.into();
            value["gpu_buffer_bytes"] = gpu.buffers.into();
            value["gpu_texture_bytes"] = gpu.textures.into();
            value["gpu_peak_tracked_bytes"] = gpu.peak.into();
            #[cfg(feature = "render-diagnostics")]
            {
                let render = host::render_head::workspace_stats();
                value["render_service"] = serde_json::json!({
                    "pump_calls": render.pump_calls(),
                    "max_actual_pump_interval_ns": render.max_pump_interval().as_nanos(),
                    "pump_interval_scope": "process lifetime",
                    "scene_leases": render.leased(),
                    "busy": render.busy(),
                    "fault_totals": render.faults().totals(),
                    "client_test_controls_compiled": client::render::backend::render_test_hooks_compiled(),
                    "drawing_instrumentation_compiled": client::render::backend::draw_memory_profile_compiled(),
                    "calibration_inputs": crate::render_calibration::configured_inputs(),
                    "calibration_static_bytes": crate::render_calibration::static_storage_bytes(),
                });
                let readback = client::render::backend::readback::readback_stats();
                value["render_readback"] = serde_json::json!({
                    "submitted": readback.submitted(),
                    "completed": readback.completed(),
                    "max_submit_to_completion_ns": readback.max_submit_to_completion().as_nanos(),
                    "maxima_scope": "process lifetime; successful readbacks only",
                    "diagnostic_static_bytes": client::render::backend::readback::diagnostic_storage_bytes(),
                });
            }
            if let Some(sample) = render_sample.as_mut() {
                value["render_heads"] = self
                    .names
                    .iter()
                    .map(|name| serde_json::json!({"name": name, "head": sample(name)}))
                    .collect();
            }
            value["v8_live_isolates"] = live.into();
            value["v8_sampled_isolates"] = sampled.into();
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            value["v8_max_sample_age_ms"] = metrics
                .iter()
                .filter(|m| m["v8_live"] == 1)
                .filter_map(|m| m["v8_updated_ms"].as_u64())
                .map(|t| now_ms.saturating_sub(t))
                .max()
                .map(serde_json::Value::from)
                .unwrap_or(serde_json::Value::Null);
            for key in ["script_tick_count", "script_tick_total_ns"] {
                value[key] = sum(key).into();
            }
            value["script_tick_max_ns"] = metrics
                .iter()
                .filter_map(|m| m["script_tick_max_ns"].as_u64())
                .max()
                .unwrap_or(0)
                .into();
            value["snapshot_sum_isolate_peak_capacity"] = sum("snapshot_peak_capacity").into();
            for (key, counter) in [
                ("client_tick", &client::profiling::CLIENT_TICK),
                ("ui_draw", &client::profiling::UI_DRAW),
            ] {
                let (count, total, max) = counter.read();
                value[format!("{key}_count")] = count.into();
                value[format!("{key}_total_ns")] = total.into();
                value[format!("{key}_max_ns")] = max.into();
            }
            let (ui_frame_count, ui_frame_total_ns, _) = client::profiling::UI_FRAME.read();
            value["ui_frame_count"] = ui_frame_count.into();
            value["ui_frame_total_ns"] = ui_frame_total_ns.into();
            value["ui_frame_max_ns"] = take_panel_frame_interval_max_ns().into();
            value["ui_frame_max_scope"] = "sample-interval".into();
            crate::memory_startup::add_sample_fields(&mut value, self.started);
            value["ready_ever"] = self.ready_latch.ever().into();
            let seed_counts = (self.config.workload != Workload::Idle).then_some((seeded, proved));
            value["seeded"] = seed_counts.map(|(seeded, _)| seeded).into();
            value["proved"] = seed_counts.map(|(_, proved)| proved).into();
            value["game_data"] = self.game_data_json(play);
            writeln!(self.output, "{value}").map_err(|e| e.to_string())?;
            // Flush complete rows before returning a terminal result; a
            // frontend may exit without running destructors.
            self.output.flush().map_err(|e| e.to_string())?;
            if self.diagnostics {
                self.write_diagnostics(play, None)?;
            }
            self.last_sample = Some(now);
        }

        let finished = self
            .teardown
            .is_some_and(|t| t.elapsed() >= self.config.teardown);
        Ok(finished)
    }
}
