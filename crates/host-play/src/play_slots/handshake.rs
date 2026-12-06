use std::cell::Cell;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use api::host_log;
use api::hostlog::{Category, Level};
use api::lifecycle::{IntentCommand, LoginRefusal};
use client::client::{Client, LoginError};
use host::login_queue::LoginBackoff;
use host::TitleWait;

use crate::play_login::{
    capture_login_authorization, configure_slot_world, drop_queue_place, enqueue_queue_place,
    granted_permit_world_is_current, plan_login_retry, publish_login_latched_from_arm,
    refresh_slot_world_preference, should_handshake, terminal_login_refusal, wait_for_permit,
    wait_for_transfer_response, GrantedReservation, PermitWait, RelogParkReason, SlotLogin,
};
use crate::play_status::{
    clear_startup_progress, lock_statuses, mark_login_started, publish_login_lowmem,
    record_login_error, set_startup_phase, StartupPhase,
};
use crate::public_worlds;
use crate::script_runtime::script_slot;

use super::session::sync_script_login;
use super::title::{show_title_message, title_frames};
use super::worker::{mark_startup_error, sync_offline_title_state, SlotThreadArgs};

/// Per-slot handshake backoff, world rotation, and title-wait state.
pub(super) struct SlotLoginState {
    pub(super) backoff: LoginBackoff,
    pub(super) world_round: Option<public_worlds::WorldRound>,
    pub(super) world_dirty: bool,
    pub(super) refresh_key: bool,
    pub(super) key_refreshed: bool,
    pub(super) last_relog_park: Option<RelogParkReason>,
    pub(super) title_wait: Option<TitleWait>,
}

/// Result of polling one title/login handshake step.
pub(super) enum HandshakeOutcome {
    Proceed { left_pump_to_log_in: bool },
    Continue,
    Stop,
}
impl SlotLoginState {
    pub(super) fn step_offline_and_handshake(
        &mut self,
        args: &SlotThreadArgs,
        username: &str,
        client: &mut Client,
    ) -> HandshakeOutcome {
        if !client.ingame {
            sync_offline_title_state(args, username);
            if !should_handshake(&args.arm, client.ingame) {
                let reason = args.arm.relog_park_reason();
                if self.last_relog_park != Some(reason) {
                    host_log!(
                        Category::Login,
                        Level::Info,
                        "relog decision park reason={reason}"
                    );
                    self.last_relog_park = Some(reason);
                }
                // No pending intent (title hold, latched logout, or a withdrawn
                // wait): the live title pump holds no FIFO place and publishes
                // no `k of n`.
                drop_queue_place(
                    &args.slot_queue,
                    &args.slot_statuses,
                    username,
                    args.arm.queue_owner,
                );
                publish_login_latched_from_arm(&args.slot_statuses, username, &args.arm);
            }
        }
        if !client.ingame && should_handshake(&args.arm, client.ingame) {
            return self.run_handshake(args, username, client);
        }
        // The pump's own frames take over the title from any wait.
        HandshakeOutcome::Proceed {
            left_pump_to_log_in: self.title_wait.take().is_some(),
        }
    }

    fn ensure_title_wait<'w>(
        slot: &'w mut Option<TitleWait>,
        args: &SlotThreadArgs,
    ) -> &'w mut TitleWait {
        slot.get_or_insert_with(|| {
            TitleWait::new(Some(Arc::clone(&args.slot_input)), args.slot_render.clone())
        })
    }

    fn run_handshake(
        &mut self,
        args: &SlotThreadArgs,
        username: &str,
        client: &mut Client,
    ) -> HandshakeOutcome {
        // A request raised after the observe armed this handshake must not
        // survive the ownership handoff and undo a later operator Logout.
        let _ = client.take_title_login_request();
        self.last_relog_park = None;
        Self::ensure_title_wait(&mut self.title_wait, args);
        // Leaving title park for handshake: refresh latch from the arm so an
        // explicit Log in cannot keep a stale TRUE from the last park publish
        // through queue/connect.
        publish_login_latched_from_arm(&args.slot_statuses, username, &args.arm);
        if self.world_round.is_some() && !self.refresh_world_preference(args, username) {
            return HandshakeOutcome::Continue;
        }
        let Some((login_command, login_world_generation)) =
            capture_login_authorization(&args.arm, client.ingame)
        else {
            return HandshakeOutcome::Continue;
        };
        // The slot can outlive a profile uid edit. Prepare the next handshake
        // and its queue accounting from the live identity; K4's publication
        // fence rejects an edit that races this snapshot.
        let uid = args.arm.uid.load(Ordering::Acquire);
        client.login_uid = uid;
        if self.world_dirty && !self.configure_public_world(args, username, client) {
            return HandshakeOutcome::Stop;
        }
        // Publish only the command that selected this world.
        args.arm.prepared();
        let permit = match self.wait_for_login_permit(args, username, uid, client) {
            Ok(permit) => permit,
            Err(outcome) => return outcome,
        };
        // Script demand may change during the FIFO wait. Reduce it without
        // replacing the captured authorization.
        sync_script_login(&args.arm, &args.slot_scripts, username);
        self.attempt_login(
            args,
            username,
            client,
            permit,
            (login_command, login_world_generation),
            &args.arm.login_password(),
        )
    }

    /// Refresh the selected world round from the live preference. `false`
    /// publishes the preference failure and holds login on error.
    fn refresh_world_preference(&mut self, args: &SlotThreadArgs, username: &str) -> bool {
        let Some(round) = self.world_round.as_mut() else {
            return true;
        };
        let worlds = args
            .connection
            .profile()
            .and_then(|p| p.public_worlds())
            .expect("public world round requires bound public worlds");
        match refresh_slot_world_preference(round, worlds, &args.arm) {
            Ok(true) => {
                self.world_dirty = true;
                self.refresh_key = false;
                self.key_refreshed = false;
                true
            }
            Ok(false) => true,
            Err(error) => {
                if let Some(row) = lock_statuses(&args.slot_statuses)
                    .iter_mut()
                    .find(|s| s.username == username)
                {
                    row.startup_phase = StartupPhase::Error;
                    row.startup_phase_started = Instant::now();
                    row.error = Some(format!("public world preference failed: {error}"));
                }
                args.arm.hold_login_on_error();
                false
            }
        }
    }

    /// Publish this slot's queue place and wait for its FIFO grant. An `Err`
    /// outcome ends the handshake without charging the attempt.
    fn wait_for_login_permit(
        &mut self,
        args: &SlotThreadArgs,
        username: &str,
        uid: i32,
        client: &mut Client,
    ) -> Result<GrantedReservation, HandshakeOutcome> {
        enqueue_queue_place(
            &args.slot_queue,
            &args.slot_statuses,
            username,
            uid,
            &args.arm,
        );
        #[cfg(test)]
        args.arm.panic_after_queue_for_test();
        if let Some(until) = args.arm.clean_release_admission_at(
            &client.config.host,
            client.config.port,
            Instant::now(),
        ) {
            args.slot_queue
                .lock()
                .defer_owner_until(args.arm.queue_owner, until);
        }
        host_log!(Category::Login, Level::Info, "relog decision wait queue");
        show_title_message(client, "", "Waiting to log in...");
        let wait = wait_for_permit(
            &args.slot_queue,
            &args.slot_statuses,
            username,
            uid,
            &args.arm,
            &mut title_frames(
                Self::ensure_title_wait(&mut self.title_wait, args),
                client,
                username,
                &args.slot_frame,
                None,
            ),
        );
        // The reservation is owned from the granting poll on: every
        // `continue`/`return` (or unwind) below that drops it unused gives the
        // grant back.
        let permit = match wait {
            PermitWait::Granted(permit) => permit,
            PermitWait::Cancelled => {
                return Err(if args.arm.stop.load(Ordering::Relaxed) {
                    HandshakeOutcome::Stop
                } else {
                    HandshakeOutcome::Continue
                });
            }
        };
        if !granted_permit_world_is_current(self.world_round.as_ref(), &args.arm) {
            drop(permit);
            // A returned grant must not immediately re-enter the queue while
            // the world preference stays mismatched.
            args.arm.wait_for_retry(
                Duration::from_millis(50),
                None,
                &mut title_frames(
                    Self::ensure_title_wait(&mut self.title_wait, args),
                    client,
                    username,
                    &args.slot_frame,
                    None,
                ),
            );
            return Err(HandshakeOutcome::Continue);
        }
        Ok(permit)
    }

    /// Run one login attempt on the granted permit: a refused publication
    /// parks for retry, and a transport failure records the error.
    fn attempt_login(
        &mut self,
        args: &SlotThreadArgs,
        username: &str,
        client: &mut Client,
        mut permit: GrantedReservation,
        (login_command, login_world_generation): (IntentCommand, u64),
        password: &str,
    ) -> HandshakeOutcome {
        let reconnect = args.arm.reconnects();
        host_log!(
            Category::Login,
            Level::Info,
            "relog decision attempt reconnect={reconnect}"
        );
        // An in-world reconnect is only a server-side socket swap: it retains
        // the old mode and tabs. Only a clean logout permits the queued mode
        // to apply at this handshake.
        if args.arm.login_applies_memory() {
            if let Some(lowmem) = args.arm.lowmem_handshake() {
                if !client.configure_login_memory(lowmem) {
                    host_log!(
                        Category::Login,
                        Level::Warn,
                        "login memory configuration refused"
                    );
                }
            }
        }
        let handshake_lowmem = client.config.lowmem;
        // Publication is still an unused permit. A Logout or Stop before it
        // must not charge start spacing or UID/IP TTLs.
        let hold = Cell::new(None);
        let Some(login) = permit.attempt(
            |cancel| {
                args.arm
                    .begin_attempt(login_command, login_world_generation, cancel)
            },
            |deadline, cancel| {
                mark_login_started(&args.slot_statuses, username);
                let (result, server_hold) = SlotLogin {
                    client,
                    arm: &args.arm,
                    command: login_command,
                    world_generation: login_world_generation,
                    username,
                    password,
                    reconnect,
                    backoff: &self.backoff,
                }
                .run(deadline, cancel, no_login_hold_after_return);
                hold.set(server_hold);
                result
            },
            |_| hold.get(),
        ) else {
            args.arm.clear_unused_attempt();
            drop(permit);
            // Refusal returns the unused grant before a bounded park; a stable
            // stale capture cannot spin the queue.
            args.arm.wait_for_retry(
                Duration::from_millis(50),
                None,
                &mut title_frames(
                    Self::ensure_title_wait(&mut self.title_wait, args),
                    client,
                    username,
                    &args.slot_frame,
                    None,
                ),
            );
            return HandshakeOutcome::Continue;
        };
        match login {
            Ok(false) => HandshakeOutcome::Continue,
            Ok(true) => {
                show_title_message(client, "", "");
                self.backoff.reset();
                if let Some(round) = self.world_round.as_mut() {
                    round.reset();
                }
                self.key_refreshed = false;
                publish_login_lowmem(&args.slot_statuses, username, handshake_lowmem);
                set_startup_phase(&args.slot_statuses, username, StartupPhase::LoadingScene);
                host_log!(Category::Login, Level::Info, "handshake ok");
                HandshakeOutcome::Proceed {
                    left_pump_to_log_in: self.title_wait.take().is_some(),
                }
            }
            Err(e) => {
                self.handle_login_failure(
                    args,
                    username,
                    client,
                    &e,
                    (login_command, login_world_generation),
                );
                HandshakeOutcome::Continue
            }
        }
    }

    fn configure_public_world(
        &mut self,
        args: &SlotThreadArgs,
        username: &str,
        client: &mut Client,
    ) -> bool {
        let round = self.world_round.as_ref().expect("public world round");
        let profile = args.connection.profile().expect("bound server profile");
        let worlds = profile.public_worlds().expect("bound public worlds");
        let world = &worlds.worlds[round.index];
        let configured = if profile.selection().login_key.is_served() {
            configure_slot_world(client, world, self.refresh_key, &args.arm.stop)
        } else {
            let modulus = match &profile.selection().login_key {
                crate::LoginKey::Inline { modulus, .. } => modulus.clone(),
                _ => profile.client().rsa_modulus().to_owned(),
            };
            client.set_public_world(&world.host, world.port, world.node_id, &modulus)
        };
        if let Err(error) = configured {
            if args.arm.stop.load(Ordering::Relaxed) {
                return false;
            }
            mark_startup_error(
                &args.slot_statuses,
                username,
                format!("public world login configuration failed: {error}"),
            );
            clear_startup_progress(&args.slot_statuses, username);
            return false;
        }
        if let Some(slot) = script_slot(&args.slot_scripts, username) {
            slot.lock()
                .expect("slot mutex poisoned")
                .pair_world_changed(&client.config.host, client.config.port);
        }
        if args.arm.stop.load(Ordering::Relaxed) {
            return false;
        }
        if let Some(row) = lock_statuses(&args.slot_statuses)
            .iter_mut()
            .find(|s| s.username == username)
        {
            row.world = Some(world.number);
        }
        // The next session to log in is bound to this world.
        args.arm.note_configured_world(world.number);
        host_log!(
            Category::Login,
            Level::Info,
            "world w{} {}:{} node {}",
            world.number,
            world.host,
            world.port,
            world.node_id
        );
        self.world_dirty = false;
        self.refresh_key = false;
        true
    }

    fn handle_login_failure(
        &mut self,
        args: &SlotThreadArgs,
        username: &str,
        client: &mut Client,
        error: &LoginError,
        (login_command, login_world_generation): (IntentCommand, u64),
    ) {
        let wait_frames = Self::ensure_title_wait(&mut self.title_wait, args);
        let terminal = terminal_login_refusal(error, client.revision());
        if terminal.is_none() {
            show_title_message(client, &error.mes1, &error.mes2);
        }
        let transfer_countdown = Cell::new(None);
        if wait_for_transfer_response(
            error,
            &args.arm,
            &args.slot_statuses,
            username,
            &transfer_countdown,
            &mut title_frames(
                wait_frames,
                client,
                username,
                &args.slot_frame,
                Some((&transfer_countdown, &error.mes1)),
            ),
        )
        .is_some()
        {
            return;
        }
        if !args
            .arm
            .login_attempt_is_current(login_command, login_world_generation)
        {
            return;
        }
        if let Some(refusal) = terminal {
            self.apply_login_refusal(
                args,
                username,
                client,
                error,
                refusal,
                (login_command, login_world_generation),
            );
            return;
        }
        self.record_and_retry_login_failure(
            args,
            username,
            client,
            error,
            (login_command, login_world_generation),
        );
    }

    fn apply_login_refusal(
        &mut self,
        args: &SlotThreadArgs,
        username: &str,
        client: &mut Client,
        error: &LoginError,
        refusal: LoginRefusal,
        (login_command, login_world_generation): (IntentCommand, u64),
    ) {
        if args
            .arm
            .hold_login_on_server_refusal(login_command, login_world_generation, refusal)
        {
            let title = format!("Login stopped (code {})", refusal.code());
            show_title_message(client, &title, refusal.explanation());
            record_login_error(&args.slot_statuses, username, error, Some(refusal));
            if refusal == LoginRefusal::RevisionCacheOrRsaMismatch {
                self.mark_revision_cache_refusal(args);
            }
        }
    }

    fn mark_revision_cache_refusal(&mut self, args: &SlotThreadArgs) {
        if let Some(round) = self.world_round.as_ref() {
            if let Some(worlds) = args.connection.profile().and_then(|p| p.public_worlds()) {
                public_worlds::mark_modulus_stale(&worlds.worlds[round.index].host);
            }
            self.refresh_key = true;
            self.world_dirty = true;
            self.key_refreshed = false;
        }
    }

    fn record_and_retry_login_failure(
        &mut self,
        args: &SlotThreadArgs,
        username: &str,
        client: &mut Client,
        error: &LoginError,
        (login_command, login_world_generation): (IntentCommand, u64),
    ) {
        record_login_error(&args.slot_statuses, username, error, None);
        if let Some(delay) = args.arm.defer_clean_release_at(
            error,
            login_command,
            &client.config.host,
            client.config.port,
            Instant::now(),
        ) {
            host_log!(
                Category::Login,
                Level::Info,
                "relog decision release_wait_ms={} code=5; rejoining login queue",
                delay.as_millis()
            );
            return;
        }
        let worlds = args.connection.profile().and_then(|p| p.public_worlds());
        let plan = plan_login_retry(
            error,
            self.world_round
                .as_mut()
                .map(|round| (round, &**worlds.expect("bound public worlds"))),
            (&client.config.host, client.config.port),
            &mut self.backoff,
            rand_core::RngCore::next_u32(&mut rand_core::OsRng),
        );
        if let Some(receipt) = plan.world_full {
            host_log!(Category::Login, Level::Warn, "{receipt}");
        }
        if plan.switch_world {
            self.world_dirty = true;
            self.key_refreshed = false;
        }
        // Auto world rotation: straight back into the paced queue for the next
        // world.
        let Some(retry) = plan.wait else {
            return;
        };
        if self.world_round.is_some()
            && public_worlds::refresh_after_login_error(error.code, &mut self.key_refreshed)
        {
            self.refresh_key = true;
            self.world_dirty = true;
        }
        host_log!(
            Category::Login,
            Level::Info,
            "relog decision wait backoff_ms={} code={}",
            retry.as_millis(),
            error.code
        );
        let wait_frames = Self::ensure_title_wait(&mut self.title_wait, args);
        args.arm.wait_for_retry(
            retry,
            Some((login_command, login_world_generation)),
            &mut title_frames(wait_frames, client, username, &args.slot_frame, None),
        );
    }
}

/// The attempt's server-hold callback: the hold is captured in the login
/// closure, so the acknowledgement reads nothing from the client.
fn no_login_hold_after_return(_: &Client) {}
