//! Login, title, and transport lifecycle operations on the adapted `Client`.

use std::sync::Arc;
use std::time::Instant;

use api::Transport;
use client::client::client::SessionExitReason;
use client::client::{ClientConfig, LoginError};
use client::io::client_stream::LoginCancel;
use client::session::ClientSessionProfile;

use super::Client;
use crate::convert::to_client_transport;

impl Client {
    /// Bind the account uid sent in the next login block.
    pub fn set_login_uid(&mut self, uid: i32) {
        self.0.login_uid = uid;
    }

    /// Bound the next login handshake by `deadline`.
    pub fn set_login_deadline(&mut self, deadline: Instant) {
        self.0.set_login_deadline(deadline);
    }

    /// Let another thread cancel the next login handshake.
    pub fn set_login_cancel(&mut self, cancel: LoginCancel) {
        self.0.set_login_cancel(cancel);
    }

    /// Run the client login handshake and report the typed refusal.
    pub fn login_session(
        &mut self,
        username: &str,
        password: &str,
        reconnect: bool,
    ) -> Result<(), LoginError> {
        self.0.login(username, password, reconnect)
    }

    /// Log the session out and return the client to the title screen.
    pub fn logout(&mut self) {
        self.0.logout();
    }

    /// Close a retained login socket that never owned a session.
    pub fn close_stream(&mut self) {
        if let Some(mut stream) = self.0.stream.take() {
            stream.close();
        }
    }

    /// Rebind a disconnected public slot to another world.
    pub fn set_public_world(
        &mut self,
        host: &str,
        port: u16,
        node_id: i32,
        modulus: &str,
    ) -> Result<(), String> {
        self.0.set_public_world(host, port, node_id, modulus)
    }

    /// Select the transport used by the next connection.
    pub fn set_transport(&mut self, transport: Transport) {
        self.0.set_transport(to_client_transport(transport));
    }

    /// Apply the low-memory flag sent in the login handshake.
    pub fn configure_login_memory(&mut self, lowmem: bool) -> bool {
        self.0.configure_login_memory(lowmem)
    }

    /// Hand reconnect ownership to the embedding host.
    pub fn set_external_reconnect_owner(&mut self, external: bool) {
        self.0.set_external_reconnect_owner(external);
    }

    /// Label shown on the hosted title chrome.
    pub fn set_hosted_title_label(&mut self, label: Option<&str>) {
        self.0.set_hosted_title_label(label);
    }

    /// Consume one host-owned title login request.
    pub fn take_title_login_request(&mut self) -> bool {
        self.0.take_title_login_request()
    }

    /// Take the first typed cause of the completed session, if any.
    pub fn take_session_exit_reason(&mut self) -> Option<SessionExitReason> {
        self.0.take_session_exit_reason()
    }

    /// Replace the two title message lines, leaving unchanged lines untouched.
    pub fn set_login_messages(&mut self, mes1: &str, mes2: &str) {
        for (line, text) in [
            (&mut self.0.login_mes1, mes1),
            (&mut self.0.login_mes2, mes2),
        ] {
            if line != text {
                line.clear();
                line.push_str(text);
            }
        }
    }

    /// Load the client's startup archives.
    pub fn maininit(&mut self) {
        self.0.maininit();
    }

    /// Load startup archives, reporting progress; `false` from `progress` stops the shell.
    pub fn maininit_with_progress(&mut self, mut progress: impl FnMut(&str, i32) -> bool) {
        self.0
            .maininit_with_progress(Some(&mut |client, message, percent| {
                if !progress(message, percent) {
                    client.shell.stop();
                }
            }));
    }

    /// Whether the client holds a logged-in game session.
    pub fn ingame(&self) -> bool {
        self.0.ingame
    }

    /// The connection configuration this client was built with.
    pub fn config(&self) -> &ClientConfig {
        &self.0.config
    }

    /// Whether the current session may resume after a dropped connection.
    pub fn session_resumable(&self) -> bool {
        self.0.session_resumable()
    }

    /// Frozen session profile the client was built over, if any.
    pub fn session_profile(&self) -> Option<&Arc<ClientSessionProfile>> {
        self.0.session_profile()
    }

    /// Account uid bound for the next login block.
    pub fn login_uid(&self) -> i32 {
        self.0.login_uid
    }

    /// Whether the last login was a reconnect, `None` before any login.
    pub fn last_login_reconnect(&self) -> Option<bool> {
        self.0.last_login_reconnect
    }

    /// Server player slot assigned to this session.
    pub fn self_slot(&self) -> i32 {
        self.0.self_slot
    }

    /// Whether startup archive loading failed.
    pub fn error_loading(&self) -> bool {
        self.0.error_loading
    }

    /// Latest startup progress message.
    pub fn last_progress_message(&self) -> &str {
        &self.0.last_progress_message
    }
}
