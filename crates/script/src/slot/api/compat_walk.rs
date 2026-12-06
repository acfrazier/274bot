//! Compatibility-walk seat: host-owned prerequisite walks this slot retires
//! once the direct route hands over their owner.
use super::*;

impl SlotScript {
    fn compat_walk_run_is_current(&self, run: RunKey) -> bool {
        let current = self.native_run().or_else(|| self.seat_run());
        current == Some(run)
            && matches!(
                self.work_scope(),
                Some(api::identity::Scope::Slot(key)) if key.incarnation().get() == run.slot
            )
            && self.surface_active()
            && self.state == RunState::Running
    }

    /// Accept one host-owned compatibility walk after the direct route hands
    /// its prerequisite owner to this slot.
    pub fn accept_compat_walk_handover(
        &mut self,
        run: RunKey,
        handover: WalkHandover,
    ) -> Result<(), StartError> {
        let request_id = compat_walk_handover_identity(&handover)?;
        self.compat_walk_handover_admissible(run, request_id, &handover)?;
        let selected = self
            .surface_start
            .as_ref()
            .and_then(|identity| identity.game_data.as_ref())
            .ok_or_else(|| {
                StartError::Unavailable("compatibility walk has no selected game data".into())
            })?;
        let revision = compiled::selected_revision(selected)?;
        self.retained
            .get_or_insert_with(|| Arc::new(Mutex::new(RetainedMemory::default())));
        let seat = self.api.get_or_insert_with(|| Box::new(ApiSeat::default()));
        seat.compat_walk = CompatWalkSeat::Owned(Box::new(CompatWalkOwner {
            run,
            request_id,
            revision,
            state: CompatWalkState::Walking(PrereqWalk::from_handover(handover)),
        }));
        Ok(())
    }

    /// Read the outer terminal until the host retires its matching NavBot
    /// owner. Repeated reads cannot create another terminal.
    pub fn take_compat_walk_terminal(
        &self,
    ) -> Option<(RunKey, RequestId, Result<WalkReceipt, ActionError>)> {
        let CompatWalkSeat::Owned(owner) = &self.api.as_ref()?.compat_walk else {
            return None;
        };
        let CompatWalkState::Finished(result) = &owner.state else {
            return None;
        };
        Some((owner.run, owner.request_id, result.clone()))
    }

    /// The current logical outer walk, including its Approach and Talk phases.
    #[cfg(any(test, feature = "test-hooks"))]
    #[doc(hidden)]
    pub fn api_live_compat_walk_request_id(&self) -> Option<u64> {
        let CompatWalkSeat::Owned(owner) = &self.api.as_ref()?.compat_walk else {
            return None;
        };
        (matches!(&owner.state, CompatWalkState::Walking(_))
            && self.compat_walk_run_is_current(owner.run))
        .then_some(owner.request_id.get())
    }

    /// Cancel only the exact compatibility walk seat that the host owns.
    pub fn abort_compat_walk(&mut self, request_id: u64) -> bool {
        let Ok(request_id) = RequestId::isolate(request_id) else {
            return false;
        };
        let Some(seat) = self.api.as_mut() else {
            return false;
        };
        let CompatWalkSeat::Owned(owner) = &mut seat.compat_walk else {
            return false;
        };
        if owner.request_id != request_id {
            return false;
        }
        let CompatWalkState::Walking(walk) = &mut owner.state else {
            return false;
        };
        walk.cancel();
        owner.state = CompatWalkState::Finished(Err(ActionError::Cancelled));
        true
    }

    /// Retire the exact completed or cancelled compatibility walk seat.
    pub fn finish_compat_walk(&mut self, request_id: u64) -> bool {
        let Ok(request_id) = RequestId::isolate(request_id) else {
            return false;
        };
        let Some(seat) = self.api.as_mut() else {
            return false;
        };
        if seat.compat_walk.request_id() != Some(request_id) {
            return false;
        }
        seat.compat_walk = CompatWalkSeat::Idle;
        if let Some(owner) = self.seat.as_mut() {
            owner.walk_terminal(request_id);
        }
        true
    }

    pub(in crate::slot) fn tick_api_compat_walk(
        &mut self,
        seat: &mut ApiSeat,
        ctx: &mut ScriptCtx<'_>,
    ) {
        let CompatWalkSeat::Owned(owner) = &mut seat.compat_walk else {
            return;
        };
        let result = self.compat_walk_tick_result(owner, ctx);
        if let Some(result) = result {
            owner.state = CompatWalkState::Finished(result);
        }
    }

    /// The retained-memory poll outcome for one walking compatibility seat:
    /// `None` while the walk is still pending or the seat is not walking,
    /// `Some(result)` once it settles or the run/retained memory it needs is
    /// gone.
    fn compat_walk_tick_result(
        &mut self,
        owner: &mut CompatWalkOwner,
        ctx: &mut ScriptCtx<'_>,
    ) -> Option<Result<WalkReceipt, ActionError>> {
        let CompatWalkState::Walking(walk) = &mut owner.state else {
            return None;
        };
        if !self.compat_walk_run_is_current(owner.run) {
            walk.cancel();
            return Some(Err(ActionError::Cancelled));
        }
        let Some(retained) = self.retained.as_ref() else {
            walk.cancel();
            return Some(Err(ActionError::Unavailable(
                "compatibility walk lost retained memory".into(),
            )));
        };
        let mut retained = retained
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut actions = NativeActions { _private: () };
        let mut cx = compiled::frame_context(
            ctx,
            owner.run,
            owner.revision,
            &mut retained,
            &mut self.native_runtime,
        );
        match walk.poll(&mut actions, &mut cx, self.local_state.as_deref()) {
            std::task::Poll::Pending => None,
            std::task::Poll::Ready(result) => Some(result),
        }
    }

    /// Guard the admission of one handed-over compatibility walk: the run must
    /// still be current, the isolate seat must still hold an armed walk for the
    /// request, any gate refusal must belong to this run, and the API seat must
    /// not be busy. Returns the validated request id.
    fn compat_walk_handover_admissible(
        &self,
        run: RunKey,
        request_id: RequestId,
        handover: &WalkHandover,
    ) -> Result<(), StartError> {
        if !self.compat_walk_run_is_current(run) {
            return Err(StartError::Unavailable(
                "compatibility walk run is no longer current".into(),
            ));
        }
        let Some(owner) = self.seat.as_ref() else {
            return Err(StartError::Unavailable(
                "compatibility walk has no active isolate seat".into(),
            ));
        };
        if !owner.has_armed_walk(request_id) {
            return Err(StartError::Unavailable(
                "compatibility walk request is no longer live".into(),
            ));
        }
        if let crate::native::HandoverEntry::GateRefused(observation) = &handover.entry {
            if observation.fact.observed.run != run {
                return Err(StartError::Unavailable(
                    "compatibility refusal belongs to a different run".into(),
                ));
            }
        }
        if self.api.as_ref().is_some_and(|seat| seat.busy()) {
            return Err(StartError::Busy);
        }
        Ok(())
    }
}

/// Extract and validate the request id from a handed-over compatibility walk
/// identity; a non-compat identity or an invalid request id is unavailable.
fn compat_walk_handover_identity(handover: &WalkHandover) -> Result<RequestId, StartError> {
    let OuterIdentity::Compat { request_id } = handover.outer.identity else {
        return Err(StartError::Unavailable(
            "compatibility walk handover has a non-compat identity".into(),
        ));
    };
    RequestId::isolate(request_id)
        .map_err(|_| StartError::Unavailable("compatibility walk has an invalid request id".into()))
}
