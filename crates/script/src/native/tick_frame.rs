//! Per-frame native tick and host frame bridge.

use super::*;

pub struct NativeTick<'a> {
    pub actions: &'a mut NativeActions,
    pub cx: ActionContext<'a>,
    pub output: &'a mut dyn NativeOutput,
    pub pairs: Option<&'a dyn QuestPairPort>,
    /// The slot's local-state capability: operator loadouts and durable account identity.
    pub state: Option<&'a crate::local_state::SlotState>,
    pub service_authority: Option<ServiceAuthority<'a>>,
    /// Borrow of the owner's admitted seat, not a second request scheduler.
    pub prompt_port: Option<&'a mut dyn SeatPromptPort>,
    /// Read-only danger admission for target selection, borrowed from the host.
    pub walk_danger: Option<&'a dyn WalkDangerQuery>,
    /// The operator's global PvP setting for this tick; `None` when preferences are not ready, so
    /// callers use [`PvpGlobals::fail_closed`].
    pub pvp_globals: Option<PvpGlobals>,
    pub(crate) frame: HostFrame<'a>,
}

impl<'frame> NativeTick<'frame> {
    pub fn frame(&self) -> &HostFrame<'frame> {
        &self.frame
    }

    pub fn frame_mut(&mut self) -> &mut HostFrame<'frame> {
        &mut self.frame
    }

    /// Bind the frame to the host's execution fence, session gate and optional state capability;
    /// a standalone test frame cannot mint a service.
    pub fn services<'service>(
        &'service mut self,
    ) -> Result<ScriptServices<'service, 'frame>, ServiceError>
    where
        'frame: 'service,
    {
        let authority = self
            .service_authority
            .ok_or(ServiceError::AuthorityUnavailable)?;
        let state = self
            .state
            .map(|state| LocalStateCapability::new(state.port(), state.account(), state.scope()));
        match self.prompt_port.as_deref_mut() {
            Some(port) => ScriptServices::new(authority, self.actions, &mut self.cx, state)?
                .with_prompt_port(port),
            None => ScriptServices::new(authority, self.actions, &mut self.cx, state),
        }
    }

    /// Loadout rows this tick may plan with; `NotReady` while the domain is cold, never fabricated
    /// empty rows.
    pub fn operator_loadouts(
        &self,
    ) -> Result<crate::local_state::OperatorLoadouts, api::local_state::ErrorCode> {
        match self.state {
            Some(state) => state.operator_loadouts(),
            None => Ok(crate::local_state::OperatorLoadouts::absent()),
        }
    }
    /// Report one confirmed gameplay change; consumed once by the progress watchdog, sends
    /// nothing and spends no event budget.
    pub fn note_progress(&mut self) {
        self.cx.note_progress();
    }
}

#[cfg(feature = "test-hooks")]
impl NativeTick<'_> {
    /// Admission-race fixtures use Sherlock's existing queue, never a second
    /// test dispatch path. Not present in production builds.
    pub fn queue_test_interaction(&mut self, request: InteractReq) {
        self.frame
            .compiled
            .interacts
            .as_mut()
            .expect("compiled test queue")
            .push(request);
    }
}

/// The Sherlock adapter's single borrowed host bridge; no driver or action facility escapes here.
pub struct HostFrame<'a> {
    pub(crate) here: Option<(i32, i32, i32)>,
    pub(crate) snapshot: Option<&'a api::snapshot::GameSnapshot>,
    pub(crate) obj_names: Option<&'a api::obj_names::ObjNames>,
    pub(crate) compiled: crate::CompiledTick<'a>,
}

impl<'a> HostFrame<'a> {
    /// Test-only constructor that borrows the fixture's existing host frame.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn for_test(
        here: Option<(i32, i32, i32)>,
        snapshot: Option<&'a api::snapshot::GameSnapshot>,
        obj_names: Option<&'a api::obj_names::ObjNames>,
        compiled: crate::CompiledTick<'a>,
    ) -> Self {
        Self {
            here,
            snapshot,
            obj_names,
            compiled,
        }
    }

    /// Test-only replacement of the fixture's optional observed snapshot.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn set_test_snapshot(&mut self, snapshot: Option<&'a api::snapshot::GameSnapshot>) {
        self.snapshot = snapshot;
    }

    pub fn here(&self) -> Option<(i32, i32, i32)> {
        self.here
    }

    pub fn snapshot(&self) -> Option<&'a api::snapshot::GameSnapshot> {
        self.snapshot
    }

    pub fn obj_names(&self) -> Option<&'a api::obj_names::ObjNames> {
        self.obj_names
    }

    pub fn compiled(&self) -> &crate::CompiledTick<'a> {
        &self.compiled
    }

    pub fn compiled_mut(&mut self) -> &mut crate::CompiledTick<'a> {
        &mut self.compiled
    }
}

/// Test-only native tick over the fixture's existing frame, ledger and output.
#[cfg(any(test, feature = "test-hooks"))]
pub fn with_test_tick<R>(
    frame: HostFrame<'_>,
    (evidence, revision): (EvidenceStamp, ClientRevision),
    clock: (Duration, Instant),
    ledger: &mut Option<Box<ledger::Ledger>>,
    output: &mut dyn NativeOutput,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    let mut retained = RetainedMemory::default();
    let mut budget = ledger::TickBudget::default();
    budget.observe(evidence.tick);
    let mut run_policy = None;
    let mut actions = NativeActions { _private: () };
    let snapshot = SnapshotView::new(frame.snapshot(), evidence)
        .with_bank_memory(frame.compiled().bank_memory)
        .with_reach(frame.compiled().reach);
    let eligible = !frame.compiled().hold;
    let mut tick = NativeTick {
        walk_danger: None,
        pvp_globals: None,
        state: None,
        service_authority: None,
        prompt_port: None,
        actions: &mut actions,
        cx: ActionContext {
            stage_cross: None,
            stage_progress: None,
            protected_items: None,
            quester_npc_scope: Default::default(),
            walk_prereq: PrereqOptions::default(),
            condition: None,
            poison_unknown_pulse: u8::MAX,
            cure_poison: crate::survival::CurePoison::WhenNeeded,
            evidence,
            observed_walk_outcome_seq: 0,
            observed_walk_cancel_reason: WalkCancelReason::None,
            snapshot,
            bank_preferences: frame.compiled().bank_preferences,
            shop_keepers: frame.compiled().shop_keepers,
            revision,
            retained: &mut retained,
            action_id: 0,
            active_now: clock.0,
            eligible_ticks: evidence.tick,
            wall_now: clock.1,
            run_policy: &mut run_policy,
            ledger,
            pending_note_progress: None,
            budget: &mut budget,
            eligible,
            wilderness: None,
        },
        output,
        pairs: None,
        frame,
    };
    f(&mut tick)
}

