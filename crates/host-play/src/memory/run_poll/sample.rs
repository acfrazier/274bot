use super::*;

/// Counters read once for one sample row and shared by its field groups.
pub(super) struct SampleReads {
    allocs: (u64, u64, u64),
    metrics: Vec<serde_json::Value>,
    v8_live: u64,
    v8_sampled: u64,
    gpu: client::profiling::GpuBytes,
}

impl SampleReads {
    fn read() -> Self {
        let allocs = rust_allocator_counts();
        let metrics = script_js::runtime::memory_profile::snapshots();
        let v8_live = sum_metric(&metrics, "v8_live");
        let v8_sampled = metrics
            .iter()
            .filter(|m| m["v8_live"] == 1 && m["v8_heap_samples"].as_u64().unwrap_or(0) > 0)
            .count() as u64;
        let gpu = client::profiling::gpu_bytes();
        Self {
            allocs,
            metrics,
            v8_live,
            v8_sampled,
            gpu,
        }
    }
}

fn sum_metric(metrics: &[serde_json::Value], key: &str) -> u64 {
    metrics.iter().filter_map(|m| m[key].as_u64()).sum::<u64>()
}

// sample_process first field is peak. Windows: never Some(0)
// (fail/zero → None). Unix: preserve prior Some(sample.0)
// including Some(0) when getrusage/sentinel yields 0.
fn peak_resident_bytes() -> Option<u64> {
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
}

impl Run {
    /// Write one sample row, then flush it so a frontend exit cannot lose it.
    pub(super) fn write_sample(
        &mut self,
        play: &Play,
        now: Instant,
        render_sample: Option<&mut RenderHeadSample<'_>>,
        tally: PollTally,
    ) -> Result<(), String> {
        let reads = SampleReads::read();
        let mut value = self.sample_record(&reads, tally).to_json();
        self.q4_sample_fields(&mut value, now);
        self.process_sample_fields(&mut value);
        self.luau_sample_fields(play, &mut value, tally);
        self.scenario_sample_fields(&mut value);
        self.host_timing_fields(&mut value);
        self.render_sample_fields(&mut value, &reads, render_sample);
        v8_sample_fields(&mut value, &reads);
        counter_sample_fields(&mut value, self.started);
        value["ready_ever"] = self.ready_latch.ever().into();
        let seed_counts =
            (self.config.workload != Workload::Idle).then_some((tally.seeded, tally.proved));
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
        Ok(())
    }

    fn sample_record(&self, reads: &SampleReads, tally: PollTally) -> Sample {
        let (allocs, alloc_bytes, live_bytes) = reads.allocs;
        let sum = |key: &str| sum_metric(&reads.metrics, key);
        let counted = !cfg!(feature = "memory-profile-no-alloc");
        Sample {
            frontend: self.frontend.into(),
            n: self.config.n,
            workload: self.config.workload,
            elapsed_s: self.started.elapsed().as_secs_f64(),
            phase: self.phase_name().into(),
            ready: tally.ready,
            active: tally.active,
            resident_bytes: crate::current_resident_bytes(),
            peak_resident_bytes: peak_resident_bytes(),
            rust_allocations: counted.then_some(allocs),
            rust_allocated_bytes: counted.then_some(alloc_bytes),
            rust_live_bytes: counted.then_some(live_bytes),
            snapshot_inflight_bytes: Some(sum("snapshot_inflight_bytes")),
            snapshot_inflight_capacity: Some(sum("snapshot_inflight_capacity")),
            v8_used_bytes: (reads.v8_live == reads.v8_sampled).then(|| sum("v8_used_bytes")),
            v8_total_bytes: (reads.v8_live == reads.v8_sampled).then(|| sum("v8_total_bytes")),
            gpu_tracked_bytes: Some(reads.gpu.buffers + reads.gpu.textures),
            native_allocator: native_allocator_sample(),
        }
    }

    fn phase_name(&self) -> &'static str {
        if self.teardown.is_some() {
            "teardown"
        } else if self.observing.is_some() {
            "observe"
        } else if self.qualification_complete.is_some() {
            "warmup"
        } else {
            "seed"
        }
    }

    /// q4 frame-listener fields; present only when the run arms a q4 cell.
    fn q4_sample_fields(&self, value: &mut serde_json::Value, now: Instant) {
        if let Some(arm) = self.q4_frame_arm {
            q4_run_record_metadata(value);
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
    }

    /// Process CPU time and the run's identity fields.
    fn process_sample_fields(&self, value: &mut serde_json::Value) {
        let cpu = process_cpu_seconds();
        value["process_cpu_user_s"] = cpu.map(|v| v.0).into();
        value["process_cpu_system_s"] = cpu.map(|v| v.1).into();
        value["allocation_counting"] = (!cfg!(feature = "memory-profile-no-alloc")).into();
        value["diagnostic_sidecar"] = self.diagnostics.into();
        value["benchmark_scenario"] = match self.luau_arm {
            Some(arm) => arm.as_str().into(),
            None => self.scenario_name.clone().into(),
        };
    }

    /// The feature-lane fields of the release memory A/B; only a Luau run
    /// reports VM bytes, since the control has no VM.
    fn luau_sample_fields(&self, play: &Play, value: &mut serde_json::Value, tally: PollTally) {
        if let Some(arm) = self.luau_arm {
            let (luau_runs, luau_used) = self
                .names
                .iter()
                .filter_map(|name| play.memory_script_metrics(name))
                .filter_map(|metrics| metrics["used_bytes"].as_u64())
                .fold((0usize, 0u64), |(runs, bytes), used| {
                    (runs + 1, bytes + used)
                });
            value["feature_workload"] = arm.as_str().into();
            value["feature_ready"] = tally.ready.into();
            value["feature_active"] = luau_runs.into();
            value["feature_proved"] = if tally.proved == self.config.n {
                luau_runs
            } else {
                0
            }
            .into();
            value["feature_continuing"] = tally.active.into();
            value["feature_not_used"] = (luau_runs == 0).into();
            value["luau_used_bytes"] = luau_used.into();
        }
    }

    /// Scenario qualification and timing fields.
    fn scenario_sample_fields(&self, value: &mut serde_json::Value) {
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
    }

    /// Host loop timings, and the work-oracle profile when memory-profiling.
    fn host_timing_fields(&self, value: &mut serde_json::Value) {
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
    }

    /// Panel callbacks, requested render mode, GPU bytes, and render heads.
    fn render_sample_fields(
        &self,
        value: &mut serde_json::Value,
        reads: &SampleReads,
        mut render_sample: Option<&mut RenderHeadSample<'_>>,
    ) {
        PANEL_CALLBACKS.write_snapshot(value);
        // Requested mode metadata only — not observed GPU/cadence proof.
        value["single_renderer"] = self.single_renderer.into();
        value["render_policy"] = self.render_policy.as_str().into();
        value["render_policy_requested"] = true.into();
        value["gpu_buffer_bytes"] = reads.gpu.buffers.into();
        value["gpu_texture_bytes"] = reads.gpu.textures.into();
        value["gpu_peak_tracked_bytes"] = reads.gpu.peak.into();
        #[cfg(feature = "render-diagnostics")]
        render_diagnostics_fields(value);
        if let Some(sample) = render_sample.as_mut() {
            value["render_heads"] = self
                .names
                .iter()
                .map(|name| serde_json::json!({"name": name, "head": sample(name)}))
                .collect();
        }
    }
}

/// Render-service and readback counters for the render-diagnostics build.
#[cfg(feature = "render-diagnostics")]
fn render_diagnostics_fields(value: &mut serde_json::Value) {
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

/// V8 isolate counts, sample age, and script tick counters.
fn v8_sample_fields(value: &mut serde_json::Value, reads: &SampleReads) {
    value["v8_live_isolates"] = reads.v8_live.into();
    value["v8_sampled_isolates"] = reads.v8_sampled.into();
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    value["v8_max_sample_age_ms"] = reads
        .metrics
        .iter()
        .filter(|m| m["v8_live"] == 1)
        .filter_map(|m| m["v8_updated_ms"].as_u64())
        .map(|t| now_ms.saturating_sub(t))
        .max()
        .map(serde_json::Value::from)
        .unwrap_or(serde_json::Value::Null);
    for key in ["script_tick_count", "script_tick_total_ns"] {
        value[key] = sum_metric(&reads.metrics, key).into();
    }
    value["script_tick_max_ns"] = reads
        .metrics
        .iter()
        .filter_map(|m| m["script_tick_max_ns"].as_u64())
        .max()
        .unwrap_or(0)
        .into();
    value["snapshot_sum_isolate_peak_capacity"] =
        sum_metric(&reads.metrics, "snapshot_peak_capacity").into();
}

/// Client and UI counters, the UI frame interval, and the startup fields.
fn counter_sample_fields(value: &mut serde_json::Value, started: Instant) {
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
    crate::memory_startup::add_sample_fields(value, started);
}
