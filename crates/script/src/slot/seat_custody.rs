//! Seat arming, held ticks and compiled-owner admission.

use super::*;

impl SlotScript {
    /// A non-guardian held tick discards one-shot script effects, keeping the
    /// abort releases and the newest run policy (one row per reserved slot).
    pub fn seat_held_tick(&mut self) {
        let keep = self.seat_host_held || self.watchdog.holds_script_actions();
        let Some(seat) = self.seat.as_mut() else {
            return;
        };
        if seat.held() {
            return;
        }
        if keep {
            seat.held_tick_keeping_releases();
        } else {
            seat.held_tick();
        }
        let dropped = self.discard_held_script_effects(keep);
        if let Some(seat) = self.seat.as_mut() {
            seat.count_dropped(dropped);
        }
    }

    /// Drop the one-shot script effects of a held tick, keeping the abort
    /// releases when `keep` is set. Returns how many rows were dropped.
    fn discard_held_script_effects(&mut self, keep: bool) -> usize {
        let abort = |req: &crate::interact::InteractReq| keep && seat_reserved_row(req);
        let abort_action = |action: &crate::native::HostAction| {
            let crate::native::HostEffect::Interaction(req) = &action.effect else {
                return false;
            };
            abort(req)
        };
        let mut dropped = self.seat_native_delivery.len();
        self.seat_native_delivery.retain(abort_action);
        dropped -= self.seat_native_delivery.len();

        dropped += self.seat_interact_delivery.len() + self.compiled_interacts.len();
        self.seat_interact_delivery
            .retain(|queued| abort(&queued.req));
        let mut at = 0;
        let stamps = &mut self.compiled_interact_outcome_seqs;
        self.compiled_interacts.retain(|req| {
            let kept = abort(req);
            if kept {
                at += 1;
            } else {
                stamps.remove(at);
            }
            kept
        });
        dropped -= self.seat_interact_delivery.len() + self.compiled_interacts.len();
        if let Some(ledger) = self.native_runtime.ledger.as_mut() {
            dropped += ledger.outbox.len();
            ledger.outbox.retain(abort_action);
            dropped -= ledger.outbox.len();
        }
        dropped
    }

    pub(super) fn discard_seat_gameplay_delivery(&mut self) {
        let Some(seat) = &mut self.seat else {
            return;
        };
        let native_before = self.seat_native_delivery.len();
        self.seat_native_delivery.retain(|action| {
            let keep = match &action.effect {
                crate::native::HostEffect::Interaction(req) => {
                    seat_interact_class(req, None).0
                        != api::script_contract::EmissionClass::Gameplay
                }
                _ => false,
            };
            if !keep {
                let walk = match &action.effect {
                    crate::native::HostEffect::Walk(_) => native_walk_id(action.request_id.get()),
                    crate::native::HostEffect::Interaction(req) => seat_walk_id(req, None),
                    _ => None,
                };
                if let Some(id) = walk {
                    seat.discard_unarmed_walk(id);
                }
            }
            keep
        });
        let native_dropped = native_before - self.seat_native_delivery.len();

        let dropped = {
            let interact_before = self.seat_interact_delivery.len();
            self.seat_interact_delivery.retain(|queued| {
                let keep = seat_interact_class(&queued.req, None).0
                    != api::script_contract::EmissionClass::Gameplay;
                if !keep {
                    if let Some(id) = seat_walk_id(&queued.req, None) {
                        seat.discard_unarmed_walk(id);
                    }
                }
                keep
            });
            native_dropped + interact_before - self.seat_interact_delivery.len()
        };
        seat.count_dropped(dropped);
    }

    pub(super) fn arm_seat(&mut self, run: api::selected::RunKey) {
        self.seat_fence.arm(ExecutionId::first(run));
        let mut seat = GameplaySeat::new(run);
        seat.hold(self.guardian_held || self.seat_session_held);
        self.seat = Some(Box::new(seat));
        self.held_walk_terminals.clear();
        self.seat_compiled_owner = None;
        self.seat_delivery.clear();
        self.seat_native_delivery.clear();

        self.seat_interact_delivery.clear();

        self.held_aborts.clear();

        self.clear_held_policy();

        self.seat_lifecycle.clear();

        self.held_channel_refusals.clear();
    }

    /// Arm the real gameplay seat for an external conformance test.
    #[cfg(feature = "test-hooks")]
    pub fn arm_seat_for_test(&mut self, run: api::selected::RunKey) {
        self.arm_seat(run);
    }

    /// Borrow the real gameplay seat for conformance tests only.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn seat_for_test(&self) -> Option<&GameplaySeat<impl Sized>> {
        self.seat.as_deref()
    }

    /// Count real queued wait lifecycle rows after the seat batch has drained.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn watchdog_wait_inflight_for_test(&self) -> u32 {
        self.watchdog.wait_inflight()
    }

    /// Read the published runtime state after a test observes Stop completion.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn runtime_state_for_test(&self) -> RuntimeRunState {
        self.runtime_context.state()
    }

    /// Luau WaitEnqueued and WaitSettled seat rows drained by the host since
    /// slot creation. Other surface families and direct rows are not counted.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn surface_wait_drained_for_test(&self) -> (usize, usize) {
        self.surface_wait_drained_for_test
    }

    /// Install a slot-owned typed progress page for cross-crate borrowed
    /// completion tests without changing the production binding path.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn set_progress_page_for_test(&mut self, page: Option<crate::api_progress::ProgressPage>) {
        self.api
            .get_or_insert_with(Box::<api_seat::ApiSeat>::default)
            .progress_page = page;
    }

    /// Return the number of interactions waiting for host delivery.
    #[cfg(feature = "test-hooks")]
    pub fn seat_interact_delivery_len(&self) -> usize {
        self.seat_interact_delivery.len()
    }

    /// Read the real pending-log count for conformance tests only.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn pending_log_len_for_test(&self) -> usize {
        self.pending_logs.len()
    }

    pub(super) fn arm_compiled_seat(
        &mut self,
        run: api::selected::RunKey,
        card: crate::CompiledId,
    ) {
        if run.slot_key().is_none() {
            return;
        }
        self.arm_seat(run);
        self.admit_compiled_owner(run, card);
    }

    /// Admit a compiled run that waited for a hold to release: a held seat
    /// keeps its Start deferred until the first unheld frame.
    pub(super) fn admit_waiting_compiled_owner(&mut self) {
        if self.seat_compiled_owner.is_some() {
            return;
        }
        let Some(run) = self.compiled.as_ref() else {
            return;
        };
        let (key, card) = (run.run, run.config.card());
        self.admit_compiled_owner(key, card);
    }

    fn admit_compiled_owner(&mut self, run: api::selected::RunKey, card: crate::CompiledId) {
        if run.slot_key().is_none() {
            return;
        }
        if self.seat.as_ref().is_some_and(|seat| seat.held()) {
            // Held: the owner waits (see `admit_waiting_compiled_owner`).
            // No request id is minted for a Start the seat cannot take.
            return;
        }
        let kind = crate::registry::compiled_card(card).map(|card| card.native_kind);
        #[cfg(any(test, feature = "test-hooks"))]
        let kind = kind.or_else(|| {
            (card.0 == "test").then_some(crate::native::request::NativeKind::BankNearest)
        });
        let kind = kind.unwrap_or_else(|| panic!("unregistered compiled seat family: {}", card.0));
        let id = SEAT_REQUEST_IDS.mint().expect("host request id exhausted");
        let stamp = RequestStamp::new(id, None, None, ExecutionId::first(run))
            .expect("compiled run is bound");
        let admitted = self
            .seat
            .as_mut()
            .expect("armed native seat")
            .start(stamp, kind, false)
            .expect("new seat has a request credit");
        assert_eq!(admitted, Admission::Admitted);
        self.seat_compiled_owner = Some(id);
    }

    pub fn pair_world_changed(&self, host: &str, port: u16) {
        if let Some(pairs) = &self.quest_pairs {
            pairs.world_changed(host, port);
        }
    }
}
