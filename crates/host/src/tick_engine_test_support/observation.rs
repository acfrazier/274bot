//! Tick-engine test-hook frame and chat observation: the measured
//! frame, chat watermark, skill XP and the openchat snapshot filter. Every
//! method takes the hook state lock once; the live packet observer delegates
//! here without rewriting bytes.

use super::{
    ChatObservation, DispatchMutation, FrameObservation, OrderedTransportController, PollKind,
    TickEngineTestHook, TickEngineTrace,
};
use api::snapshot::{GameSnapshot, WorldTile};
use client_adapter::client_types::LocalAnimationUpdate;
use client_adapter::Client;
use script::native::ScriptStatus;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy)]
pub(crate) struct BeforeFrameFlags {
    pub(crate) tick_edge: bool,
    pub(crate) suppressed_openchat: bool,
}

impl TickEngineTestHook {
    /// Install the byte-preserving live proxy controller for this case.
    pub fn set_transport_controller(&self, controller: Arc<dyn OrderedTransportController>) {
        self.state
            .lock()
            .expect("tick-engine hook poisoned")
            .transport = Some(controller);
    }

    /// Queue one test-only mutation for the next real ordered dispatch.
    pub fn queue_dispatch_mutation(&self, mutation: DispatchMutation) {
        self.state
            .lock()
            .expect("tick-engine hook poisoned")
            .pending_mutations
            .push_back(mutation);
    }

    /// Suppress the root of a real IF_OPENCHAT observation through `tick`.
    /// Chat lines and the underlying Client state remain untouched.
    pub fn suppress_openchat_through_tick(&self, tick: u32) {
        self.state
            .lock()
            .expect("tick-engine hook poisoned")
            .suppress_openchat_through_tick = Some(tick);
    }

    /// Return the most recent game tick observed by the live slot.
    pub fn observed_game_tick(&self) -> u32 {
        self.state
            .lock()
            .expect("tick-engine hook poisoned")
            .last_game_tick
    }
    /// Return the most recent host frame observed by the live slot.
    pub fn observed_host_frame(&self) -> u64 {
        self.state
            .lock()
            .expect("tick-engine hook poisoned")
            .next_host_frame
    }

    /// Copy the raw Client clock and animation from the last measured frame.
    pub fn observed_client_frame(&self) -> Option<(u32, Option<LocalAnimationUpdate>)> {
        self.state
            .lock()
            .expect("tick-engine hook poisoned")
            .trace
            .frames
            .last()
            .map(|frame| (frame.client_tick, frame.animation))
    }

    /// Return the last observed XP value, keeping it through the logout frame.
    pub fn observed_skill_xp(&self, skill: i32) -> Option<i32> {
        self.state
            .lock()
            .expect("tick-engine hook poisoned")
            .trace
            .frames
            .iter()
            .rev()
            .find_map(|frame| frame_skill_xp(frame, skill))
    }

    /// Start evidence capture after per-account setup. Existing chat sequences
    /// remain the watermark, so setup messages are never reported as proof.
    pub fn arm_measurement(&self, log_id: i32, inventory_ids: &[i32]) {
        let mut state = self.state.lock().expect("tick-engine hook poisoned");
        state.log_id = log_id;
        state.inventory_ids.clear();
        state.inventory_ids.extend_from_slice(inventory_ids);
        state.trace = TickEngineTrace::default();
        state.pending_frame = None;
        state.native_statuses.clear();
        state.measurement_armed = true;
    }

    /// Clone the current bounded evidence trace.
    pub fn trace(&self) -> TickEngineTrace {
        self.state
            .lock()
            .expect("tick-engine hook poisoned")
            .trace
            .clone()
    }

    /// Wait until a later host observation is recorded. The timeout is a
    /// hang guard only; assertions use the trace's game-tick budget.
    pub fn wait_for_frame(&self, after: u64, timeout: Duration) -> Option<u64> {
        let state = self.state.lock().ok()?;
        let (state, _) = self
            .changed
            .wait_timeout_while(state, timeout, |state| state.next_host_frame <= after)
            .ok()?;
        (state.next_host_frame > after).then_some(state.next_host_frame)
    }

    /// Filter one real chat-open root from the mutable slot snapshot. Called
    /// after snapshot publication and before the script's observation.
    pub(crate) fn before_snapshot_observe(
        &self,
        account: &str,
        snapshot: &mut GameSnapshot,
        game_tick: u32,
    ) -> bool {
        if account != self.account {
            return false;
        }
        let mut state = self.state.lock().expect("tick-engine hook poisoned");
        state.last_game_tick = game_tick;
        if snapshot.modals().chat != 8880 {
            return false;
        }
        let Some(through) = state.suppress_openchat_through_tick else {
            return false;
        };
        if game_tick > through {
            state.suppress_openchat_through_tick = None;
            return false;
        }
        snapshot.seed_chat_modal(-1, Vec::new());
        snapshot.seed_chat_options(Vec::new(), -1);
        true
    }

    /// Capture the exact native input before the script can dispatch on it.
    /// The completed frame is published only by `after_frame`.
    pub(crate) fn before_frame(
        &self,
        client: &Client,
        account: &str,
        snapshot: &GameSnapshot,
        game_tick: u32,
        flags: BeforeFrameFlags,
    ) {
        if account != self.account {
            return;
        }
        let mut state = self.state.lock().expect("tick-engine hook poisoned");
        let host_frame = state.next_host_frame.wrapping_add(1);
        let client_tick = snapshot.tick();
        state.last_game_tick = game_tick;
        if state.measurement_armed {
            let poll = if flags.tick_edge {
                PollKind::Edge
            } else {
                PollKind::Wake
            };
            let mut chat = snapshot
                .chat_lines()
                .iter()
                .filter(|line| line.sequence > state.last_chat_sequence)
                .map(|line| ChatObservation {
                    game_tick,
                    sequence: line.sequence,
                    text: line.text.clone(),
                    poll,
                })
                .collect::<Vec<_>>();
            chat.sort_by_key(|line| line.sequence);
            if let Some(latest) = chat.iter().map(|line| line.sequence).max() {
                state.last_chat_sequence = latest;
            }
            let inventory_counts = collect_inventory_counts(&state.inventory_ids, snapshot);
            let skill_xp = collect_skill_xp(snapshot);
            let player_tile = snapshot
                .tile()
                .map(|(x, z, level)| WorldTile { x, z, level });
            let log_count = snapshot.inv_count(state.log_id);
            let raw = client.as_raw();
            let modal_packets = raw.main_modal_packet_state();
            let chat_modal_root = snapshot.modals().chat;
            let actual_chat_modal_root = if flags.suppressed_openchat {
                8880
            } else {
                chat_modal_root
            };
            state.pending_frame = Some(FrameObservation {
                host_frame,
                game_tick,
                client_tick,
                tick_edge: flags.tick_edge,
                animation: raw.local_animation_update(),
                chat,
                inventory_counts,
                log_count,
                skill_xp,
                player_tile,
                chat_modal_root,
                actual_chat_modal_root,
                server_if_close_packets: modal_packets.close_packets,
                iface_generation: raw.gens.iface,
                main_modal_opened_observation: modal_packets.opened_observation,
                main_modal_closed_observation: modal_packets.closed_observation,
                suppressed_openchat: flags.suppressed_openchat,
            });
        } else if let Some(latest) = snapshot.chat_lines().iter().map(|line| line.sequence).max() {
            state.last_chat_sequence = state.last_chat_sequence.max(latest);
        }
    }

    /// Publish the frame and its exact post-observation native status, then
    /// advance the same transport boundary used by the original hook.
    pub(crate) fn after_frame(
        &self,
        account: &str,
        tick_edge: bool,
        status: Option<Arc<ScriptStatus>>,
    ) {
        if account != self.account {
            return;
        }
        let (controller, host_frame, game_tick) = {
            let mut state = self.state.lock().expect("tick-engine hook poisoned");
            state.next_host_frame = state.next_host_frame.wrapping_add(1);
            let host_frame = state.next_host_frame;
            let game_tick = state.last_game_tick;
            if let Some(frame) = state.pending_frame.take() {
                state.trace.frames.push(frame);
            }
            if state.measurement_armed {
                if let Some(status) = status {
                    state.native_statuses.push((host_frame, game_tick, status));
                }
            }
            (state.transport.clone(), host_frame, game_tick)
        };
        if let Some(controller) = controller {
            controller.observed_frame(game_tick, tick_edge, host_frame);
        }
        self.changed.notify_all();
    }

    /// Consume every host-observed native status without a second polling
    /// clock. Retain the buffer capacity for the next observation batch.
    pub fn drain_native_statuses(&self, mut record: impl FnMut(u64, u32, &ScriptStatus)) {
        let mut state = self.state.lock().expect("tick-engine hook poisoned");
        for (host_frame, game_tick, status) in state.native_statuses.drain(..) {
            record(host_frame, game_tick, &status);
        }
    }
}

/// The XP value recorded for `skill` on one observed frame, if present.
fn frame_skill_xp(frame: &FrameObservation, skill: i32) -> Option<i32> {
    frame
        .skill_xp
        .iter()
        .find_map(|(index, xp)| (*index == skill).then_some(*xp))
}

/// Inventory counts for the armed log IDs at this snapshot.
fn collect_inventory_counts(inventory_ids: &[i32], snapshot: &GameSnapshot) -> Vec<(i32, i32)> {
    inventory_ids
        .iter()
        .map(|id| (*id, snapshot.inv_count(*id)))
        .collect()
}

/// XP for every skill slot in the snapshot.
fn collect_skill_xp(snapshot: &GameSnapshot) -> Vec<(i32, i32)> {
    snapshot
        .stats()
        .iter()
        .map(|stat| (stat.index, stat.xp))
        .collect()
}
