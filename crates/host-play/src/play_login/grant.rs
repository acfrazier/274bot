//! A granted permit's reservation: the queue admission it holds until the
//! handshake settles, released exactly once when it drops.

use std::sync::Arc;
use std::time::{Duration, Instant};

use api::host_log;
use api::hostlog::{Category, Level};
use client_adapter::io::client_stream::LoginCancel;

use super::*;
/// Owns one granted login reservation from the granting poll on (it is
/// built under the queue lock that granted it). Dropped unused, it gives the
/// grant back; dropped after its attempt started, it acknowledges the
/// attempt. So no return, panic or unwind between the grant and the end of
/// `client.login` leaks the queue's only in-flight slot.
pub(crate) struct GrantedReservation {
    queue: SharedLoginQueue,
    owner: u64,
    state: ReservationState,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum ReservationState {
    Unused,
    Attempted,
    Resolved,
}

impl std::fmt::Debug for GrantedReservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GrantedReservation")
            .field("owner", &self.owner)
            .field("state", &self.state)
            .finish()
    }
}

impl GrantedReservation {
    pub(crate) fn new(queue: &SharedLoginQueue, owner: u64) -> Self {
        Self {
            queue: Arc::clone(queue),
            owner,
            state: ReservationState::Unused,
        }
    }

    /// Publish the attempt token before K1 charges a start. A refused
    /// publication drops the unused reservation without spacing or UID/IP
    /// settlement. Once started, the queue owns its actual return. `login`
    /// closes refused/cancelled transport before this method acknowledges
    /// that return. The hold callback runs before the acknowledgement too.
    pub(crate) fn attempt<T, E>(
        &mut self,
        publish: impl FnOnce(LoginCancel) -> bool,
        login: impl FnOnce(Instant, LoginCancel) -> Result<T, E>,
        server_hold: impl FnOnce(&Result<T, E>) -> Option<Duration>,
    ) -> Option<Result<T, E>> {
        let cancel = LoginCancel::new();
        if !publish(cancel.clone()) {
            return None;
        }
        let started = self
            .queue
            .lock()
            .start_attempt(self.owner, Instant::now(), cancel.clone());
        let Some(deadline) = started else {
            self.state = ReservationState::Resolved;
            host_log!(
                Category::Login,
                Level::Warn,
                "login grant expired before the attempt started; queueing again"
            );
            return None;
        };
        self.state = ReservationState::Attempted;
        let result = login(deadline, cancel);
        let hold = server_hold(&result);
        let acknowledged = {
            let mut queue = self.queue.lock();
            let now = Instant::now();
            if let Some(hold) = hold {
                queue.hold_for(now, hold);
            }
            queue.acknowledge_login_return(self.owner, now)
        };
        self.state = ReservationState::Resolved;
        if !acknowledged {
            host_log!(
                Category::Login,
                Level::Warn,
                "login returned after its in-flight lease ran out"
            );
        }
        Some(result)
    }
}

impl Drop for GrantedReservation {
    fn drop(&mut self) {
        match self.state {
            ReservationState::Unused => {
                let _ = self.queue.lock().abandon_permit(self.owner);
            }
            ReservationState::Attempted => {
                let _ = self
                    .queue
                    .lock()
                    .acknowledge_login_return(self.owner, Instant::now());
            }
            ReservationState::Resolved => {}
        }
    }
}
