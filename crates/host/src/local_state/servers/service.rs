use std::sync::mpsc;
use std::time::{Duration, Instant};

use api::local_state::StoreVersion;

use super::super::{LocalStateService, Retry, OPERATOR_QUEUE_CAP};
use super::roster::{
    ServerEditJob, ServerRoster, ServerRosterEdit, ServerRosterError, ServerRosterMutation,
    ServerRosterMutationError,
};
use crate::servers::LaunchProfile;

impl LocalStateService {
    /// Poll startup readiness without filesystem access or waiting.
    pub fn server_roster(&self) -> Result<ServerRoster, ServerRosterError> {
        let mut state = self.shared.state.lock();
        if let Some(snapshot) = &state.servers.snapshot {
            return Ok(snapshot.clone());
        }
        if let Some(error) = &state.servers.refusal {
            return Err(error.clone());
        }
        if state.shutdown || !self.shared.start_writer(&mut state) {
            return Err(ServerRosterError::Refused(
                "The state service has stopped".into(),
            ));
        }
        if !state.servers.queued {
            state.servers.queued = true;
            state.servers.retry.first = Some(Instant::now());
            self.shared.wake.notify_one();
        }
        Err(ServerRosterError::NotReady)
    }

    /// Wait only on a startup/control thread, never on a frame or slot thread.
    pub fn wait_server_roster(&self, timeout: Duration) -> Result<ServerRoster, ServerRosterError> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.server_roster() {
                Err(ServerRosterError::NotReady) => {}
                result => return result,
            }
            let mut state = self.shared.state.lock();
            if state.servers.snapshot.is_some() || state.servers.refusal.is_some() {
                continue;
            }
            if Instant::now() >= deadline {
                return Err(ServerRosterError::NotReady);
            }
            self.shared.settled.wait_until(&mut state, deadline);
        }
    }

    /// Queue one atomic CAS roster edit on the single writer thread without
    /// blocking the caller. Frame and slot threads poll the returned handle.
    pub fn submit_server_roster_edit(
        &self,
        expected: StoreVersion,
        edit: ServerRosterEdit,
    ) -> Result<ServerRosterMutation, ServerRosterMutationError> {
        let request = self.shared.minter.mint().map_err(|_| {
            ServerRosterMutationError::Unavailable("Host request identities are exhausted".into())
        })?;
        let (reply, rx) = mpsc::sync_channel(1);
        let mut state = self.shared.state.lock();
        if state.servers.edits.len() >= OPERATOR_QUEUE_CAP {
            return Err(ServerRosterMutationError::Unavailable(
                "The server roster edit queue is full; retry after pending edits finish".into(),
            ));
        }
        if state.shutdown || !self.shared.start_writer(&mut state) {
            return Err(ServerRosterMutationError::Unavailable(
                "The state service has stopped".into(),
            ));
        }
        state.servers.edits.push_back(ServerEditJob {
            request,
            expected,
            edit,
            retry: Retry::default(),
            reply,
        });
        self.shared.wake.notify_one();
        Ok(ServerRosterMutation { request, rx })
    }

    /// Non-blocking add of a custom server profile.
    pub fn submit_add_server(
        &self,
        expected: StoreVersion,
        profile: LaunchProfile,
    ) -> Result<ServerRosterMutation, ServerRosterMutationError> {
        self.submit_server_roster_edit(expected, ServerRosterEdit::Add(profile))
    }

    /// Non-blocking add of a shipped preset by name.
    pub fn submit_add_server_preset(
        &self,
        expected: StoreVersion,
        preset: impl Into<String>,
    ) -> Result<ServerRosterMutation, ServerRosterMutationError> {
        self.submit_server_roster_edit(expected, ServerRosterEdit::AddPreset(preset.into()))
    }

    /// Non-blocking edit of an existing server profile.
    pub fn submit_update_server(
        &self,
        expected: StoreVersion,
        target: impl Into<String>,
        profile: LaunchProfile,
    ) -> Result<ServerRosterMutation, ServerRosterMutationError> {
        self.submit_server_roster_edit(
            expected,
            ServerRosterEdit::Edit {
                target: target.into(),
                profile,
            },
        )
    }

    /// Non-blocking removal of an existing server profile.
    pub fn submit_remove_server(
        &self,
        expected: StoreVersion,
        target: impl Into<String>,
    ) -> Result<ServerRosterMutation, ServerRosterMutationError> {
        self.submit_server_roster_edit(
            expected,
            ServerRosterEdit::Remove {
                target: target.into(),
            },
        )
    }

    /// Run one atomic CAS roster edit and wait on a startup/CLI/control thread.
    /// Never call from a frame or slot thread.
    pub fn edit_server_roster(
        &self,
        expected: StoreVersion,
        edit: ServerRosterEdit,
        timeout: Duration,
    ) -> Result<ServerRoster, ServerRosterMutationError> {
        self.submit_server_roster_edit(expected, edit)?
            .wait(timeout)
    }

    /// Blocking custom-server add (startup/CLI/control threads only).
    pub fn add_server(
        &self,
        expected: StoreVersion,
        profile: LaunchProfile,
        timeout: Duration,
    ) -> Result<ServerRoster, ServerRosterMutationError> {
        self.edit_server_roster(expected, ServerRosterEdit::Add(profile), timeout)
    }

    /// Blocking shipped-preset add (startup/CLI/control threads only).
    pub fn add_server_preset(
        &self,
        expected: StoreVersion,
        preset: impl Into<String>,
        timeout: Duration,
    ) -> Result<ServerRoster, ServerRosterMutationError> {
        self.edit_server_roster(
            expected,
            ServerRosterEdit::AddPreset(preset.into()),
            timeout,
        )
    }

    /// Blocking server edit (startup/CLI/control threads only).
    pub fn update_server(
        &self,
        expected: StoreVersion,
        target: impl Into<String>,
        profile: LaunchProfile,
        timeout: Duration,
    ) -> Result<ServerRoster, ServerRosterMutationError> {
        self.edit_server_roster(
            expected,
            ServerRosterEdit::Edit {
                target: target.into(),
                profile,
            },
            timeout,
        )
    }

    /// Blocking server removal (startup/CLI/control threads only).
    pub fn remove_server(
        &self,
        expected: StoreVersion,
        target: impl Into<String>,
        timeout: Duration,
    ) -> Result<ServerRoster, ServerRosterMutationError> {
        self.edit_server_roster(
            expected,
            ServerRosterEdit::Remove {
                target: target.into(),
            },
            timeout,
        )
    }
}
