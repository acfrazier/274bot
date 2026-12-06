use super::*;

mod q4_end;
mod q4_lifecycle;
mod start;

use q4_end::{check_one_listener_delivery, check_zero_listener_delivery};

/// The q4 progress marks that decide how many scripts a q4 cell expects to run.
#[derive(Clone, Copy)]
pub(super) struct Q4Progress {
    pub(super) pause_requested: bool,
    pub(super) pause_started: bool,
    pub(super) resume_requested: bool,
    pub(super) resume_counts: bool,
    pub(super) stop_counts: bool,
}

/// Whether `current` has not delivered past `baseline` for `name`.
fn no_delivery_since(
    baseline: &HashMap<String, FrameDeliveryObservation>,
    name: &str,
    current: &FrameDeliveryObservation,
) -> bool {
    baseline
        .get(name)
        .is_none_or(|after| current.delivered <= after.delivered)
}

/// Whether `current` for `name` did not deliver past `baseline`'s count.
fn delivered_no_later_than(
    current: &HashMap<String, FrameDeliveryObservation>,
    name: &str,
    baseline: &FrameDeliveryObservation,
) -> bool {
    current
        .get(name)
        .is_none_or(|now| now.delivered <= baseline.delivered)
}

/// Whether `name`'s delivered count changed from `baseline`.
fn delivery_changed_since(
    baseline: &HashMap<String, FrameDeliveryObservation>,
    name: &str,
    current: &FrameDeliveryObservation,
) -> bool {
    baseline
        .get(name)
        .is_none_or(|at| current.delivered != at.delivered)
}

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
        let Some(catalog) = catalog else {
            return self.start_without_catalog(play, name, card_bag);
        };
        self.start_with_catalog(play, name, catalog, card_bag, loadouts)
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
            Some(Q4FrameCell::Pause) => self.drive_q4_pause(play, now, observing),
            Some(Q4FrameCell::Stop) => self.drive_q4_stop(play, now, observing),
            Some(
                Q4FrameCell::ZeroListeners
                | Q4FrameCell::OneListener
                | Q4FrameCell::Removal
                | Q4FrameCell::BusyFullBankSampling,
            )
            | None => Ok(()),
        }
    }

    pub(super) fn q4_expected_active(&self) -> Option<usize> {
        Self::q4_expected_active_for(
            self.q4_frame_cell,
            self.config.n,
            Q4Progress {
                pause_requested: self.q4_pause_request_at.is_some(),
                pause_started: self.q4_pause_started_at.is_some(),
                resume_requested: self.q4_pause_resume_requested_at.is_some(),
                resume_counts: self.q4_resume_counts.is_some(),
                stop_counts: self.q4_stop_counts.is_some(),
            },
        )
    }

    pub(super) fn q4_expected_active_for(
        cell: Option<Q4FrameCell>,
        bot_count: usize,
        progress: Q4Progress,
    ) -> Option<usize> {
        let Q4Progress {
            pause_requested,
            pause_started,
            resume_requested,
            resume_counts,
            stop_counts,
        } = progress;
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
            Q4FrameCell::ZeroListeners => check_zero_listener_delivery(&observations),
            Q4FrameCell::OneListener | Q4FrameCell::BusyFullBankSampling => {
                check_one_listener_delivery(&observations)
            }
            Q4FrameCell::Removal => self.check_removal_end(play, &observations),
            Q4FrameCell::Pause => self.check_pause_end(play, &observations),
            Q4FrameCell::Stop => self.check_stop_end(play, &observations),
        }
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
