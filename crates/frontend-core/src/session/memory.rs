//! The per-slot memory mode: the queued mode, the applied-mode notice and the
//! Relog-now that applies a changed mode.

use super::*;
use crate::operations::{ActionKind, Outcome};
use api::lifecycle::Intent;

impl<Io> OperatorSession<Io> {
    /// The queued memory mode, including any session-only spawn override.
    pub fn memory_mode(&self, name: &str) -> Option<bool> {
        self.play
            .as_ref()
            .and_then(|play| play.arm(name))
            .and_then(|arm| arm.lowmem_handshake())
            .or_else(|| deferred_lowmem(self, name))
            .or_else(|| vault_lowmem(self, name))
    }

    /// Applied vs queued memory mode, plus any Relog-now in flight.
    /// `None` until the worker's first successful login.
    pub fn memory_status(&self, name: &str) -> Option<MemoryNotice> {
        let status = self
            .statuses
            .iter()
            .find(|status| status.username == name)?;
        Some(MemoryNotice {
            login_lowmem: status.login_lowmem?,
            desired_lowmem: self.memory_mode(name)?,
            relog_pending: self.mem_relog.contains_key(name),
            connected: status.connected,
            login_applies_memory: self
                .play
                .as_ref()
                .and_then(|play| play.arm(name))
                .is_some_and(|arm| arm.login_applies_memory()),
        })
    }

    /// Whether Relog-now must warn first: the slot runs a script a logout
    /// would interrupt (starting, running or paused).
    pub fn memory_relog_warning(&self, name: &str) -> bool {
        matches!(
            self.play.as_ref().map(|play| play.script_state(name)),
            Some(script::RunState::Starting | script::RunState::Running | script::RunState::Paused)
        )
    }

    /// Queue and persist the memory mode for the next login. Both front ends
    /// use this command; it never mutates the running client or logs out.
    /// [`Self::memory_status`] retains the applied mode through socket reconnects.
    pub(crate) fn set_memory_mode(
        &mut self,
        name: &str,
        lowmem: bool,
    ) -> Result<OperationId, String> {
        let mut profile = self
            .vault
            .as_ref()
            .ok_or_else(|| "memory: vault locked".to_string())?
            .get(name)
            .cloned()
            .ok_or_else(|| format!("memory: no profile {name}"))?;
        profile.settings.lowmem = lowmem;
        let op = self.save_profile(profile, ArmMirror::memory(lowmem), "memory")?;
        if let Some(arm) = self.play.as_ref().and_then(|play| play.arm(name)) {
            arm.set_lowmem_handshake(lowmem);
        }
        if let Some(spawn) = self.deferred.get_mut(name) {
            spawn.profile.settings.lowmem = lowmem;
            if let Some(arm) = spawn.arm.as_ref() {
                arm.set_lowmem_handshake(lowmem);
            }
        }
        Ok(op)
    }

    /// Post one Relog-now row. The owner holds its login half across the
    /// current session exit; the frontend only tracks the originating
    /// session for the operator's pending notice.
    pub(crate) fn request_memory_relog<S: SlotSurface<Io = Io>>(
        &mut self,
        name: &str,
        surface: &mut S,
    ) -> OperationId {
        let Some(arm) = self.play.as_ref().and_then(|play| play.arm(name)) else {
            return self.login(name, surface);
        };
        let op = self.operations.open(ActionKind::Logout);
        let previous = arm.session_key();
        self.post(name, &arm, Intent::RelogNow);
        self.mem_relog.insert(name.to_string(), previous);
        self.operations.cancel_pending(ActionKind::Logout, name);
        self.operations.set(op, name, Outcome::PENDING);
        if let Some(play) = self.play.as_ref() {
            play.wake(name);
        }
        op
    }

    pub(super) fn finish_memory_relogs(&mut self) {
        let statuses = &self.statuses;
        let play = self.play.as_ref();
        self.mem_relog
            .retain(|name, previous| relog_still_holds(statuses, play, name, previous));
    }
}

fn deferred_lowmem<Io>(session: &OperatorSession<Io>, name: &str) -> Option<bool> {
    session
        .deferred
        .get(name)
        .map(|spawn| spawn.profile.settings.lowmem)
}

fn vault_lowmem<Io>(session: &OperatorSession<Io>, name: &str) -> Option<bool> {
    session.vault.as_ref()?.get(name).map(|p| p.settings.lowmem)
}

fn relog_still_holds(
    statuses: &[SlotStatus],
    play: Option<&Play>,
    name: &str,
    previous: &Option<SessionKey>,
) -> bool {
    let logged_in = statuses
        .iter()
        .find(|status| status.username == name)
        .is_some_and(|status| status.ingame);
    let arm = play.and_then(|play| play.arm(name));
    let failed = arm.as_ref().is_some_and(|arm| arm.login_held_by_error());
    let new_session = arm
        .as_ref()
        .and_then(|arm| arm.session_key())
        .is_some_and(|current| Some(current) != *previous);
    !((logged_in && new_session) || failed || arm.is_none())
}
