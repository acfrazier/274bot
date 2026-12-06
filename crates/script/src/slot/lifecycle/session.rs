//! Connection boundaries: an operator reset re-keys session state, while an
//! unexpected drop holds a Load script's work whole for the next session.

use super::*;

/// The walks a reconnect boundary discards: undelivered seat walks plus
/// queued deliveries, deduplicated and capped at the release limit.
fn discarded_walk_ids(
    seat: Option<&GameplaySeat<SeatEffect>>,
    seat_interact_delivery: &[crate::interact::QueuedInteract],
) -> Vec<u64> {
    let seat_walks = seat
        .into_iter()
        .flat_map(|seat| seat.undelivered_walk_ids());
    let delivered_walks = seat_interact_delivery
        .iter()
        .filter_map(|queued| seat_walk_id(&queued.req, None));
    let mut ids = Vec::with_capacity(api::script_contract::MAX_WALK_RELEASES);
    for id in seat_walks.chain(delivered_walks) {
        let id = id.get();
        if ids.len() == api::script_contract::MAX_WALK_RELEASES {
            break;
        }
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// How the surface carries its session work across the boundary.
enum SessionWorkMode {
    /// A held reconnect keeps the run and re-arms the discarded walks.
    Reconnect,
    /// A reset ends the run.
    Reset,
}

/// Carry the surface's session work across the boundary: a held reconnect
/// re-arms the host's discarded walks; a reset does not. `carried_error`
/// keeps a prior tick error across the boundary.
fn carry_surface_session_work(
    isolate: &mut Box<dyn SurfaceRun>,
    mode: SessionWorkMode,
    execution: ExecutionId,
    discarded_walks: &[u64],
    carried_error: bool,
) -> Option<u64> {
    let generation = match mode {
        SessionWorkMode::Reconnect => isolate.reconnect_session_work(Some(execution)),
        SessionWorkMode::Reset => isolate.reset_session_work(Some(execution)),
    };
    if matches!(mode, SessionWorkMode::Reconnect) {
        for token in discarded_walks {
            isolate.rearm_host_discarded_walk(*token);
        }
    }
    carried_error.then_some(generation)
}

impl SlotScript {
    /// Reset the session for an operator boundary or an unexpected drop.
    /// Returns whether the host should re-arm the script walk.
    pub(super) fn session_boundary(&mut self, reconnect: bool) -> bool {
        self.revoke_session_owners();

        let discarded_walks = if reconnect {
            discarded_walk_ids(self.seat.as_deref(), &self.seat_interact_delivery)
        } else {
            Vec::new()
        };
        // The same run continues in a new session: evidence, owners and
        // receipts stamped before the boundary cannot meet a fence after it.
        if let Some(run) = self.compiled.as_mut() {
            run.rekey_session(self.work_epoch);
        }
        self.rekey_seat_for_session(reconnect);
        if reconnect {
            self.discard_seat_gameplay_delivery();
        } else {
            self.seat_delivery.clear();
            self.seat_native_delivery.clear();
            self.seat_interact_delivery.clear();
            self.held_aborts.clear();
            self.clear_held_policy();
        }
        self.seat_lifecycle.clear();
        self.held_channel_refusals.clear();
        self.seat_fence.revoke();
        self.api_session_boundary(reconnect);
        self.bank_session_boundary(reconnect);
        self.update_bank_preferences(Default::default());
        self.shop_session_boundary(reconnect);
        if !self.surface_active() {
            // As with Stop, registered hooks run on the pump thread.
            // A connection boundary aborts live work but retains session
            // state. It does not request a whole-card instance reset.
            self.card_abort_owed = true;
        }
        self.finish_session_boundary(reconnect, &discarded_walks)
    }

    /// Revoke the session's native owners and end the client gate.
    fn revoke_session_owners(&mut self) {
        self.guardian_revoke(FightCancel::SessionEnded);
        self.native_runtime.revoke();
        self.evidence_wait_run = None;
        self.native_runtime
            .observe_eligibility(Instant::now(), false);
        self.manual_route_run = None;
        self.manual_route_bank_fetch = None;
        self.on_is_up(false);
    }

    /// Re-key or reset the gameplay seat at the boundary.
    fn rekey_seat_for_session(&mut self, reconnect: bool) {
        if let Some(seat) = &mut self.seat {
            if reconnect {
                seat.reconnect(self.work_epoch);
            } else {
                let mut run = seat.run();
                run.session = self.work_epoch;
                seat.reset(run);
                self.seat_compiled_owner = None;
            }
        }
    }

    /// Carry the surface's session work across the boundary and reset the
    /// world caches, then report whether the host re-arms the script walk.
    fn finish_session_boundary(&mut self, reconnect: bool, discarded_walks: &[u64]) -> bool {
        let execution = ExecutionId::first(api::selected::RunKey {
            slot: self.incarnation,
            run: self.runtime_generation,
            session: self.work_epoch,
        });
        let carried_error = self.active_tick_error_generation.is_some();
        let held = reconnect && self.surface.is_some();
        if let Some(isolate) = &mut self.surface {
            let mode = if held {
                SessionWorkMode::Reconnect
            } else {
                SessionWorkMode::Reset
            };
            self.active_tick_error_generation = carry_surface_session_work(
                isolate,
                mode,
                execution,
                discarded_walks,
                carried_error,
            );
        } else {
            self.active_tick_error_generation = None;
        }
        self.last_world_id = None;
        self.reach_cache.clear();

        let abort = self.watchdog.abort_owned_recovery();
        let _ = self.watchdog.on_session_reset(Instant::now());
        held && abort != WatchdogAction::AbortWalk
    }
}
