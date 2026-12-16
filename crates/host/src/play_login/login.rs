//! The client session a slot runs: the login handshake, the session exit it
//! observes, and the title-screen guard for a slot that is not logged in.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::login_queue::LoginBackoff;
use api::host_log;
use api::hostlog::{Category, Level};
use api::lifecycle::{Intent, IntentCommand, LoginRefusal, WorldChoice as IntentWorldChoice};
use client_adapter::client_types::LoginError;
use client_adapter::config::IfType;
use client_adapter::io::client_stream::LoginCancel;
use client_adapter::Client;
use client_adapter::ClientRevision;
use vault::Profile;

use crate::public_worlds;

use super::*;
pub(crate) fn sync_profile_arm(arm: &SlotArm, profile: &Profile) {
    arm.sync_login_identity(profile.uid, &profile.password);
    arm.random_events
        .store(profile.settings.random_events, Ordering::Relaxed);
    arm.lamp_auto
        .store(profile.settings.lamp_auto, Ordering::Relaxed);
    (*arm.lamp_skill.lock().expect("lamp_skill mutex poisoned"))
        .clone_from(&profile.settings.lamp_skill);
    *arm.random_event_policies
        .lock()
        .expect("random_event_policies mutex poisoned") =
        profile.settings.random_event_policies.clone();
    arm.set_cure_poison(profile.settings.survival.cure_poison);
    arm.post_intent(Intent::WorldPreference(match profile.settings.world {
        Some(number) => IntentWorldChoice::World(number),
        None => IntentWorldChoice::Automatic,
    }));
}

/// Whether the slot may start a login handshake: on the title (not ingame)
/// and the arm wants a login that is not latched by an intentional logout.
pub(crate) fn should_handshake(arm: &SlotArm, ingame: bool) -> bool {
    arm.login_command(ingame).is_some()
}

/// Capture the command and world fence together before resolution/queue
/// admission. A subsequent Logout→Login cannot authorize this old attempt.
pub(crate) fn capture_login_authorization(
    arm: &SlotArm,
    ingame: bool,
) -> Option<(IntentCommand, u64)> {
    let lifecycle = arm.lifecycle.lock();
    lifecycle
        .mailbox
        .login_command(ingame)
        .filter(|_| !arm.stop.load(Ordering::Acquire))
        .map(|command| (command, lifecycle.mailbox.snapshot().world_generation()))
}

/// A profile edit can land while this slot waits in the FIFO. `false`: the
/// caller drops its unused grant so the next pass can configure the new
/// endpoint before the socket handshake starts.
pub(crate) fn granted_permit_world_is_current(
    round: Option<&public_worlds::WorldRound>,
    arm: &SlotArm,
) -> bool {
    round.is_none_or(|round| round.preference() == arm.world_choice())
}

/// The shared hold a response 16 (too many login attempts) puts on every
/// sibling's next attempt: this slot's next throttle delay, which its own
/// retry wait then takes ([`login_retry_wait`]).
pub(crate) fn server_hold<T>(
    result: &Result<T, LoginError>,
    backoff: &LoginBackoff,
) -> Option<Duration> {
    match result {
        Err(error) if error.code == 16 => Some(backoff.next_throttle_delay()),
        _ => None,
    }
}

/// Map terminal refusals only for the engine tables with measured semantics.
/// Transport failures and revision 377 keep their existing handling.
pub(crate) fn terminal_login_refusal(
    error: &LoginError,
    revision: ClientRevision,
) -> Option<LoginRefusal> {
    if error.transport.is_some() || !matches!(revision, ClientRevision::R274 | ClientRevision::R289)
    {
        return None;
    }
    let code = u8::try_from(error.code).ok()?;
    Some(match code {
        3 => LoginRefusal::InvalidCredentials,
        4 => LoginRefusal::AccountBanned,
        6 => LoginRefusal::RevisionCacheOrRsaMismatch,
        11 => LoginRefusal::IpBanOrSaveRefusal,
        12 => LoginRefusal::MembersWorldRequired,
        13 => LoginRefusal::PlayerSaveRejected,
        17 => LoginRefusal::MembersAreaOnFreeWorld,
        1 | 5 | 7 | 8 | 9 | 14 | 16 | 21 => return None,
        code => LoginRefusal::Unsupported { code },
    })
}

/// Release today's ClientStream before the queue acknowledges retirement.
/// A successful-but-stale login has installed an in-game session; a refused
/// login may also have retained a stream despite never owning a session.
pub(crate) fn close_login_transport(client: &mut Client) {
    if client.ingame {
        client.logout();
    } else if let Some(mut stream) = client.stream.take() {
        stream.close();
    }
}

/// The single current-transport login return path. It retains the raw server
/// response for the shared hold and releases non-session sockets before the
/// caller acknowledges the queue's retiring flight.
pub(crate) struct SlotLogin<'a> {
    pub client: &'a mut Client,
    pub arm: &'a SlotArm,
    pub command: IntentCommand,
    pub world_generation: u64,
    pub username: &'a str,
    pub password: &'a str,
    pub reconnect: bool,
    pub backoff: &'a LoginBackoff,
}

impl SlotLogin<'_> {
    pub(crate) fn run(
        self,
        deadline: Instant,
        cancel: LoginCancel,
        after_return: impl FnOnce(&Client),
    ) -> (Result<bool, LoginError>, Option<Duration>) {
        if cancel.is_cancelled()
            || !self
                .arm
                .login_attempt_is_current(self.command, self.world_generation)
        {
            self.arm.finish_attempt(
                self.command,
                self.world_generation,
                deadline,
                &cancel,
                &Ok(()),
            );
            return (Ok(false), None);
        }
        self.client.set_login_deadline(deadline);
        self.client.set_login_cancel(cancel.clone());
        let result = {
            #[cfg(feature = "lockstep")]
            let _lockstep_drive = crate::lockstep::login_drive();
            self.client
                .login(self.username, self.password, self.reconnect)
        };
        let hold = server_hold(&result, self.backoff);
        after_return(self.client);
        let current = self.arm.finish_attempt(
            self.command,
            self.world_generation,
            deadline,
            &cancel,
            &result,
        );
        if !current || result.is_err() {
            close_login_transport(self.client);
        }
        if !current {
            (Ok(false), hold)
        } else {
            (result.map(|()| true), hold)
        }
    }
}

/// Reduce the client's exit reason before any slot boundary retires its
/// session. The observer and the per-frame flag probe may both see the exit,
/// but `take_session_exit_reason` gives exactly one of them the fact.
pub(crate) fn observe_client_session_exit(client: &mut Client, arm: &SlotArm) {
    if let Some(reason) = client.take_session_exit_reason() {
        let cause = client_adapter::classify_session_end(&reason);
        let (stopping, latch, repeat) = arm.observe_client_exit(
            cause,
            client.session_resumable(),
            &client.config.host,
            client.config.port,
            Instant::now(),
        );
        match (stopping, latch) {
            (true, _) => {}
            (false, Some(LoginLatchReason::OperatorLogout)) => {
                host_log!(
                    Category::Lifecycle,
                    Level::Info,
                    "session exit reason=operator_logout transport={reason}"
                );
            }
            (false, _) => {
                host_log!(
                    Category::Lifecycle,
                    Level::Warn,
                    "session exit reason={reason}"
                );
                if let Some(record) = repeat {
                    if record.latched {
                        host_log!(
                            Category::Login,
                            Level::Warn,
                            "relog decision repeat_guard count={} window_s={}",
                            record.count,
                            UNEXPECTED_LOGOUT_WINDOW.as_secs()
                        );
                    } else {
                        host_log!(
                            Category::Login,
                            Level::Info,
                            "unexpected logout count={} window_s={}",
                            record.count,
                            UNEXPECTED_LOGOUT_WINDOW.as_secs()
                        );
                    }
                }
            }
        }
    }
}

/// Per-frame arm handling in the 20 ms body: press the CC_LOGOUT iface when
/// the panel armed a logout on an ingame slot, then report whether the
/// thread must stop (rail ✕). Probe order: logout press returns `false`
/// (keep running until `!ingame`); only then may `stop` end the body. The
/// press is the only place a clean logout can go out while the slot is
/// inside [`Host::run_client`].
pub(crate) fn tick_flags(
    client: &mut Client,
    ifaces: &[Option<Box<IfType>>],
    arm: &SlotArm,
) -> bool {
    observe_client_session_exit(client, arm);
    if let Some(command) = arm.logout_command(client.ingame) {
        if !client_adapter::logout(client, ifaces) {
            return arm.stop.load(Ordering::Relaxed);
        }
        arm.acknowledge_logout(command);
        return false;
    }
    arm.stop.load(Ordering::Relaxed)
}
