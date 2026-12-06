//! Native seat-row capture and native walk/approach/bank completions.

use super::*;

/// The seat emission class and release handle of one native host action.
fn native_emission_class(
    action: &crate::native::HostAction,
    owner: Option<RequestId>,
) -> (
    api::script_contract::EmissionClass,
    Option<api::script_contract::Release>,
) {
    match &action.effect {
        crate::native::HostEffect::Interaction(crate::interact::InteractReq::AbortWalk {
            request_id,
        }) => (
            api::script_contract::EmissionClass::Release,
            native_walk_id(*request_id)
                .or(owner)
                .map(api::script_contract::Release::AbortWalk),
        ),
        crate::native::HostEffect::Interaction(req) => seat_interact_class(req, owner),
        crate::native::HostEffect::Walk(_)
        | crate::native::HostEffect::BankPick(_)
        | crate::native::HostEffect::ServicePick(_)
        | crate::native::HostEffect::AssessWalk(_)
        | crate::native::HostEffect::ServerOrdered(_) => {
            (api::script_contract::EmissionClass::Gameplay, None)
        }
    }
}

impl SlotScript {
    pub(super) fn capture_native_seat_rows(&mut self) {
        let Some(seat) = self.seat.as_mut() else {
            return;
        };
        let active_native_walk = self
            .native_runtime
            .ledger
            .as_ref()
            .and_then(|ledger| ledger.owner.as_ref())
            .and_then(|owner| owner.active_walk())
            .and_then(|request| native_walk_id(request.get()));
        seat.retire_inactive_native_walks(active_native_walk);

        let bank_owner = self.bank.as_ref().and_then(|bank| bank.action_owner);
        let owner = bank_owner
            .or(self.seat_compiled_owner)
            .or_else(|| seat.session());
        let source = owner.map_or(EmissionSource::Root, EmissionSource::Owner);
        let Some(ledger) = self.native_runtime.ledger.as_mut() else {
            return;
        };
        for action in ledger.outbox.drain(..) {
            if !action.live() {
                seat.count_dropped(1);
                continue;
            }
            let walk = match &action.effect {
                crate::native::HostEffect::Walk(_) => native_walk_id(action.request_id.get()),
                crate::native::HostEffect::Interaction(req) => seat_walk_id(req, owner),
                _ => None,
            };
            if matches!(&action.effect, crate::native::HostEffect::Walk(_)) && walk.is_none() {
                seat.count_dropped(1);
                continue;
            }
            let (class, release) = native_emission_class(&action, owner);
            let effect = SeatEffect::Native(action);
            let result = match walk {
                Some(id) => seat.push_walk(effect, source, id),
                None => seat.push(effect, class, source, release),
            };
            if let Err(error) = result {
                self.pending_logs
                    .push(format!("seat native emission refused: {error:?}"));
            }
        }
    }

    pub(super) fn capture_compiled_seat_interacts(&mut self) {
        let Some(seat) = self.seat.as_mut() else {
            return;
        };
        let owner = self.seat_compiled_owner.or_else(|| seat.session());
        let source = owner.map_or(EmissionSource::Root, EmissionSource::Owner);
        let reqs = &mut self.compiled_interacts;
        let stamps = &mut self.compiled_interact_outcome_seqs;
        debug_assert_eq!(reqs.len(), stamps.len());
        for (req, observed_walk_outcome_seq) in reqs.drain(..).zip(stamps.drain(..)) {
            if matches!(&req, crate::interact::InteractReq::NoteProgress) {
                self.pending_logs
                    .push("seat compiled interaction refused: NoteProgress is host-owned".into());
                continue;
            }
            let (class, release) = seat_interact_class(&req, owner);
            let walk = seat_walk_id(&req, owner);
            let reserved_policy =
                matches!(req, crate::interact::InteractReq::RunPolicyOverride { .. });
            let effect = SeatEffect::Interact(crate::interact::QueuedInteract {
                req,
                observed_walk_outcome_seq,
            });
            let result = match walk {
                Some(id) if class == api::script_contract::EmissionClass::Gameplay => {
                    seat.push_walk(effect, source, id)
                }
                _ if reserved_policy => seat.push_policy(effect, source),
                _ => seat.push(effect, class, source, release),
            };
            if let Err(error) = result {
                self.pending_logs
                    .push(format!("seat compiled interaction refused: {error:?}"));
            }
        }
    }

    pub(super) fn dispatch_seat_rows(&mut self) {
        let Some(seat) = self.seat.as_mut() else {
            return;
        };
        seat.take();
        seat.dispatch_into(&mut self.seat_delivery);
        let mut delivery = std::mem::take(&mut self.seat_delivery);
        for row in delivery.drain(..) {
            match row {
                SeatEffect::Native(action) => self.seat_native_delivery.push_back(action),

                SeatEffect::Interact(interact)
                    if matches!(
                        &interact.req,
                        crate::interact::InteractReq::NoteProgress
                            | crate::interact::InteractReq::LoopSettled
                            | crate::interact::InteractReq::WaitEnqueued
                            | crate::interact::InteractReq::WaitSettled
                            | crate::interact::InteractReq::RecoveryAnchor { .. }
                            | crate::interact::InteractReq::RecoveryAnchorNone
                    ) =>
                {
                    self.seat_lifecycle.push(interact.req);
                }

                SeatEffect::Interact(interact) => self.seat_interact_delivery.push(interact),
            }
        }
        if self.seat_delivery.is_empty() {
            self.seat_delivery = delivery;
        }
    }

    /// A row captured before ordinary Done retains its immutable lease until
    /// the host's final dispatch fence for this frame. Error/Stop never use
    /// this path; they revoke the owner and clear the seat.
    pub fn completed_seat_dispatch_open(&self) -> bool {
        self.state == RunState::Idle
            && !self.want_run
            && self.lifecycle_receipt.as_ref().is_some_and(|receipt| {
                receipt.runtime_generation == self.runtime_generation
                    && receipt.state == ScriptTerminalState::Completed
            })
            && self
                .native_runtime
                .ledger
                .as_ref()
                .and_then(|ledger| ledger.owner.as_ref())
                .is_some_and(|owner| owner.live())
    }

    /// Queued native work the host may dispatch now. Work queued before a
    /// watchdog recovery hold waits for it to end; Blocked revoked its work.
    pub fn has_native_actions(&self) -> bool {
        if let Some(seat) = &self.seat {
            let completed = self.completed_seat_dispatch_open();
            return completed
                || (self.dispatch_open()
                    && (!self.seat_native_delivery.is_empty() || seat.has_rows()));
        }
        let live_outbox = match self.native_runtime.ledger.as_ref() {
            Some(ledger) => ledger.outbox.iter().any(|action| action.live()),
            None => false,
        };
        live_outbox && self.dispatch_open()
    }

    /// The host calls this only while holding the slot's final dispatch fence.
    /// Keep the bounded outbox's allocation for the next observed tick. A
    /// returned action leaves the slot's custody: the host dispatches it in
    /// this pass, so it is not dropped unsent.
    pub fn take_native_action(&mut self) -> Option<crate::native::HostAction> {
        if !self.dispatch_open() && !self.completed_seat_dispatch_open() {
            return None;
        }
        if self.seat.is_some() {
            let completed = self.completed_seat_dispatch_open();
            self.dispatch_seat_rows();
            while let Some(mut action) = self.seat_native_delivery.pop_front() {
                if action.live() {
                    action.release_custody();
                    return Some(action);
                }
                if let Some(seat) = &mut self.seat {
                    seat.count_dropped(1);
                }
            }
            if completed {
                self.native_runtime.revoke();
            }
            return None;
        }
        let ledger = self.native_runtime.ledger.as_mut()?;
        while !ledger.outbox.is_empty() {
            let mut action = ledger.outbox.remove(0);
            if action.live() {
                action.release_custody();
                return Some(action);
            }
        }
        None
    }

    /// Capture the effective grants before dispatching this native walk.
    pub fn capture_native_walk_prereq_allow(
        &mut self,
        authority: &crate::native::HostAuthority,
        allow: crate::native::PrereqAllow,
    ) -> bool {
        self.ledger_of(authority.run())
            .is_some_and(|ledger| ledger.capture_walk_prereq_allow(authority, allow))
    }

    /// Record the route follower's progress for this native walk: it started
    /// an enforced clock of at most `clock` observed ticks on host `tick`.
    pub fn post_native_walk_progress(
        &mut self,
        authority: &crate::native::HostAuthority,
        clock: u32,
        tick: u64,
    ) -> bool {
        let baseline = self.native_runtime.eligible_ticks.count_through(tick);
        self.ledger_of(authority.run())
            .is_some_and(|ledger| ledger.post_walk_progress(authority, baseline, clock))
    }

    pub fn complete_native_walk(
        &mut self,
        authority: &crate::native::HostAuthority,
        mut receipt: crate::native::WalkReceipt,
    ) {
        if !authority.live()
            || authority.request_id().get() != receipt.request_id
            || authority.run() != receipt.evidence.run
        {
            return;
        }
        let child = self.guardian_owns(authority.run());
        let Some(ledger) = self.ledger_of(authority.run()) else {
            return;
        };
        if ledger.owner.as_ref().is_some_and(|owner| {
            owner.run == authority.run() && owner.id == authority.action_id() && owner.live()
        }) {
            let request_id = receipt.request_id;
            if let Some((_, allow)) = ledger
                .walk_prereq_allow
                .filter(|(request, _)| request.get() == request_id)
            {
                receipt.prereq_allow = Some(allow);
            }
            ledger.walk = Some(receipt);
            // The native ledger uses a separate seat id from a Load walk
            // with the same request number. Its accepted terminal is the
            // authority for freeing that reservation, even when the host has
            // already armed a newer route.
            if let Some(id) = native_walk_id(request_id).filter(|_| !child) {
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
    }

    /// Publish a non-terminal walk warning to the same run/action/request
    /// fence as a terminal receipt, without clearing that request's authority.
    pub fn notify_native_walk(
        &mut self,
        authority: &crate::native::HostAuthority,
        event: crate::native::WalkEvent,
    ) {
        if !authority.live()
            || authority.request_id().get() != event.request_id
            || authority.run() != event.evidence.run
        {
            return;
        }
        let Some(ledger) = self.ledger_of(authority.run()) else {
            return;
        };
        if ledger.owner.as_ref().is_some_and(|owner| {
            owner.run == authority.run() && owner.id == authority.action_id() && owner.live()
        }) {
            ledger.walk_events.push(event);
        }
    }

    pub fn complete_native_interaction(
        &mut self,
        authority: &crate::native::HostAuthority,
        receipt: crate::native::InteractionReceipt,
    ) {
        if let Some(ledger) = self.ledger_of(authority.run()) {
            ledger.complete_interaction(authority, receipt);
        }
    }

    /// Arm the stall watch of an accepted operation that must approach its
    /// target (`api::interact::ApproachWatch`).
    pub fn arm_native_approach(
        &mut self,
        authority: &crate::native::HostAuthority,
        watch: api::interact::ApproachWatch,
    ) {
        if let Some(ledger) = self.ledger_of(authority.run()) {
            ledger.arm_approach(authority, watch);
        }
    }

    /// Record the typed end of an interaction's approach.
    pub fn complete_native_approach(
        &mut self,
        authority: &crate::native::HostAuthority,
        end: crate::native::ApproachEnd,
        evidence: api::quest_progress::EvidenceStamp,
    ) {
        if let Some(ledger) = self.ledger_of(authority.run()) {
            ledger.complete_approach(authority, end, evidence);
        }
    }

    /// Whether an approach watch is armed on the foreground or Guardian
    /// ledger. The host observes it each pass, not only when rows are queued:
    /// a watch exists to see the silent wait after the click was sent.
    pub fn has_approach_watch(&mut self) -> bool {
        let main = self
            .native_runtime
            .ledger
            .as_ref()
            .is_some_and(|ledger| ledger.has_approach_watch());
        main || match self.guardian.as_mut() {
            Some(child) => {
                let run = child.run();
                child
                    .ledger_for(run)
                    .and_then(|ledger| ledger.as_ref())
                    .is_some_and(|ledger| ledger.has_approach_watch())
            }
            None => false,
        }
    }

    /// Feed the armed approach watch, if any, this observation's snapshot.
    /// Counts observed server ticks from the snapshot, not passes.
    pub fn observe_native_approach(&mut self, snapshot: &api::snapshot::GameSnapshot, tick: u64) {
        if let Some(ledger) = self.native_runtime.ledger.as_mut() {
            ledger.observe_approach(snapshot, tick);
        }
        if let Some(child) = self.guardian.as_mut() {
            if let Some(ledger) = child.ledger_for(child.run()).and_then(|l| l.as_mut()) {
                ledger.observe_approach(snapshot, tick);
            }
        }
    }

    /// Deliver one terminal ordered dispatch within its original run/session.
    pub fn complete_native_server_ordered(
        &mut self,
        authority: &crate::native::HostAuthority,
        completion: crate::native::ServerOrderedCompletion,
    ) {
        if let Some(ledger) = self.ledger_of(authority.run()) {
            ledger.complete_server_ordered(authority, completion);
        }
    }

    pub fn complete_native_bank_pick(
        &mut self,
        authority: &crate::native::HostAuthority,
        receipt: crate::native_bank::BankPickReceipt,
    ) {
        if let Some(ledger) = self.ledger_of(authority.run()) {
            ledger.complete_bank_pick(authority, receipt);
        }
    }

    /// Deliver a service pick only to its still-live native run/request owner.
    pub fn complete_native_service_pick(
        &mut self,
        authority: &crate::native::HostAuthority,
        receipt: crate::native_bank::ServicePickReceipt,
    ) {
        if let Some(ledger) = self.ledger_of(authority.run()) {
            ledger.complete_service_pick(authority, receipt);
        }
    }

    pub fn complete_native_assess_walk(
        &mut self,
        authority: &crate::native::HostAuthority,
        receipt: crate::native::AssessReceipt,
    ) {
        if let Some(ledger) = self.ledger_of(authority.run()) {
            ledger.complete_assess_walk(authority, receipt);
        }
    }
}
