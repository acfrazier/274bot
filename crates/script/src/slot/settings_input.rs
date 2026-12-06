//! Channel events, settings bags, native input gate and loadout readback.

use super::*;
use api::native_input::NativeInputAuthority;

impl SlotScript {
    /// Deliver one broker event batch to the current surface.
    /// Generation/lifecycle fencing is performed by the Play broker before
    /// this crossing; a compiled card has no BroadcastChannel surface.
    pub fn post_channel_events(&mut self, events: &[crate::interact::InteractReq]) -> bool {
        self.surface
            .as_ref()
            .is_some_and(|surface| surface.post_channel_events(events))
    }

    /// Post the merged operator settings bag to the active script surface.
    pub fn post_settings_bag(&mut self, bag: &serde_json::Map<String, serde_json::Value>) {
        if self.surface.is_none() {
            return;
        }
        let fp = settings_fp(bag);
        if self.last_settings_fp.as_deref() == Some(fp.as_str()) {
            return;
        }
        if let Some(isolate) = &self.surface {
            if self
                .surface_start
                .as_ref()
                .is_some_and(|start| start.card.kind() == SurfaceKind::Js)
            {
                isolate.post_settings_bag(&bank_seat::bank_run_settings(
                    Some(bag),
                    self.bank_preferences,
                ));
            } else {
                isolate.post_settings_bag(bag);
            }
        }
        if let Some(identity) = &mut self.surface_start {
            identity.settings_bag = Some(Arc::new(bag.clone()));
        }
        self.last_settings_fp = Some(fp);
    }

    /// Deliver settings only when identity and runtime generation match.
    /// Returns false when the edit is stale or the bag is unchanged.
    pub fn post_settings_bag_fenced(
        &mut self,
        bag: &serde_json::Map<String, serde_json::Value>,
        identity: &str,
        generation: u64,
    ) -> bool {
        if self.source_identity.as_deref() != Some(identity)
            || self.runtime_generation != generation
        {
            return false;
        }
        let fp = settings_fp(bag);
        if self.last_settings_fp.as_deref() == Some(fp.as_str()) {
            return false;
        }
        if self.state == RunState::Stopping {
            return self.adopt_settings_while_stopping(bag, fp);
        }
        if !matches!(
            self.state,
            RunState::Running | RunState::Paused | RunState::Starting
        ) || self.surface.is_none()
        {
            return false;
        }
        self.post_settings_bag(bag);
        true
    }

    /// Adopt a settings bag while the surface retires, when the Start or restart
    /// that follows the retirement reads it.
    fn adopt_settings_while_stopping(
        &mut self,
        bag: &serde_json::Map<String, serde_json::Value>,
        fp: String,
    ) -> bool {
        if !matches!(self.after_stop, AfterStop::Start | AfterStop::Restart) {
            return false;
        }
        let Some(load_identity) = &mut self.surface_start else {
            return false;
        };
        load_identity.settings_bag = Some(Arc::new(bag.clone()));
        self.last_settings_fp = Some(fp);
        true
    }

    pub fn attach_source_identity(&mut self, key: impl Into<String>) {
        self.source_identity = Some(key.into());
        self.runtime_context
            .set_source_identity(self.source_identity.clone());
    }

    pub fn source_identity(&self) -> Option<&str> {
        self.source_identity.as_deref()
    }

    pub fn runtime_generation(&self) -> u64 {
        self.runtime_generation
    }

    pub fn native_input(&self) -> Arc<NativeInputAuthority> {
        Arc::clone(self.runtime_context.native_input())
    }

    /// Selected-revision facts pinned by a compiled run or a live Load seat.
    pub fn compiled_game_data(&self) -> Option<Arc<api::game_data::SelectedGameData>> {
        let selected = self.compiled.as_ref().map(|run| Arc::clone(&run.selected));
        selected
            .or_else(|| self.api_game_data())
            .or_else(|| self.surface_game_data())
    }

    /// The selected-revision facts a live Load seat was started with.
    fn surface_game_data(&self) -> Option<Arc<api::game_data::SelectedGameData>> {
        self.surface_start
            .as_ref()
            .and_then(|identity| identity.game_data.as_ref())
            .map(Arc::clone)
    }

    /// Permit the ordinary-fishing-type exception only for this active built-in run.
    /// This does not grant packet authority or permission to any surface/API seat.
    pub fn is_builtin_gatherer_run(&self, run: api::selected::RunKey) -> bool {
        self.state == RunState::Running
            && self.compiled.as_ref().is_some_and(|compiled| {
                compiled.run == run && compiled.config.card() == crate::CompiledId("Gatherer")
            })
    }

    /// Apply registered card lifecycle hooks on the owning slot thread.
    /// Owed Stop or session-reset work runs even without an active card.
    /// Surface runs own their lifecycle hooks on their runtime thread.
    pub fn sync_compiled_clue(&mut self, held: bool) {
        let now = std::time::Instant::now();
        // The safety lease uses wall time even when no script tick is eligible.
        let _ = self.native_quiet_read(now);
        // Pause, hold, not-ready, recovery hold and Blocked freeze the clock.
        let eligible = self.dispatch_open() && !held;
        self.native_runtime.observe_eligibility(now, eligible);
        if self.surface_active() {
            return;
        }
        let stop_owed = std::mem::take(&mut self.card_stop_owed);
        let abort_owed = std::mem::take(&mut self.card_abort_owed);
        for card in crate::registry::frame_cards(&mut self.card_registry) {
            let Some(hooks) = card.lifecycle else {
                continue;
            };
            if stop_owed {
                (hooks.on_stop)();
            } else if abort_owed {
                (hooks.on_reset)();
            }
            if self.compiled.is_none() {
                continue;
            }
            if self.state == RunState::Running && self.want_run {
                (hooks.on_resume)();
            } else {
                (hooks.on_pause)();
            }
            (hooks.on_hold)(held);
        }
    }

    /// Share the host SlotInput authority. Call on spawn before Start.
    pub fn bind_native_input(&mut self, authority: Arc<NativeInputAuthority>) {
        if let Err(authority) = self.runtime_context.bind_native_input(authority) {
            if Arc::ptr_eq(self.runtime_context.native_input(), &authority) {
                return;
            }
            let snapshot = self.runtime_context.snapshot();
            self.runtime_context = Arc::new(ScriptRuntimeContext::with_snapshot_and_native_input(
                snapshot, authority,
            ));
        }
    }

    /// Bind the server profile's world type (members or free-to-play). Call on
    /// spawn before Start; a slot with no profile keeps `Unknown`.
    pub fn bind_world_members(&mut self, world_members: api::selected::Truth) {
        self.world_members = world_members;
    }

    /// The world type bound by [`SlotScript::bind_world_members`].
    pub fn world_members(&self) -> api::selected::Truth {
        self.world_members
    }

    pub(super) fn revoke_native_input(&mut self) {
        self.runtime_context.native_input().revoke();

        self.discard_mouse_interacts();
    }

    pub(super) fn discard_mouse_interacts(&self) {
        if let Some(isolate) = &self.surface {
            isolate.discard_mouse_interacts();
        }
    }

    /// Whether the script may dispatch: Running by operator intent, without
    /// a watchdog recovery hold or a terminal failure. A supply park has no
    /// failure and retains the evidence-idle protocol.
    pub(super) fn dispatch_open(&self) -> bool {
        let blocked = self
            .compiled
            .as_ref()
            .and_then(|run| run.output.status.as_deref())
            .is_some_and(|status| {
                status.phase == crate::native::NativePhase::Blocked && status.failure.is_some()
            });
        self.state == RunState::Running
            && self.want_run
            && self.has_instance()
            && !self.watchdog.holds_script_actions()
            && !blocked
            && !self
                .quest_pairs
                .as_ref()
                .zip(self.native_run())
                .is_some_and(|(pairs, run)| pairs.held(run))
    }
    pub(super) fn foreground_action_active(&self) -> bool {
        if !self.compiled_interacts.is_empty() || !self.seat_interact_delivery.is_empty() {
            return true;
        }
        if !self.seat_delivery.is_empty() || !self.seat_native_delivery.is_empty() {
            return true;
        }
        let Some(ledger) = self.native_runtime.ledger.as_ref() else {
            return false;
        };
        !ledger.outbox.is_empty() || ledger.owner.as_ref().is_some_and(|owner| owner.live())
    }

    pub fn sync_native_input_gate(&self) {
        let live = self.dispatch_open();
        self.runtime_context.native_input().sync_live(live);
        if !live {
            self.discard_mouse_interacts();
        }
    }

    pub fn post_loadouts(&mut self, loadouts: &[api::loadout::Loadout]) {
        if let Some(isolate) = &self.surface {
            isolate.post_loadouts(loadouts);
        }
        if let Some(identity) = &mut self.surface_start {
            identity.loadouts = Arc::from(loadouts.to_vec());
        }
    }

    /// Validate the saved loadout selection before starting the surface.
    pub fn start_surface_with_settings(
        &mut self,
        start: SurfaceStart,
    ) -> Result<(), StartLoadError> {
        self.start_surface_with_loadout_policy(start, false)
    }

    /// Start a compat JS surface with its blank default treated as no
    /// selection when the operator has no saved loadout rows.
    pub fn start_compat_surface_with_settings(
        &mut self,
        start: SurfaceStart,
    ) -> Result<(), StartLoadError> {
        self.start_surface_with_loadout_policy(start, true)
    }

    /// Admit a compat Start now and poll its durable loadouts on later turns.
    pub fn start_compat_surface_with_loadout_readback(
        &mut self,
        start: SurfaceStart,
        source: Box<dyn crate::loadouts_store::StartLoadouts>,
    ) -> Result<(), StartLoadError> {
        if self.pending_start.is_some() {
            return Err(StartLoadError::Refused(
                "script already active: stop it first".into(),
            ));
        }
        let identity = self.next_surface_start_identity()?;
        self.pending_start = Some(Box::new(PendingStart {
            compiled: None,
            loadouts: Some(PendingLoadouts {
                execution: SlotExecutionRef {
                    slot_incarnation: identity.slot_incarnation,
                    runtime_generation: identity.run_key,
                    start_serial: identity.start_serial,
                },
                source,
            }),
        }));
        if let Err(error) = self.start_surface(start) {
            self.pending_start = None;
            return Err(error);
        }
        if let Some(state) = &self.local_state {
            state.clear_operator_loadouts();
        }
        Ok(())
    }

    pub(super) fn poll_loadouts(&mut self) {
        let Some(mut pending) = self
            .pending_start
            .as_mut()
            .and_then(|start| start.loadouts.take())
        else {
            return;
        };
        if self.surface_subject() != Some(pending.execution) {
            self.pending_start = None;
            return;
        }
        if self.state == RunState::Stopping {
            self.pending_start.as_mut().expect("pending Start").loadouts = Some(pending);
            return;
        }
        let Some(result) = pending.source.poll() else {
            self.pending_start.as_mut().expect("pending Start").loadouts = Some(pending);
            return;
        };
        if self
            .pending_start
            .as_ref()
            .is_some_and(|start| start.compiled.is_some())
        {
            self.settle_compiled_loadouts(result);
            return;
        }
        self.pending_start = None;
        let result = result.and_then(|rows| self.adopt_compat_loadouts(rows));
        if let Err(error) = result {
            self.fail_setup(error);
        } else if let Some(start) = self.surface_start.take() {
            if let Err(error) = self.spawn_surface(start, false) {
                self.fail_setup(error.to_string());
            }
        }
    }

    /// Check a compiled Start's saved loadout selection against the freshly read
    /// rows, and refuse the Start when the selection no longer resolves.
    fn settle_compiled_loadouts(
        &mut self,
        result: Result<crate::local_state::OperatorLoadouts, String>,
    ) {
        let native = self
            .pending_start
            .as_ref()
            .and_then(|start| start.compiled.as_ref())
            .expect("compiled Start pending");
        let validated = Self::compiled_loadout_verdict(
            native,
            result,
            self.local_state.as_deref(),
            &mut self.pending_logs,
        );
        if let Err(error) = validated {
            self.pending_start = None;
            self.last_error = Some(error.clone());
            self.want_run = false;
            self.state = RunState::Idle;
            self.surface_subject_generation = None;
            self.settle_start(StartOutcome::Rejected(
                crate::native::StartError::Unavailable(error.into()),
            ));
        }
    }

    /// The verdict on a compiled Start's freshly read loadouts: `Err` refuses the
    /// Start, and valid rows are pinned for the run.
    fn compiled_loadout_verdict(
        native: &compiled::PendingCompiledStart,
        result: Result<crate::local_state::OperatorLoadouts, String>,
        local_state: Option<&crate::local_state::SlotState>,
        logs: &mut Vec<String>,
    ) -> Result<(), String> {
        match result {
            Ok(rows) => {
                let wanted = native
                    .bag
                    .get("loadout")
                    .map(|value| value.as_str().unwrap_or(""));
                let validated =
                    crate::loadouts_store::resolve_script_loadout_setting(rows.rows(), wanted)
                        .map(|_| ())
                        .map_err(|error| error.to_string());
                if validated.is_ok() {
                    if let Some(state) = local_state {
                        state.pin_operator_loadouts(rows);
                    }
                }
                validated
            }
            Err(error) if native.bag.contains_key("loadout") => Err(error),
            Err(error) => {
                logs.push(format!(
                    "{error}; the compiled Start continues without fresh loadouts"
                ));
                Ok(())
            }
        }
    }

    /// Adopt a compat Start's durable loadouts once its saved selection resolves.
    fn adopt_compat_loadouts(
        &mut self,
        rows: crate::local_state::OperatorLoadouts,
    ) -> Result<(), String> {
        let start = self
            .surface_start
            .as_mut()
            .ok_or("Start has no retained surface")?;
        let wanted = start
            .settings_bag
            .as_ref()
            .and_then(|bag| bag.get("loadout"))
            .map(|value| value.as_str().unwrap_or(""));
        crate::loadouts_store::resolve_compat_script_loadout_setting(rows.rows(), wanted)
            .map_err(|error| error.to_string())?;
        start.loadouts = rows.shared();
        if let Some(state) = &self.local_state {
            state.pin_operator_loadouts(rows);
        }
        Ok(())
    }

    fn start_surface_with_loadout_policy(
        &mut self,
        start: SurfaceStart,
        compat_js: bool,
    ) -> Result<(), StartLoadError> {
        if let Some(bag) = start.settings_bag.as_deref() {
            let wanted = match bag.get("loadout") {
                None => None,
                Some(value) => Some(value.as_str().unwrap_or("")),
            };
            let resolved = if compat_js {
                crate::loadouts_store::resolve_compat_script_loadout_setting(
                    &start.loadouts,
                    wanted,
                )
            } else {
                crate::loadouts_store::resolve_script_loadout_setting(&start.loadouts, wanted)
            };
            resolved.map(|_| ()).map_err(|error| match error {
                error @ crate::loadouts_store::LoadoutResolutionError::NoLoadouts { .. } => {
                    StartLoadError::NoLoadouts(error.to_string())
                }
                other => StartLoadError::Refused(other.to_string()),
            })?;
        }
        self.start_surface(start)
    }
}
