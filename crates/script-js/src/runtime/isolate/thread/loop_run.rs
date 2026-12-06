use super::*;

impl LoopState {
    /// The commands that drive the script's run: its ticks, session boundaries, pause and resume,
    /// frames and stop.
    pub(super) fn run_cmd(&mut self, cmd: RunCmd) -> Flow {
        match cmd {
            RunCmd::Tick {
                tick,
                generation,
                input_identity,
                evidence_sequence,
                mode,
            } => self.on_tick(TickSpec {
                n: tick,
                generation,
                input_identity,
                evidence_sequence,
                mode,
            }),
            RunCmd::RearmDiscardedWalk(token) => {
                crate::scene::walk_wait::rearm_discarded(token);
                Flow::Continue
            }
            RunCmd::AlignExecution(owner_execution) => {
                self.execution = Some(owner_execution);
                crate::machine::set_execution(self.execution);
                Flow::Continue
            }
            RunCmd::ResetSession {
                keep_work,
                generation,
                execution,
                undelivered_walks,
            } => {
                self.on_reset_session(keep_work, generation, execution, undelivered_walks);
                Flow::Continue
            }
            RunCmd::ClientFrame => {
                self.on_client_frame();
                Flow::Continue
            }
            RunCmd::ManualWalkTakeover(seq) => {
                crate::machine::on_manual_walk_takeover(seq);
                Flow::Continue
            }
            RunCmd::Pause => {
                self.on_pause();
                Flow::Continue
            }
            RunCmd::Resume => {
                self.on_resume();
                Flow::Continue
            }
            RunCmd::Stop { invoke_hook } => {
                crate::scene::event_signal::clear();
                teardown_once(
                    &mut self.runtime,
                    &self.out,
                    invoke_hook,
                    &self.teardown,
                    &self.proof,
                );
                Flow::Break
            }
        }
    }

    /// A session boundary: the connection's caches and held work are reset, a kept session holds
    /// the script for the relog, and the parked waits count again for the new connection.
    fn on_reset_session(
        &mut self,
        keep_work: bool,
        reset_generation: u64,
        execution: Option<api::identity::ExecutionId>,
        undelivered_walks: Vec<u64>,
    ) {
        self.execution = execution;
        if let Some(lease) = self.compat_journal.as_ref() {
            lease.set_generation(reset_generation);
            lease.revoke();
        }
        self.reset_caches(keep_work);
        crate::machine::set_execution(self.execution);
        self.reset_events();
        if keep_work {
            self.hold_for_relog(undelivered_walks);
        }
        self.drop_connection_rows();
        self.reset_paint();
        self.resend_parked_waits(reset_generation);
        // Every tick of the dropped connection has finished.
        let _ = self.out.send(ThreadMsg::SessionReset {
            generation: reset_generation,
        });
    }

    /// Resets the scene caches and the script's machines; a kept session leaves the machines alone.
    fn reset_caches(&mut self, keep_work: bool) {
        // The scene caches belong to the ended connection: the host
        // posts a keyframe for the next one.
        crate::compat::quest_journal::on_reset();
        crate::scene::observed::on_reset();
        crate::materialize::entity_pages::reset(&mut self.runtime);
        if let Err(e) = crate::materialize::chatbox_v8::reset_session(&mut self.runtime) {
            let _ = self.out.send(ThreadMsg::Log(format!("chatbox reset: {e}")));
        }
        crate::materialize::reach_query::on_reset();
        if keep_work {
            return;
        }
        crate::compat::cake_stall::on_reset();
        crate::scene::walk_wait::on_reset();
        crate::scene::inspect_wait::on_reset();
        crate::compat::death_recovery::on_reset();
        crate::machine::on_reset();
        script::hunt::fight::on_reset();
        script::hunt::lair::on_reset();
        script::hunt::leave::on_reset();
        script::hunt::key::on_reset();
        script::hunt::cell::on_reset();
        script::hunt::bank::on_reset();
        script::clue::on_reset();
        script::economy::duel::on_reset();
    }

    /// Clears the event signal and the staged native events. Held channel deliveries stay: the
    /// channel membership belongs to the script run, not to the connection.
    fn reset_events(&mut self) {
        crate::scene::event_signal::clear();
        self.event_producer.reset();
        if self.events_consumed {
            // The compat runner's queue is the only holder of unflushed events; a reconnect
            // must neither replay them nor leave the trim window full.
            let _ = crate::materialize::lineage_v8::eval::<()>(
                &mut self.runtime,
                "globalThis.__rs2b0t_pending_native_event_batch = null",
            );
        }
    }

    /// Frozen AutoRelogin pauses the whole script on disconnect and resumes it after relog: parked
    /// awaits, rows and clocks stay stopped until the new first tick, and the discarded walks rearm.
    fn hold_for_relog(&mut self, undelivered_walks: Vec<u64>) {
        self.session_held = true;
        crate::machine::on_session_hold(true);
        sync_work_freeze(&mut self.work_frozen, true);
        for token in undelivered_walks {
            crate::scene::walk_wait::rearm_discarded(token);
        }
    }

    /// Connection-scoped rows queued during the reset drain go, machine ops with them.
    fn drop_connection_rows(&mut self) {
        let _ = crate::materialize::lineage_v8::eval::<()>(
            &mut self.runtime,
            "globalThis.__rs2b0t_host.interact = []",
        );
        crate::machine::drop_ops();
        // RunManager.override lasts for the script run; re-publish its latest replacement in
        // the new generation, covering a callback whose old batch lost the reset race.
        crate::materialize::run_policy_v8::requeue_current();
    }

    fn reset_paint(&mut self) {
        clear_unconsumed_paint_click(&mut self.runtime);
        crate::materialize::paint_chrome::reset();
        crate::materialize::paint_jive::reset();
    }

    /// The host zeroed its parked-wait count at reset; the current generation's reset counts them
    /// again once, and later settles follow as facts.
    fn resend_parked_waits(&mut self, reset_generation: u64) {
        if self.parked_waits == 0
            || reset_generation
                != self
                    .work_generation
                    .load(std::sync::atomic::Ordering::Acquire)
        {
            return;
        }
        if self.execution.is_some() {
            self.send_parked_seat_rows(reset_generation);
        } else {
            let facts =
                vec![script::interact::InteractReq::WaitEnqueued; self.parked_waits as usize];
            let _ = self.out.send(ThreadMsg::Work(WorkMsg::Interact {
                bytes: self.ipc.encode_interact_batch(&facts),
                generation: reset_generation,
                observed_walk_outcome_seq: current_observed_walk_outcome_seq(),
            }));
        }
    }

    /// The parked waits as a seat batch of wait rows; rows past the gameplay cap are dropped.
    fn send_parked_seat_rows(&mut self, reset_generation: u64) {
        let wait_rows = self.parked_waits.min(MAX_SEAT_GAMEPLAY_ROWS as u32) as usize;
        let mut rows = Vec::with_capacity(wait_rows);
        for _ in 0..wait_rows {
            rows.push((
                script::interact::InteractReq::WaitEnqueued,
                crate::machine::CapturedLineage::default(),
            ));
        }
        let mut dropped = (self.parked_waits as usize).saturating_sub(wait_rows);
        match encode_seat_batch(&mut self.ipc, &rows, &mut dropped) {
            Ok(Some((bytes, machine_events))) => {
                let _ = self.out.send(ThreadMsg::Work(WorkMsg::SeatBatch {
                    bytes,
                    generation: reset_generation,
                    observed_walk_outcome_seq: current_observed_walk_outcome_seq(),
                    machine_events,
                }));
            }
            Ok(None) => {}
            Err(error) => {
                let _ = self
                    .out
                    .send(ThreadMsg::Log(format!("seat interact: {error}")));
            }
        }
        log_seat_interact_drops(&self.out, dropped);
    }

    fn on_client_frame(&mut self) {
        if self
            .frame_interest
            .load(std::sync::atomic::Ordering::Acquire)
            > 0
        {
            let generation = self
                .work_generation
                .load(std::sync::atomic::Ordering::Acquire);
            fire_frame_listeners(
                &mut self.runtime,
                &self.teardown,
                &self.out,
                &self.frame_interest,
                generation,
            );
        }
        let _ = self.frame_ack_tx.send(());
    }

    fn on_pause(&mut self) {
        let just_paused = !self.paused;
        self.paused = true;
        let _ = self.event_producer.set_paused(true);
        sync_work_freeze(&mut self.work_frozen, true);
        clear_unconsumed_paint_click(&mut self.runtime);
        if self.compat && just_paused {
            let generation = self
                .work_generation
                .load(std::sync::atomic::Ordering::Acquire);
            fire_compat_lifecycle_hook(
                &mut self.runtime,
                &self.teardown,
                &self.out,
                generation,
                "onPause",
                "__rs2b0t_compat_on_pause",
            );
        }
    }

    fn on_resume(&mut self) {
        let was_paused = self.paused;
        self.paused = false;
        let _ = self.event_producer.set_paused(false);
        sync_work_freeze(&mut self.work_frozen, self.session_held);
        if self.compat && was_paused {
            let generation = self
                .work_generation
                .load(std::sync::atomic::Ordering::Acquire);
            fire_compat_lifecycle_hook(
                &mut self.runtime,
                &self.teardown,
                &self.out,
                generation,
                "onResume",
                "__rs2b0t_compat_on_resume",
            );
        }
    }
}
