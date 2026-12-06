use super::*;

impl LoopState {
    /// The host's inputs: a snapshot, channel deliveries, loadouts, recovery hints, the world type,
    /// the settings bag and the run context.
    pub(super) fn input_cmd(&mut self, cmd: InputCmd) -> Flow {
        match cmd {
            InputCmd::Snapshot(bytes) => self.on_snapshot(bytes),
            InputCmd::Channel(bytes) => self.on_channel(bytes),
            InputCmd::Loadouts(rows) => crate::materialize::loadout_v8::post(rows),
            InputCmd::RecoveryHints(hints) => crate::runtime::recovery_hints_v8::post(hints),
            InputCmd::WorldMembers(world) => crate::scene::selected_data::set_world_members(world),
            InputCmd::Settings(bag) => self.on_settings(&bag),
            InputCmd::RuntimeContext(context) => self.on_runtime_context(context),
        }
        Flow::Continue
    }

    /// Decodes the posted FlatBuffer once into the scene and the JS shim object; a malformed blob
    /// is logged, never fatal.
    fn on_snapshot(&mut self, bytes: SnapshotMessage) {
        match crate::wire::Snapshot::from_bytes(&bytes.bytes) {
            Ok(snap) => self.apply_snapshot(&snap),
            Err(e) => {
                let _ = self.out.send(ThreadMsg::Log(format!("snapshot: {e}")));
            }
        }
    }

    fn apply_snapshot(&mut self, snap: &crate::wire::Snapshot) {
        // A native terminal may share this snapshot with its family's final page;
        // make the page visible before the seat settles the promise.
        crate::scene::observed::apply(snap);
        if let Err(error) = crate::machine::on_snapshot(snap) {
            let _ = self.out.send(ThreadMsg::Log(format!("seat page: {error}")));
        }
        crate::materialize::reach_query::apply(snap);
        crate::scene::walk_wait::on_snapshot(snap);
        crate::scene::inspect_wait::on_snapshot(snap);
        self.ack_inspect();
        crate::compat::reach::on_snapshot(snap);
        if snap.has_hold() {
            self.host_hold = snap.hold();
            self.apply_hold();
        }
        if let Err(e) = materialize_snapshot(&mut self.runtime, snap, self.host_hold) {
            let _ = self.out.send(ThreadMsg::Log(format!("snapshot: {e}")));
            return;
        }
        if snap.has_chat_lines() {
            if let Err(e) = crate::materialize::chatbox_v8::ingest_posted(&mut self.runtime) {
                let _ = self
                    .out
                    .send(ThreadMsg::Log(format!("chatbox snapshot: {e}")));
            }
        }
        if self.events_consumed {
            let observed = self.event_producer.observe(snap);
            if let Some(diag) = observed.diagnostic {
                let _ = self.out.send(ThreadMsg::Log(diag));
            }
        }
    }

    /// Acknowledges a pending inspect wait: through the seat batch on a seat execution, else the
    /// interact batch.
    fn ack_inspect(&mut self) {
        let Some((seq, inspect_generation)) = crate::scene::inspect_wait::take_pending_ack() else {
            return;
        };
        let generation = self
            .work_generation
            .load(std::sync::atomic::Ordering::Acquire);
        let req = script::interact::InteractReq::InspectAck {
            seq,
            generation: inspect_generation,
        };
        if self.execution.is_some() {
            let rows = [(req, crate::machine::CapturedLineage::default())];
            let mut dropped = 0;
            match encode_seat_batch(&mut self.ipc, &rows, &mut dropped) {
                Ok(Some((bytes, machine_events))) => {
                    let _ = self.out.send(ThreadMsg::Work(WorkMsg::SeatBatch {
                        bytes,
                        generation,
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
        } else {
            let _ = self.out.send(ThreadMsg::Work(WorkMsg::Interact {
                bytes: self.ipc.encode_interact_batch(&[req]),
                generation,
                observed_walk_outcome_seq: current_observed_walk_outcome_seq(),
            }));
        }
    }

    /// Applies the snapshot's hold to every wait and walk that freezes under it.
    fn apply_hold(&self) {
        let hold = self.host_hold;
        crate::compat::periodic_bank::on_hold(hold);
        crate::compat::cake_stall::on_hold(hold);
        crate::scene::walk_wait::on_hold(hold);
        crate::scene::inspect_wait::on_hold(hold);
        crate::machine::on_hold(hold);
        script::hunt::fight::on_hold(hold);
        script::hunt::lair::on_hold(hold);
        script::hunt::leave::on_hold(hold);
        script::hunt::key::on_hold(hold);
        script::hunt::cell::on_hold(hold);
        script::hunt::bank::on_hold(hold);
        crate::compat::quest_journal::on_hold(hold);
        script::clue::on_hold(hold);
    }

    /// Queues the broker deliveries of one batch, in order, up to the queue's bound.
    fn on_channel(&mut self, bytes: Vec<u8>) {
        match crate::wire::decode_interact_batch(&bytes) {
            Ok(rows) => {
                for row in rows {
                    let event = match row {
                        script::interact::InteractReq::ChannelMessage {
                            channel_id,
                            sender,
                            data,
                            ..
                        } => match script::channel::decode(&data) {
                            Ok(data) => ChannelEvent::Message {
                                channel_id,
                                data,
                                sender,
                            },
                            Err(error) => {
                                let _ = self.out.send(ThreadMsg::Log(format!(
                                    "BroadcastChannel delivery: {error}"
                                )));
                                continue;
                            }
                        },
                        script::interact::InteractReq::ChannelStatus {
                            channel_id,
                            message,
                        } => ChannelEvent::Refused {
                            channel_id,
                            message,
                        },
                        _ => {
                            let _ = self.out.send(ThreadMsg::Log(
                                "BroadcastChannel delivery contained an outbound row".into(),
                            ));
                            continue;
                        }
                    };
                    if self.channel_events.len() == CHANNEL_EVENTS_MAX {
                        self.channel_events.pop_front();
                        let _ = self.out.send(ThreadMsg::Log(
                            "[rs2b0t] BroadcastChannel delivery queue overflow".into(),
                        ));
                    }
                    self.channel_events.push_back(event);
                }
            }
            Err(error) => {
                let _ = self.out.send(ThreadMsg::Log(format!(
                    "BroadcastChannel delivery batch: {error}"
                )));
            }
        }
    }

    fn on_settings(&mut self, bag: &serde_json::Map<String, serde_json::Value>) {
        if let Err(e) = materialize_settings_bag(&mut self.runtime, bag) {
            let _ = self.out.send(ThreadMsg::Log(format!("settings: {e}")));
        }
    }

    /// Binds the run's context to the lifecycle and activity bridges of this isolate.
    fn on_runtime_context(&mut self, context: Arc<script::surface::ScriptRuntimeContext>) {
        let bind = super::super::super::lifecycle_v8::bind_runtime_context(
            &mut self.runtime,
            std::sync::Arc::clone(&context),
        )
        .and_then(|()| {
            super::super::super::activity_v8::bind_runtime_context(&mut self.runtime, context)
        });
        if let Err(error) = bind {
            let _ = self.out.send(ThreadMsg::Log(format!(
                "runtime context bind failed: {error}"
            )));
        }
    }
}
