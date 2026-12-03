//! Slot lifecycle: selection, slot creation, Load, Log in, Log out and
//! removal.

use super::*;

impl<Io> OperatorSession<Io> {
    /// Live slots other than the selected one.
    pub fn background_bot_count(&self) -> usize {
        self.play
            .as_ref()
            .map(|play| play.background_bot_count(self.selected()))
            .unwrap_or(0)
    }

    /// Make `name` the selected bot: bookkeeping only, never a spawn or a login.
    /// Outgoing and incoming slots are both woken to redraw within a frame.
    pub(crate) fn select(&mut self, name: &str) -> Selection {
        if self.selected.as_deref() == Some(name) || self.profile_saving(name) {
            return Selection::UNCHANGED;
        }
        let previous = self.selected.replace(name.to_string());
        if let Some(play) = self.play.as_mut() {
            play.focus(name);
            if let Some(old) = previous.as_deref() {
                play.wake(old);
            }
        }
        Selection::changed(previous)
    }

    /// Control arm for a vault profile: auto-login remains a saved policy,
    /// while a fleet logout latch starts the worker in an explicit
    /// logged-out hold.
    pub fn arm_for_profile(&self, name: &str) -> Option<Arc<SlotArm>> {
        let profile = self.durable_profile(name)?;
        let arm = SlotArm::new(profile.uid, profile.settings.auto_login);
        arm.random_events
            .store(profile.settings.random_events, Ordering::Relaxed);
        arm.lamp_auto
            .store(profile.settings.lamp_auto, Ordering::Relaxed);
        arm.lamp_skill
            .lock()
            .expect("lamp_skill lock poisoned")
            .clone_from(&profile.settings.lamp_skill);
        arm.random_event_policies
            .lock()
            .expect("random_event_policies lock poisoned")
            .clone_from(&profile.settings.random_event_policies);
        if self.fleet.latched(name) {
            arm.hold_logged_out();
        }
        Some(arm)
    }

    /// Spawn `name`'s worker when it has none. Existing IO with no arm is a preserved
    /// terminal lifetime, restarted only with `restart_terminal` (explicit Log in).
    /// While the previous worker is still stopping, the spawn is queued for [`Self::poll`].
    pub(crate) fn ensure_slot<S: SlotSurface<Io = Io>>(
        &mut self,
        name: &str,
        arm: Option<Arc<SlotArm>>,
        restart_terminal: bool,
        surface: &mut S,
    ) -> Result<(), String> {
        if self.profile_saving(name) {
            return Err(format!("{name}: {SAVING}"));
        }
        if self
            .play
            .as_ref()
            .is_some_and(|play| play.arm(name).is_some())
        {
            return Ok(());
        }
        if self.slots.contains_key(name) && (self.play.is_none() || !restart_terminal) {
            return Ok(());
        }
        let Some(mut profile) = self.durable_profile(name).cloned() else {
            return Ok(());
        };
        self.deferred.remove(name);
        let walk_was_armed = self.frames.end_lifetime(name);
        surface.lifetime_reset(name, walk_was_armed);
        let retained = self.slots.remove(name);
        let attach = surface.attach(
            name,
            &mut crate::surface::SpawnProfile::new(&mut profile),
            retained,
        );
        let (io, input, mailbox) = attach.into_parts();
        if let Some(arm) = arm.as_ref() {
            // The surface may apply a session-only override to the disposable
            // spawn profile. Queue that mode for this lifetime's next login.
            arm.set_lowmem_handshake(profile.settings.lowmem);
        }
        if !self.spawn_workers {
            self.old_lifetime_retired(name);
            if let (Some(play), Some(arm)) = (self.play.as_mut(), arm.as_ref()) {
                play.attach_arm(name, Arc::clone(arm));
            }
            self.slots.insert(name.to_string(), io);
            return Ok(());
        }
        #[cfg(any(test, feature = "test-support"))]
        if let (true, Some(arm)) = (self.bypass_asset_startup, arm.as_ref()) {
            arm.bypass_asset_startup_for_test();
        }
        if self
            .play
            .as_ref()
            .is_some_and(|play| play.slot_stopping(name))
        {
            self.deferred.insert(
                name.to_string(),
                DeferredSpawn {
                    profile,
                    input,
                    mailbox,
                    arm,
                },
            );
            self.slots.insert(name.to_string(), io);
            return Ok(());
        }
        if self.play.is_some() {
            self.old_lifetime_retired(name);
        }
        if let Some(play) = self.play.as_mut() {
            if let Err(error) = play.try_spawn_slot(profile, input, mailbox, arm) {
                self.slots.insert(name.to_string(), io);
                return Err(error);
            }
        }
        self.slots.insert(name.to_string(), io);
        Ok(())
    }

    /// A new lifetime of `name` is about to start, so its previous one has
    /// exited: a Remove still waiting on that worker is complete (poll can
    /// no longer tell once the replacement arm exists).
    pub(super) fn old_lifetime_retired(&mut self, name: &str) {
        self.operations
            .resolve_pending(ActionKind::Remove, name, Outcome::COMPLETED);
    }

    /// Cancel a pending removal for an operator action. The retained IO returns only
    /// when no replacement arm exists or the current arm owns the removal. Returns
    /// true when the current arm owns it, so the caller may undo its clean-logout request.
    pub(super) fn cancel_removal(&mut self, name: &str) -> bool {
        let Some(mut pending) = self.removals.remove(name) else {
            return false;
        };
        self.operations.set(pending.op, name, Outcome::CANCELLED);
        let current = self.play.as_ref().and_then(|play| play.arm(name));
        let owns_cancelled_removal = current
            .as_ref()
            .is_some_and(|arm| Arc::ptr_eq(arm, &pending.arm));
        if current.is_none() || owns_cancelled_removal {
            if let Some(io) = pending.io.take() {
                self.slots.entry(name.to_string()).or_insert(io);
            }
        }
        owns_cancelled_removal
    }

    /// Bring `name`'s worker up with its saved login intent, cancelling a pending
    /// removal. A terminal lifetime is kept (its failure stays visible) until explicit
    /// Log in. A running bot always joins the fleet, so a single-bot focus loads like a Load.
    pub(crate) fn open_slot<S: SlotSurface<Io = Io>>(
        &mut self,
        name: &str,
        surface: &mut S,
    ) -> Result<(), String> {
        self.cancel_removal(name);
        let arm = self.arm_for_profile(name);
        self.ensure_slot(name, arm, false, surface)?;
        if self.fleet.add(name) {
            self.sort_members_by_order();
        }
        Ok(())
    }

    /// Add `name` to the fleet and bring its worker up; login intent follows auto-login
    /// unless the logout latch blocks it. Returns whether the name was newly added.
    /// Tests; operators submit [`OperatorCommand::Load`].
    #[cfg(test)]
    pub(crate) fn load<S: SlotSurface<Io = Io>>(
        &mut self,
        name: &str,
        surface: &mut S,
    ) -> (OperationId, bool) {
        let op = self.operations.open(ActionKind::Load);
        let added = self.load_member(op, name, surface);
        (op, added)
    }

    pub(super) fn load_member<S: SlotSurface<Io = Io>>(
        &mut self,
        op: OperationId,
        name: &str,
        surface: &mut S,
    ) -> bool {
        if self.profile_saving(name) {
            self.operations.set(op, name, Outcome::skipped(SAVING));
            return false;
        }
        let cancelled_removal = self.cancel_removal(name);
        let added = self.fleet.add(name);
        if added {
            self.sort_members_by_order();
        }
        let auto_login = self
            .durable_profile(name)
            .map(|p| p.settings.auto_login)
            .unwrap_or(false);
        let want_login = self.fleet.should_auto_login(name, auto_login);
        let running = self.play.as_ref().and_then(|play| play.arm(name));
        let result = match running {
            // Already running (re-load): refresh the saved auto intent. Only
            // a cancelled removal may reverse the clean logout it requested;
            // persisted/operator and repeat-guard latches remain parked.
            Some(arm) => {
                arm.set_auto_login(auto_login);
                if cancelled_removal && want_login && arm.login_latched() {
                    arm.arm_explicit_login();
                }
                if let Some(play) = self.play.as_ref() {
                    play.wake(name);
                }
                Ok(())
            }
            None => {
                let arm = self.arm_for_profile(name);
                self.ensure_slot(name, arm, false, surface)
            }
        };
        self.operations.set(op, name, completed_or_failed(result));
        added
    }

    /// Log in one member: cancel its removal, clear its latch, and arm an
    /// explicit one-shot handshake. A finished worker is reaped and a
    /// terminal lifetime recreated with its retained IO.
    pub(crate) fn login<S: SlotSurface<Io = Io>>(
        &mut self,
        name: &str,
        surface: &mut S,
    ) -> OperationId {
        let op = self.operations.open(ActionKind::Login);
        self.cancel_removal(name);
        self.fleet.clear_latch(name);
        if let Some(play) = self.play.as_mut() {
            play.reap_finished_workers();
        }
        let result = self.arm_login(name, surface);
        if let Some(play) = self.play.as_ref() {
            play.wake(name);
        }
        self.record_login(op, name, result);
        op
    }

    /// Log in the named members only, as one operation.
    pub(crate) fn login_members<S: SlotSurface<Io = Io>>(
        &mut self,
        names: &[String],
        surface: &mut S,
    ) -> OperationId {
        let op = self.operations.open(ActionKind::Login);
        for name in names {
            self.cancel_removal(name);
            self.fleet.clear_latch(name);
        }
        if let Some(play) = self.play.as_mut() {
            play.reap_finished_workers();
        }
        for name in names {
            let result = self.arm_login(name, surface);
            self.record_login(op, name, result);
        }
        let head = self
            .selected
            .clone()
            .filter(|n| self.slots.contains_key(n))
            .or_else(|| self.slots.keys().next().cloned());
        if let Some(play) = self.play.as_ref() {
            if let Some(head) = head {
                play.prefer_login(&head);
            }
            play.wake_all();
        }
        op
    }

    pub(super) fn arm_login<S: SlotSurface<Io = Io>>(
        &mut self,
        name: &str,
        surface: &mut S,
    ) -> Result<(), String> {
        // A manual Login supersedes the pending Relog-now; the worker still
        // owns the applied server-mode observation.
        self.mem_relog.remove(name);
        if let Some(arm) = self.play.as_ref().and_then(|play| play.arm(name)) {
            self.post(name, &arm, Intent::Login);
            return Ok(());
        }
        let arm = self.arm_for_profile(name);
        if let Some(arm) = arm.as_ref() {
            self.post(name, arm, Intent::Login);
        }
        self.ensure_slot(name, arm, true, surface)
    }

    pub(super) fn record_login(&mut self, op: OperationId, name: &str, result: Result<(), String>) {
        self.operations.cancel_pending(ActionKind::Logout, name);
        self.operations.cancel_pending(ActionKind::Login, name);
        let outcome = match result {
            Err(error) => Outcome::failed(error),
            Ok(()) if self.play.is_none() => Outcome::failed("vault locked"),
            Ok(())
                if self.play.as_ref().and_then(|p| p.arm(name)).is_none()
                    && !self.deferred.contains_key(name) =>
            {
                Outcome::failed(format!("no profile {name}"))
            }
            Ok(()) => Outcome::PENDING,
        };
        self.operations.set(op, name, outcome);
    }

    /// Log out the named slots only, as one operation.
    pub(crate) fn logout_members(&mut self, names: &[String]) -> OperationId {
        let op = self.operations.open(ActionKind::Logout);
        for name in names {
            self.logout_member(op, name);
        }
        if let Some(play) = self.play.as_ref() {
            play.wake_all();
        }
        op
    }

    pub(super) fn logout_member(&mut self, op: OperationId, name: &str) {
        // An explicit Logout supersedes the owner's Relog-now login half.
        self.mem_relog.remove(name);
        self.fleet.latch_logout(name);
        self.operations.cancel_pending(ActionKind::Login, name);
        self.operations.cancel_pending(ActionKind::Logout, name);
        if let Some(arm) = self.play.as_ref().and_then(|p| p.arm(name)) {
            self.post(name, &arm, Intent::Logout);
        } else if let Some(arm) = self.deferred.get(name).and_then(|d| d.arm.clone()) {
            // Not spawned yet: it starts on the title, held logged out.
            self.post(name, &arm, Intent::HoldLoggedOut);
        }
        self.operations.set(op, name, Outcome::PENDING);
    }

    /// Adopt every running slot into the fleet (MultiBox on), cancelling
    /// their pending removals so the retained IO returns.
    pub(crate) fn seed_running(&mut self) {
        let running: Vec<String> = self
            .play
            .as_ref()
            .map(|p| p.statuses().into_iter().map(|s| s.username).collect())
            .unwrap_or_default();
        for name in &running {
            self.cancel_removal(name);
        }
        self.fleet.seed_running(&running);
        self.sort_members_by_order();
    }

    /// Remove a member and return at once. A connected slot gets a bounded clean-logout
    /// window advanced by [`Self::poll`]; a disconnected worker stops asynchronously.
    /// A removed selection moves to its neighbour, or clears.
    pub(crate) fn remove<S: SlotSurface<Io = Io>>(
        &mut self,
        name: &str,
        now: Instant,
        surface: &mut S,
    ) -> Removal {
        let op = self.operations.open(ActionKind::Remove);
        if self.profile_saving(name) {
            self.operations.set(op, name, Outcome::failed(SAVING));
            return Removal {
                op,
                reselected: None,
                selection_cleared: false,
            };
        }
        let selected = self.selected.clone();
        let neighbour = self.fleet.focus_neighbour(name, selected.as_deref());
        self.fleet.remove(name);
        self.fleet.clear_latch(name);
        self.operations.cancel_pending(ActionKind::Login, name);
        self.deferred.remove(name);
        self.mem_relog.remove(name);
        let connected = self
            .play
            .as_ref()
            .is_some_and(|play| play.slot_connected(name));
        let retained = self
            .slots
            .remove(name)
            .or_else(|| self.removals.remove(name).and_then(|pending| pending.io));
        let arm = self.play.as_ref().and_then(|play| play.arm(name));
        match (connected, self.play.as_mut(), arm) {
            (true, Some(play), Some(arm)) => {
                // Clean logout only; Stop follows disconnect or timeout.
                arm.request_logout();
                play.wake(name);
                self.removals.insert(
                    name.to_string(),
                    PendingRemoval {
                        started: now,
                        arm,
                        io: retained,
                        op,
                    },
                );
            }
            (_, Some(play), _) => {
                self.removals.remove(name);
                play.begin_stop_slot(name);
            }
            (_, None, _) => {
                self.removals.remove(name);
            }
        }
        self.operations.set(op, name, Outcome::PENDING);
        let walk_was_armed = self.frames.end_lifetime(name);
        surface.lifetime_reset(name, walk_was_armed);
        surface.released(name);
        let mut removal = Removal {
            op,
            reselected: None,
            selection_cleared: false,
        };
        if selected.as_deref() == Some(name) {
            match neighbour {
                Some(next) => {
                    self.select(&next);
                    removal.reselected = Some(next);
                }
                None => {
                    self.selected = None;
                    removal.selection_cleared = true;
                }
            }
        }
        removal
    }
}

fn completed_or_failed(result: Result<(), String>) -> Outcome {
    match result {
        Ok(()) => Outcome::COMPLETED,
        Err(error) => Outcome::failed(error),
    }
}
