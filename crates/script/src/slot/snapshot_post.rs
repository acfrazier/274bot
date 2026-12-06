//! Snapshot posting, interaction waits and manual walk takeover.

use super::*;
use crate::surface::{InputDelivery, LentOutcome, PostedSnapshotFacts, SurfaceWake};

impl SlotScript {
    /// The host uses the same surface selector at every dispatch site.
    pub fn surface_input_delivery(&self) -> InputDelivery {
        self.surface
            .as_ref()
            .map_or(InputDelivery::Posted, |surface| surface.input_delivery())
    }

    /// Complete borrowed host facts with the slot's owned family and seat
    /// pages, then deliver while the local page arrays are still alive.
    fn with_native_page<T>(
        sources: SlotPageSources<'_>,
        native: &crate::native::snapshot_source::NativeFactsInput<'_>,
        deliver: impl FnOnce(crate::native::snapshot_source::NativeFactsInput<'_>) -> T,
    ) -> T {
        let SlotPageSources {
            seat,
            api,
            bank,
            shop,
            compiled,
            seat_compiled_owner,
        } = sources;
        // Reborrow the copied facts at this call's scope, which also owns
        // the seat detail and result arrays appended below.
        let mut native = crate::native::snapshot_source::NativeFactsInput { ..*native };
        Self::lend_api_pages(&mut native, api);
        let details = seat.map(|seat| seat_live_details(seat, api, compiled, seat_compiled_owner));
        let mut result_values = [crate::native::seat_rows::SeatResultValue {
            id: RequestId::isolate(1).expect("isolate namespace"),
            value: &[],
        }; api::script_contract::MAX_RESULTS];
        let mut result_values_len = bank.map_or(0, |bank| bank.result_values(&mut result_values));
        if let (Some(api), Some(seat)) = (api, seat) {
            result_values_len +=
                api.result_values(seat.results(), &mut result_values[result_values_len..]);
        }
        if let (Some(shop), Some(seat)) = (shop, seat) {
            result_values_len +=
                shop.result_values(seat.results(), &mut result_values[result_values_len..]);
        }
        if let (Some(seat), Some(details)) = (seat, details.as_ref()) {
            native.seat_page = Some(
                crate::native::seat_rows::SeatPageInput::new(
                    seat.live(),
                    seat.results(),
                    &details[..seat.live().len()],
                    seat.mirror_revokes_consumed(),
                )
                .expect("slot-owned seat page invariant")
                .with_result_values(&result_values[..result_values_len])
                .expect("slot-owned result value invariant"),
            );
        }
        deliver(native)
    }

    /// Lend the API seat's live pages to the native facts of one delivery.
    fn lend_api_pages<'a>(
        native: &mut crate::native::snapshot_source::NativeFactsInput<'a>,
        api: Option<&'a api_seat::ApiSeat>,
    ) {
        native.api_gather = api.and_then(|seat| seat.page.as_deref());
        native.api_gather_outcome = api.and_then(|seat| seat.terminal.as_ref());
        native.api_combat = api.and_then(|seat| seat.combat_page.as_deref());
        native.api_combat_outcome = api.and_then(|seat| seat.combat_terminal.as_ref());
        native.api_progress = api.and_then(|seat| seat.progress_page.as_ref());
    }

    /// Execute a borrowed wake with the prepared slot pages. The caller owns
    /// the one lifecycle gate and all ordinary seat work after this wake.
    pub(super) fn dispatch_lent(
        &mut self,
        wake: SurfaceWake,
        ctx: &mut ScriptCtx<'_>,
        input: &crate::native::snapshot_source::SnapshotInput<'_>,
        native: &crate::native::snapshot_source::NativeFactsInput<'_>,
    ) -> LentOutcome {
        self.sync_runtime_state();
        let Some(surface) = self.surface.as_mut() else {
            return LentOutcome::Refused;
        };
        if surface.input_delivery() != InputDelivery::Lent {
            return LentOutcome::Refused;
        }
        let identity = self.runtime_context.native_input().lock().identity();
        let sources = SlotPageSources {
            seat: self.seat.as_deref(),
            api: self.api.as_deref(),
            bank: self.bank.as_deref(),
            shop: self.shop.as_deref(),
            compiled: self.compiled.as_deref(),
            seat_compiled_owner: self.seat_compiled_owner,
        };
        let outcome = Self::with_native_page(sources, native, |native| {
            surface.dispatch_lent(wake, ctx.tick, identity, input, native)
        });
        if let LentOutcome::Failed(failure) = &outcome {
            self.stop_blocked(failure.clone(), ctx.tick);
        }
        outcome
    }

    /// Prepare native pages and post one typed snapshot delta.
    pub fn post_snapshot_delta(
        &mut self,
        input: &crate::native::snapshot_source::SnapshotInput<'_>,
        native: crate::native::snapshot_source::NativeFactsInput<'_>,
        force_banks: bool,
    ) -> bool {
        self.sync_runtime_state();
        let Some(surface) = self.surface.as_mut() else {
            return false;
        };
        let sources = SlotPageSources {
            seat: self.seat.as_deref(),
            api: self.api.as_deref(),
            bank: self.bank.as_deref(),
            shop: self.shop.as_deref(),
            compiled: self.compiled.as_deref(),
            seat_compiled_owner: self.seat_compiled_owner,
        };
        Self::with_native_page(sources, &native, |native| {
            surface.post_snapshot_delta(input, native, force_banks)
        })
    }

    /// Prepare native pages and post one typed snapshot wake.
    pub fn post_snapshot_wake(
        &mut self,
        input: &crate::native::snapshot_source::SnapshotInput<'_>,
        native: crate::native::snapshot_source::NativeFactsInput<'_>,
        force_banks: bool,
        preserve_inv: bool,
    ) -> bool {
        let Some(surface) = self.surface.as_mut() else {
            return false;
        };
        let sources = SlotPageSources {
            seat: self.seat.as_deref(),
            api: self.api.as_deref(),
            bank: self.bank.as_deref(),
            shop: self.shop.as_deref(),
            compiled: self.compiled.as_deref(),
            seat_compiled_owner: self.seat_compiled_owner,
        };
        Self::with_native_page(sources, &native, |native| {
            surface.post_snapshot_wake(input, native, force_banks, preserve_inv)
        })
    }

    /// Last accepted snapshot identities, used to detect host completions
    /// without retaining another per-slot generation table.
    pub fn posted_snapshot_facts(&self) -> Option<PostedSnapshotFacts> {
        self.surface
            .as_ref()
            .and_then(|surface| surface.posted_snapshot_facts())
    }

    /// The `NavWorld` identity the packed banks were posted against
    /// (`None` before the first post / after a Start). A world rebuild
    /// changes the identity, forcing the banks table onto the next post.
    pub fn last_world_id(&self) -> Option<usize> {
        self.last_world_id
    }

    /// Store the `NavWorld` identity the packed banks were just posted
    /// against.
    pub fn store_last_world_id(&mut self, id: Option<usize>) {
        self.last_world_id = id;
    }

    pub fn reach_pack_cache(&mut self) -> &mut api::query::ReachPackCache {
        &mut self.reach_cache
    }

    pub fn native_quiet_read(
        &mut self,
        now: std::time::Instant,
    ) -> Option<crate::native::QuietReadOwner> {
        self.native_runtime.ledger.as_mut()?.quiet_read(now)
    }

    /// Whether a native or compatibility journal currently owns the hidden
    /// paint lease. Both paths are wall-clock revalidated on every read. The
    /// native read hides the page for at most its 10 s paint cap from the
    /// begin, however long its hold lasts.
    pub fn journal_paint_hidden(&mut self, now: std::time::Instant) -> bool {
        if self
            .native_runtime
            .ledger
            .as_mut()
            .is_some_and(|ledger| ledger.quiet_paint_hidden(now))
        {
            return true;
        }
        {
            self.surface
                .as_ref()
                .is_some_and(|surface| surface.journal_paint_hidden(now))
        }
    }

    /// The script's own wait for its interaction result, read once per host
    /// frame. While `Some`, the host holds its auto-run press; the key changes
    /// per wait. Native leases end on Stop, replacement or a session boundary,
    /// and each wait carries its owner's own observed-tick deadline.
    pub fn script_interaction_wait(
        &mut self,
        now: std::time::Instant,
        tick: u64,
    ) -> Option<InteractionWait> {
        // Modal-wait lease numbers and request ids are separate sequences that
        // count up from one; the tag keeps their keys apart. Compatibility
        // journal keys have the top bit.
        const MODAL_WAIT_KEY_TAG: u64 = 1 << 62;
        const COMPAT_JOURNAL_KEY_TAG: u64 = 1 << 63;
        if let Some((lease, deadline_tick)) = self.native_runtime.modal_wait_tick(now, tick) {
            return Some(InteractionWait {
                key: lease.get() | MODAL_WAIT_KEY_TAG,
                deadline_tick,
            });
        }
        if let Some((quiet, deadline_tick)) = self.native_runtime.quiet_read_wait(now, tick) {
            return Some(InteractionWait {
                key: quiet.request_id.get(),
                deadline_tick,
            });
        }
        let journal = self.surface.as_ref()?.journal_wait(now)?;
        // The read's transaction identity: the token counts every begin of the
        // run and the generation every work reset, so the next read (even one
        // that begins before any free sample) has a new key.
        Some(InteractionWait {
            key: COMPAT_JOURNAL_KEY_TAG
                | (((journal.generation << 32) ^ journal.token) & !COMPAT_JOURNAL_KEY_TAG),
            deadline_tick: crate::native::WaitDeadline::self_ending_tick(
                journal.deadline,
                now,
                tick,
            ),
        })
    }

    /// Live walk ownership, not a retained destination or reconnect carry.
    pub fn live_walking_operation(&self) -> bool {
        if let Some(ledger) = self.native_runtime.ledger.as_ref() {
            if ledger
                .owner
                .as_ref()
                .is_some_and(|owner| owner.active_walk().is_some())
                && !ledger
                    .walk
                    .as_ref()
                    .is_some_and(|receipt| receipt.end == crate::native::WalkEnd::UserInput)
            {
                return true;
            }
        }

        if let Some(isolate) = &self.surface {
            return isolate.live_walking_operation();
        }
        false
    }
    /// A live native ledger owner, including work that acts in place.
    pub fn live_native_owner(&self) -> bool {
        self.native_runtime
            .ledger
            .as_ref()
            .and_then(|ledger| ledger.owner.as_ref())
            .is_some_and(|owner| owner.live())
    }

    /// Live work a manual movement takes over: a walking operation, a live
    /// native ledger owner, or a Gather or Combat API session.
    pub fn manual_input_owner(&self) -> bool {
        if self.api_session_takes_manual_input() {
            return true;
        }
        self.live_walking_operation() || self.live_native_owner()
    }

    pub fn note_manual_walk_takeover(&mut self, intent_seq: u64, tick: u64) {
        // A deliberate takeover is gameplay progress, even if the human
        // clicked an unwalkable tile and no player-info movement follows.
        self.watchdog.stamp_gameplay(Instant::now());

        if let Some(isolate) = &self.surface {
            isolate.note_manual_walk_takeover(intent_seq);
        }

        self.api_user_input();
        let Some(ledger) = self.native_runtime.ledger.as_mut() else {
            return;
        };
        // A queued native walk has not reached NavBot yet; settle the same
        // owned request directly and leave its owner live to consume UserInput.
        if let Some(action) = ledger.outbox.iter().find(|action| {
            action.live() && matches!(action.effect, crate::native::HostEffect::Walk(_))
        }) {
            let request_id = action.request_id.get();
            ledger.walk = Some(crate::native::WalkReceipt {
                goal: None,
                request_id,
                evidence: api::quest_progress::EvidenceStamp {
                    run: action.run(),
                    tick,
                    sequence: tick,
                },
                end: crate::native::WalkEnd::UserInput,
                blocked: None,
                detail: None,
                refusal: None,
                assessment: None,
                prereq_allow: Default::default(),
            });
            ledger
                .outbox
                .retain(|action| action.request_id.get() != request_id);
        }
    }

    /// Only observations update the walk stamp and its cancel reason. A
    /// matching physical terminal retires its seat walk-release slot once;
    /// guardian hold defers that edge.
    pub fn observe_walk_outcome(
        &mut self,
        seq: u64,
        cancel_reason: crate::native::WalkCancelReason,
        terminal: Option<SeatWalkTerminal>,
    ) -> bool {
        let changed = self.native_runtime.observed_walk_outcome.seq() != seq;
        self.native_runtime.observed_walk_outcome =
            crate::native::ledger::ObservedWalkOutcome::new(seq, cancel_reason);
        if changed {
            let id = match terminal {
                Some(SeatWalkTerminal::Native(raw)) => native_walk_id(raw.get()),
                Some(SeatWalkTerminal::Load(id)) => Some(id),
                None => None,
            };
            if let Some(id) = id {
                if self.guardian_held {
                    if !self.held_walk_terminals.contains(&id)
                        && self.held_walk_terminals.len() < api::script_contract::MAX_WALK_RELEASES
                    {
                        self.held_walk_terminals.push(id);
                    }
                } else if let Some(seat) = &mut self.seat {
                    seat.walk_terminal(id);
                }
            }
        }
        changed
    }
}
