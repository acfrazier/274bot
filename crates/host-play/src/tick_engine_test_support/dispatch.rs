//! Tick-engine test-hook dispatch gating: the real ordered-dispatch
//! lifecycle, its one queued snapshot/transport mutation, packet accounting
//! and the RAII request fence. Bytes are never decoded or rewritten.

use super::{
    ActiveDispatch, DispatchGuard, DispatchMutation, DispatchObservation, DispatchSnapshot,
    OrderedTransportController, TickEngineTestHook, TransportMutation, WireObservation,
};
use api::interact::server_ordered::{ServerOrderedDispatch, ServerOrderedRequest};
use api::snapshot::{GameSnapshot, WorldTile};
use script::native::HostAuthority;
use script::surface::{ServerOrderedEnvelope, ServerOrderedPayload};
use std::sync::Arc;

impl TickEngineTestHook {
    /// Begin a real ordered dispatch and apply its one queued mutation, if any.
    pub(crate) fn begin_dispatch<'a>(
        self: &Arc<Self>,
        snapshot: Option<&'a mut GameSnapshot>,
        game_tick: u32,
        authority: &HostAuthority,
        envelope: &ServerOrderedEnvelope,
    ) -> DispatchGuard<'a> {
        let request_id = authority.request_id().get();
        let request_debug = match envelope.payload() {
            script::surface::ServerOrderedPayload::Content(request) => Some(format!("{request:?}")),
            script::surface::ServerOrderedPayload::Advanced(_) => None,
        };
        let mutation = self.take_queued_mutation(envelope, game_tick);
        let (remove_loc, cancel_after, transport) = queued_mutation_effects(mutation);
        let snapshot = DispatchSnapshot::begin(snapshot, remove_loc);
        let (controller, host_frame, active_transport) =
            self.resolve_active_transport(envelope, transport, request_id, authority, cancel_after);
        if let (Some(controller), Some(mode)) = (controller, active_transport) {
            controller.begin_dispatch(request_id, mode, game_tick, host_frame);
        }
        DispatchGuard {
            hook: Arc::clone(self),
            request_id,
            snapshot,
            request_debug,
        }
    }

    /// Record the exact receipt produced by the real API planner/driver.
    pub(crate) fn record_dispatch(
        &self,
        receipt: ServerOrderedDispatch,
        game_tick: u64,
        request_debug: Option<&str>,
        mutation_applied: bool,
    ) {
        let mut state = self.state.lock().expect("tick-engine hook poisoned");
        state.trace.dispatches.push(DispatchObservation {
            game_tick,
            receipt,
            request_debug: request_debug.map(str::to_owned),
            mutation_applied,
        });
    }

    fn packet_committed(&self, opcode: u8, encoded_length: usize) {
        let (controller, packet, revoke) = {
            let mut state = self.state.lock().expect("tick-engine hook poisoned");
            let host_frame = state.next_host_frame;
            let game_tick = state.last_game_tick;
            let mut packet = None;
            let revoke = if let Some(active) = state.active_dispatch.as_mut() {
                active.packets = active.packets.saturating_add(1);
                let packet_index = active.packets;
                packet = Some((active.request_id, packet_index, active.transport.is_some()));
                if active.cancel_after == Some(packet_index) {
                    active.cancel_after = None;
                    Some(active.authority.clone())
                } else {
                    None
                }
            } else {
                None
            };
            if state.measurement_armed {
                state.trace.wire.push(WireObservation {
                    host_frame,
                    game_tick,
                    request_id: packet.map(|(request_id, _, _)| request_id),
                    opcode,
                    encoded_length,
                });
            }
            (state.transport.clone(), packet, revoke)
        };
        if let (Some(controller), Some((request_id, packet_index, true))) = (controller, packet) {
            controller.packet_committed(request_id, packet_index, opcode, encoded_length);
        }
        if let Some(authority) = revoke {
            authority.cancel_request_for_test();
        }
    }

    fn end_dispatch(&self, request_id: u64) {
        let (controller, ended, host_frame) = {
            let mut state = self.state.lock().expect("tick-engine hook poisoned");
            let host_frame = state.next_host_frame;
            let active = state
                .active_dispatch
                .as_ref()
                .filter(|active| active.request_id == request_id);
            let end_transport = active.is_some_and(|active| active.transport.is_some());
            if active.is_some() {
                state.active_dispatch = None;
            }
            (state.transport.clone(), end_transport, host_frame)
        };
        if ended {
            if let Some(controller) = controller {
                controller.end_dispatch(request_id, host_frame);
            }
        }
    }

    /// Pop the next queued dispatch mutation, holding a knife-arm mutation
    /// until the knife-arm dispatch actually arrives.
    fn take_queued_mutation(
        &self,
        envelope: &ServerOrderedEnvelope,
        game_tick: u32,
    ) -> Option<DispatchMutation> {
        let is_knife_arm = matches!(
            envelope.payload(),
            script::surface::ServerOrderedPayload::Content(ServerOrderedRequest::KnifeArm { .. })
        );
        let mut state = self.state.lock().expect("tick-engine hook poisoned");
        state.last_game_tick = game_tick;
        let hold_next_knife_arm = matches!(
            state.pending_mutations.front(),
            Some(DispatchMutation::HoldNextKnifeArm)
        );
        if hold_next_knife_arm && !is_knife_arm {
            None
        } else {
            state.pending_mutations.pop_front()
        }
    }

    /// Register the active dispatch for a content request and resolve the
    /// transport mutation this dispatch arms on the current controller.
    fn resolve_active_transport(
        &self,
        envelope: &ServerOrderedEnvelope,
        transport: Option<TransportMutation>,
        request_id: u32,
        authority: &HostAuthority,
        cancel_after: Option<usize>,
    ) -> (
        Option<Arc<dyn OrderedTransportController>>,
        u32,
        Option<TransportMutation>,
    ) {
        let is_knife_arm = matches!(
            envelope.payload(),
            script::surface::ServerOrderedPayload::Content(ServerOrderedRequest::KnifeArm { .. })
        );
        let content_request = matches!(
            envelope.payload(),
            script::surface::ServerOrderedPayload::Content(_)
        );
        let mut state = self.state.lock().expect("tick-engine hook poisoned");
        let host_frame = state.next_host_frame;
        let controller = state.transport.clone();
        let active_transport = if content_request {
            controller.as_ref().and(match transport {
                Some(TransportMutation::JoinActiveGate) if !is_knife_arm => None,
                Some(mutation) => Some(mutation),
                None if is_knife_arm => Some(TransportMutation::JoinActiveGate),
                None => None,
            })
        } else {
            None
        };
        if content_request {
            state.active_dispatch = Some(ActiveDispatch {
                request_id,
                authority: authority.clone(),
                packets: 0,
                cancel_after,
                transport: active_transport,
            });
        }
        (controller, host_frame, active_transport)
    }
}

/// The snapshot, packet and transport effects of one queued dispatch mutation.
fn queued_mutation_effects(
    mutation: Option<DispatchMutation>,
) -> (
    Option<(i32, WorldTile)>,
    Option<usize>,
    Option<TransportMutation>,
) {
    let mut remove_loc = None;
    let mut cancel_after = None;
    let mut transport = None;
    match mutation {
        Some(DispatchMutation::RemoveLoc { id, tile }) => {
            remove_loc = Some((id, tile));
        }
        Some(DispatchMutation::CancelAfterPackets(count)) => {
            cancel_after = Some(count);
        }
        Some(DispatchMutation::Transport(mode)) => {
            transport = Some(mode);
        }
        Some(DispatchMutation::HoldNextKnifeArm) => {
            transport = Some(TransportMutation::HoldThroughNextEdge);
        }
        None => {}
    }
    (remove_loc, cancel_after, transport)
}
