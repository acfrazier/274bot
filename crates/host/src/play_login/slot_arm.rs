//! The per-slot control arm: the panel and scripts post intents to it, and
//! read its login, world and cure state.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;

use api::identity::SlotKeyMinter;
use api::lifecycle::{
    Intent, LoginHold, LoginIntent, LoginLatch, LoginRefusal, MemoryMode, PostReceipt,
    SessionEventOut,
};
use vault::RandomEventPolicy;

use super::lifecycle::SlotLifecycle;
use crate::SharedMutex;

#[cfg(test)]
use super::lifecycle::{K4CancelGuard, RetryRaceGate, WorkerQueuePanicGate, WorkerStartGate};
use super::*;
static NEXT_SLOT_KEY: SlotKeyMinter = SlotKeyMinter::new();

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static ARMS_MINTED_ON_THREAD: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Per-slot control arm. The panel flips these to make a slot sit on the
/// title screen (no handshake) until login is armed, request a clean IF
/// logout, or stop the thread. A `None` arm at spawn means CLI/e2e: the
/// slot logs in immediately.
pub struct SlotArm {
    /// The profile uid this arm controls. Device UIDs are throttle keys, not
    /// queue identities; each worker gets a process-unique owner below.
    pub uid: AtomicI32,
    /// Process-unique FIFO identity. Device UIDs are not unique account
    /// identities and are used only for server throttle accounting.
    pub(crate) queue_owner: u64,
    pub(crate) lifecycle: parking_lot::Mutex<SlotLifecycle>,
    /// Only isolated lock-order tests watch token state; another thread may
    /// legitimately fire a previously collected token while this arm is locked.
    #[cfg(test)]
    pub(crate) assert_cancel_order: AtomicBool,
    /// Pump shutdown signal, derived from the mailbox's terminal command.
    /// The legacy client startup and render loops read this atomic directly.
    pub stop: Arc<AtomicBool>,
    /// The script on this slot joined a team: set by its first `Join`, cleared
    /// when the hub no longer holds the account. Solo slots keep it false and
    /// never touch the team hub.
    pub(crate) team_tracked: AtomicBool,
    /// The script runtime generation that joined: a run with another
    /// generation never reads or keeps that membership.
    pub(crate) team_run: AtomicU64,
    /// Live guardian toggle (`ProfileSettings.random_events`). Mirrored
    /// from the vault on spawn and by panel/TUI settings writes so a
    /// toggle-off never acts/holds without a respawn.
    pub random_events: Arc<AtomicBool>,
    /// Live lamp auto-use toggle (`ProfileSettings.lamp_auto`).
    pub lamp_auto: Arc<AtomicBool>,
    /// Live lamp skill choice (`ProfileSettings.lamp_skill`).
    pub lamp_skill: Arc<SharedMutex<String>>,
    /// Live per-event Guardian policies, mirrored from profile saves.
    pub random_event_policies: Arc<SharedMutex<BTreeMap<String, RandomEventPolicy>>>,
    /// Live Cure poison policy as its mirrored byte
    /// ([`script::survival::CurePoison::to_byte`]): 0 is the default, cure
    /// when needed. Mirrored from the vault on spawn and by settings
    /// writes, and read once per frame into the posted script bundle, so
    /// a settings change reaches a running slot within one frame. The
    /// `Arc` is one 24-byte allocation per slot, made at slot creation.
    pub cure_poison: Arc<AtomicU8>,
    /// The Guardian's Fight, as the slot loop and the claim source share it
    /// within one frame: the child's token and gate, and the escape walk the
    /// Guardian stages for the slot observation to send.
    pub(crate) fight: crate::play_fight::FightPort,
    /// The password the next handshake sends. Set from the profile at spawn
    /// and by [`crate::Play::remember_profile`], so a saved password change
    /// reaches a running worker's next login without a respawn. Private: it
    /// never appears in Debug output or logs.
    pub(crate) password: parking_lot::Mutex<Arc<str>>,
    pub(crate) retry_wake: parking_lot::Condvar,
    /// Test seam for worker lifecycle cases whose subject starts at the
    /// login queue, after unrelated asset initialization.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) bypass_asset_startup: AtomicBool,
    /// Deterministic worker-entry gate for lifecycle race regressions.
    #[cfg(test)]
    pub(crate) worker_start_gate: parking_lot::Mutex<Option<WorkerStartGate>>,
    /// One-shot gates around the retry-wait race boundary.
    #[cfg(test)]
    pub(crate) retry_wait_gate: parking_lot::Mutex<Option<RetryRaceGate>>,
    #[cfg(test)]
    pub(crate) retry_wait_timeout: parking_lot::Mutex<Option<Duration>>,
    #[cfg(test)]
    pub(crate) stop_cleanup_signal: parking_lot::Mutex<Option<std::sync::mpsc::Sender<()>>>,
    /// Deterministic panic after FIFO publication, used to prove the
    /// worker-scope retirement guard.
    #[cfg(test)]
    pub(crate) worker_queue_panic_gate: parking_lot::Mutex<Option<WorkerQueuePanicGate>>,
}

/// The live toggles a slot shares with the panel and the vault, at their
/// spawn defaults.
pub(crate) struct LiveSettings {
    pub(crate) random_events: Arc<AtomicBool>,
    pub(crate) lamp_auto: Arc<AtomicBool>,
    pub(crate) lamp_skill: Arc<SharedMutex<String>>,
    pub(crate) random_event_policies: Arc<SharedMutex<BTreeMap<String, RandomEventPolicy>>>,
    pub(crate) cure_poison: Arc<AtomicU8>,
}

impl LiveSettings {
    pub(crate) fn defaults() -> Self {
        Self {
            random_events: Arc::new(AtomicBool::new(true)),
            lamp_auto: Arc::new(AtomicBool::new(true)),
            lamp_skill: Arc::new(SharedMutex::new("strength".to_string())),
            random_event_policies: Arc::new(SharedMutex::new(BTreeMap::new())),
            cure_poison: Arc::new(AtomicU8::new(
                script::survival::CurePoison::WhenNeeded.to_byte(),
            )),
        }
    }
}

impl SlotArm {
    pub fn new(uid: i32, want_login: bool) -> Arc<Self> {
        let slot = NEXT_SLOT_KEY.mint().expect("slot identity exhausted");
        #[cfg(any(test, feature = "test-support"))]
        ARMS_MINTED_ON_THREAD.with(|minted| minted.set(minted.get() + 1));
        let live = LiveSettings::defaults();
        Arc::new(Self {
            uid: AtomicI32::new(uid),
            queue_owner: slot.incarnation().get(),
            lifecycle: parking_lot::Mutex::new(SlotLifecycle::new(slot, want_login)),
            #[cfg(test)]
            assert_cancel_order: AtomicBool::new(false),
            stop: Arc::new(AtomicBool::new(false)),
            team_tracked: AtomicBool::new(false),
            team_run: AtomicU64::new(0),
            random_events: live.random_events,
            lamp_auto: live.lamp_auto,
            lamp_skill: live.lamp_skill,
            random_event_policies: live.random_event_policies,
            cure_poison: live.cure_poison,
            fight: crate::play_fight::FightPort::default(),
            password: parking_lot::Mutex::new(Arc::from("")),
            retry_wake: parking_lot::Condvar::new(),
            #[cfg(any(test, feature = "test-support"))]
            bypass_asset_startup: AtomicBool::new(false),
            #[cfg(test)]
            worker_start_gate: parking_lot::Mutex::new(None),
            #[cfg(test)]
            retry_wait_gate: parking_lot::Mutex::new(None),
            #[cfg(test)]
            retry_wait_timeout: parking_lot::Mutex::new(None),
            #[cfg(test)]
            stop_cleanup_signal: parking_lot::Mutex::new(None),
            #[cfg(test)]
            worker_queue_panic_gate: parking_lot::Mutex::new(None),
        })
    }

    /// Enter the spawned worker at the queue/login seam. Production slots
    /// always run the complete asset startup.
    #[cfg(any(test, feature = "test-support"))]
    pub fn bypass_asset_startup_for_test(&self) {
        self.bypass_asset_startup.store(true, Ordering::Relaxed);
    }

    /// Slot keys [`Self::new`] minted on this thread. Tests use it to prove a
    /// path mints none; other test threads' arms do not count.
    #[cfg(any(test, feature = "test-support"))]
    pub fn minted_on_thread_for_test() -> u64 {
        ARMS_MINTED_ON_THREAD.with(std::cell::Cell::get)
    }

    /// Apply one frozen row and fire its cancellation effect outside K4.
    pub fn post_intent(&self, row: Intent) -> Option<PostReceipt> {
        let (receipt, cancel) = {
            #[cfg(test)]
            let mut lifecycle = K4CancelGuard::new(
                self.lifecycle.lock(),
                self.assert_cancel_order.load(Ordering::Relaxed),
            );
            #[cfg(not(test))]
            let mut lifecycle = self.lifecycle.lock();
            let receipt = match lifecycle.mailbox.post(row) {
                Ok(receipt) => receipt,
                Err(api::lifecycle::MailboxError::Closed) => return None,
                Err(error) => panic!("slot intent generation exhausted: {error}"),
            };
            #[cfg(all(
                feature = "scenario-luau",
                any(feature = "live-harness", feature = "test-support")
            ))]
            if !matches!(
                row,
                Intent::ScriptNeedsSession(_)
                    | Intent::MemoryMode(_)
                    | Intent::WorldPreference(_)
                    | Intent::AutoLogin(_)
            ) {
                lifecycle.file_logout_sent = None;
                lifecycle.file_logout_clean = false;
            }
            let invalidated = receipt.invalidated_attempt();
            if invalidated {
                lifecycle.clean_exit = None;
                lifecycle.last_queue = None;
            }
            if row == Intent::Login {
                lifecycle.unexpected_logout_times = [None; UNEXPECTED_LOGOUT_THRESHOLD];
            }
            if matches!(row, Intent::RemoveSlot | Intent::ProcessShutdown) {
                self.stop.store(true, Ordering::Release);
            }
            lifecycle.slot_event(SessionEventOut::IntentApplied {
                generation: receipt.generation(),
            });
            let cancel = invalidated.then(|| lifecycle.attempt.clone()).flatten();
            (receipt, cancel)
        };
        if let Some(cancel) = cancel {
            cancel.cancel();
        }
        self.retry_wake.notify_all();
        Some(receipt)
    }

    pub fn arm_explicit_login(&self) {
        self.post_intent(Intent::Login);
    }

    pub fn request_logout(&self) {
        self.post_intent(Intent::Logout);
    }

    pub fn request_relog(&self) {
        self.post_intent(Intent::RelogNow);
    }

    pub fn switch_world(&self, number: u16) {
        self.post_intent(Intent::SwitchWorld(number));
    }

    pub fn hold_logged_out(&self) {
        self.post_intent(Intent::HoldLoggedOut);
    }

    pub fn wants_login(&self) -> bool {
        self.lifecycle.lock().mailbox.snapshot().login() != LoginIntent::Withdrawn
    }

    pub fn wants_logout(&self) -> bool {
        self.lifecycle.lock().mailbox.snapshot().logout_wanted()
    }

    pub fn login_latched(&self) -> bool {
        self.lifecycle.lock().mailbox.snapshot().latch().is_some()
    }

    pub fn login_latch_reason(&self) -> Option<LoginLatchReason> {
        self.lifecycle
            .lock()
            .mailbox
            .snapshot()
            .latch()
            .map(|reason| match reason {
                LoginLatch::OperatorLogout => LoginLatchReason::OperatorLogout,
                LoginLatch::PersistedLogout => LoginLatchReason::PersistedLogout,
                LoginLatch::RepeatGuard {
                    count,
                    window_seconds,
                } => LoginLatchReason::RepeatedUnexpectedLogouts {
                    count,
                    window_seconds,
                },
            })
    }

    pub fn set_lowmem_handshake(&self, lowmem: bool) {
        self.post_intent(Intent::MemoryMode(if lowmem {
            MemoryMode::Low
        } else {
            MemoryMode::High
        }));
    }

    pub fn lowmem_handshake(&self) -> Option<bool> {
        self.lifecycle
            .lock()
            .mailbox
            .snapshot()
            .memory()
            .map(|mode| mode == MemoryMode::Low)
    }

    pub fn login_applies_memory(&self) -> bool {
        self.lifecycle.lock().mailbox.login_applies_memory()
    }

    pub fn reconnects(&self) -> bool {
        self.lifecycle.lock().mailbox.reconnects()
    }

    pub fn auto_login(&self) -> bool {
        self.lifecycle.lock().mailbox.snapshot().auto_login()
    }

    pub(crate) fn take_logout_work_reset(&self) -> bool {
        self.lifecycle.lock().mailbox.take_work_reset()
    }

    pub fn set_auto_login(&self, enabled: bool) {
        self.post_intent(Intent::AutoLogin(enabled));
    }

    /// Mirror a durable Cure poison write onto this arm. The next frame
    /// the slot observes posts the new policy to its script.
    pub fn set_cure_poison(&self, policy: vault::CurePoison) {
        let policy = match policy {
            vault::CurePoison::WhenNeeded => script::survival::CurePoison::WhenNeeded,
            vault::CurePoison::Always => script::survival::CurePoison::Always,
            vault::CurePoison::Never => script::survival::CurePoison::Never,
        };
        self.cure_poison.store(policy.to_byte(), Ordering::Relaxed);
    }

    /// The Cure poison policy this arm currently mirrors.
    pub fn cure_poison(&self) -> script::survival::CurePoison {
        script::survival::CurePoison::from_byte(self.cure_poison.load(Ordering::Relaxed))
    }

    pub fn withdraw_login(&self) {
        self.post_intent(Intent::WithdrawLogin);
    }

    pub fn login_wanted(&self) -> bool {
        self.lifecycle.lock().mailbox.snapshot().login_wanted()
            && !self.stop.load(Ordering::Acquire)
    }

    pub fn login_held_by_error(&self) -> bool {
        self.lifecycle.lock().mailbox.snapshot().error_hold()
    }

    pub fn login_refusal(&self) -> Option<LoginRefusal> {
        let snapshot = self.lifecycle.lock().mailbox.snapshot();
        if snapshot.latch().is_some() {
            return None;
        }
        match snapshot.login_hold() {
            Some(LoginHold::ServerRefusal(refusal)) => Some(refusal),
            Some(LoginHold::WorldPreference) | None => None,
        }
    }

    pub fn lifetime_id(&self) -> u64 {
        self.queue_owner
    }

    /// The incarnation of this arm's slot key, the one its session gate keys
    /// on. The slot's script binds to it, so the two can never disagree.
    pub(crate) fn slot_incarnation(&self) -> u64 {
        self.slot().incarnation().get()
    }

    pub(crate) fn login_password(&self) -> Arc<str> {
        Arc::clone(&self.password.lock())
    }

    #[cfg(test)]
    pub(crate) fn wait_worker_start_for_test(&self) -> Option<std::sync::mpsc::Sender<()>> {
        let (entered, release, published) = self.worker_start_gate.lock().take()?;
        entered.send(()).unwrap();
        release.recv().unwrap();
        Some(published)
    }

    #[cfg(test)]
    pub(crate) fn panic_after_queue_for_test(&self) {
        let gate = self.worker_queue_panic_gate.lock().take();
        if let Some((entered, release)) = gate {
            entered.send(()).unwrap();
            release.recv().unwrap();
            panic!("synthetic queued worker panic");
        }
    }

    #[cfg(test)]
    pub(crate) fn signal_stop_cleanup_for_test(&self) {
        let signal = self.stop_cleanup_signal.lock().take();
        if let Some(signal) = signal {
            signal.send(()).unwrap();
        }
    }
}
