//! Shared [`NeuralCombatHub`] coordinating per-slot [`NeuralCombatDriver`] sessions across
//! [`crate::Play`] worker threads with one shared [`NeuralPolicyCache`] and cached
//! [`FriendlySet`] snapshots (`0` steady-state heap allocations per tick).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use api::game_data::SelectedGameData;
use api::host_log;
use api::hostlog::{Category, Level};
use api::local_state::StoreVersion;
use api::random::FightToken;
use api::snapshot::GameSnapshot;
use client_adapter::Client;
use nav_planner::world::NavWorld;
use script::combat::CombatTables;
use script::native::ActionError;
use script::neural_combat::{NeuralCombatConfig, NeuralCombatStopReason, NeuralOutcome};
use script::team::TeamHub;

use crate::friendly::{FriendlyRegistry, FriendlySet};
use crate::local_state::Preferences;
use crate::lockstep_gym::{GymAction, Xorshift64};

use super::{NeuralCombatDriver, NeuralCombatError, NeuralCombatStepOutcome, NeuralPolicyCache};

/// Read-only status projection of a slot's neural combat session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NeuralCombatSlotStatus {
    /// True while the session is actively stepping on each server tick.
    pub running: bool,
    /// Number of game ticks dispatched so far.
    pub ticks_elapsed: u32,
    /// Most recent 5-head action dispatched.
    pub last_action: Option<GymAction>,
    /// Most recent critic value estimate $V(s_t)$.
    pub last_value: Option<f32>,
    /// Terminal stop reason once finished (`None` while running).
    pub stop_reason: Option<NeuralCombatStopReason>,
    /// Loaded checkpoint format tag (`"RLG2"` or `"RLG1"`).
    pub policy_format: &'static str,
}

struct CachedFriendly {
    stamp: (u64, Option<StoreVersion>, u64),
    set: FriendlySet,
}

struct SlotSession {
    driver: NeuralCombatDriver,
    rng: Xorshift64,
    cached_friendly: Option<CachedFriendly>,
    /// The `api.combat.neural` request that started this session, until its end is reported.
    script_token: Option<u64>,
    /// Why the session stopped on its own error rather than a stop condition.
    failure: Option<String>,
}

struct GuardianSession {
    token: FightToken,
    session: SlotSession,
}

/// How a Guardian-owned neural combat session ended, for the slot's Guardian child.
pub(crate) struct GuardianReport {
    pub(crate) token: FightToken,
    pub(crate) outcome: NeuralOutcome,
}

#[derive(Default)]
struct HubSessions {
    slots: HashMap<String, SlotSession>,
    guardian: HashMap<String, GuardianSession>,
}

/// How a script-owned session ended, for the script's seat.
pub(crate) struct ScriptReport {
    pub(crate) token: u64,
    pub(crate) outcome: NeuralOutcome,
    pub(crate) ticks: u32,
    pub(crate) error: Option<String>,
}

impl SlotSession {
    fn status(&self) -> NeuralCombatSlotStatus {
        NeuralCombatSlotStatus {
            running: self.driver.stop_reason().is_none(),
            ticks_elapsed: self.driver.ticks_elapsed(),
            last_action: self.driver.last_action(),
            last_value: self.driver.last_value(),
            stop_reason: self.driver.stop_reason(),
            policy_format: self.driver.policy_handle().policy().format_tag(),
        }
    }

    fn refresh_friendly<'a>(
        cached: &'a mut Option<CachedFriendly>,
        account: &str,
        registry: &FriendlyRegistry,
        preferences: Option<&Preferences>,
        teams: &TeamHub,
    ) -> &'a FriendlySet {
        let pref_ver = preferences
            .and_then(|prefs| prefs.snapshot().ok())
            .map(|snap| snap.version());
        let stamp = (registry.generation(), pref_ver, teams.generation());
        let needs_rebuild = cached.as_ref().is_none_or(|c| c.stamp != stamp);
        if needs_rebuild {
            let team_members = teams.roster_members(account).unwrap_or_default();
            let store_cfg = preferences.and_then(|prefs| prefs.friendly_targets().ok());
            let set = registry.build_set(store_cfg.as_ref(), &team_members);
            *cached = Some(CachedFriendly { stamp, set });
        }
        &cached.as_ref().expect("friendly cache populated").set
    }
}

/// Collaborators borrowed by a slot worker thread when stepping its neural combat driver.
pub(crate) struct NeuralSlotTickEnv<'a> {
    pub(crate) account: &'a str,
    pub(crate) client: &'a mut Client,
    pub(crate) snapshot: &'a GameSnapshot,
    pub(crate) game_data: Option<&'a Arc<SelectedGameData>>,
    pub(crate) registry: &'a FriendlyRegistry,
    pub(crate) preferences: Option<&'a Preferences>,
    pub(crate) teams: &'a TeamHub,
}

/// Shared coordinator owned by [`crate::Play`] for active neural combat slot sessions.
#[derive(Default)]
pub struct NeuralCombatHub {
    cache: NeuralPolicyCache,
    sessions: Mutex<HubSessions>,
    active: AtomicUsize,
    tables: OnceLock<Arc<CombatTables>>,
}

impl NeuralCombatHub {
    fn publish_active_count(&self, sessions: &HubSessions) {
        let active = sessions
            .slots
            .values()
            .filter(|session| session.driver.stop_reason().is_none())
            .count()
            + sessions
                .guardian
                .values()
                .filter(|entry| entry.session.driver.stop_reason().is_none())
                .count();
        self.active.store(active, Ordering::Release);
    }

    /// Whether any session is active. A zero count is a lock-free fast path.
    pub fn has_active_sessions(&self) -> bool {
        self.active.load(Ordering::Acquire) != 0
    }

    /// Borrow the shared [`NeuralPolicyCache`] across all slots of this `Play`.
    pub const fn policy_cache(&self) -> &NeuralPolicyCache {
        &self.cache
    }

    fn tables(&self, selected: &Arc<SelectedGameData>) -> Result<&CombatTables, ActionError> {
        if let Some(tables) = self.tables.get() {
            return Ok(tables);
        }
        let built = CombatTables::build(Arc::clone(selected))?;
        Ok(self.tables.get_or_init(|| built))
    }

    fn build_session(
        &self,
        config: NeuralCombatConfig,
        world: Option<Arc<NavWorld>>,
        script_token: Option<u64>,
    ) -> Result<SlotSession, NeuralCombatError> {
        let seed = config.seed;
        let driver = NeuralCombatDriver::from_cache(&self.cache, config)?.with_nav_world(world);
        Ok(SlotSession {
            driver,
            rng: Xorshift64::from_seed(seed),
            cached_friendly: None,
            script_token,
            failure: None,
        })
    }

    /// Start (or restart with a freshly zeroed GRU hidden state) neural combat on `account`.
    pub fn start_slot(
        &self,
        account: &str,
        config: NeuralCombatConfig,
        world: Option<Arc<NavWorld>>,
    ) -> Result<(), NeuralCombatError> {
        let session = self.build_session(config, world, None)?;
        let mut sessions = self
            .sessions
            .lock()
            .expect("neural combat sessions mutex poisoned");
        sessions.slots.insert(account.to_owned(), session);
        self.publish_active_count(&sessions);
        Ok(())
    }

    /// Explicitly stop `account`'s neural combat session (`None` if no session was registered).
    pub fn stop_slot(&self, account: &str) -> Option<NeuralCombatStopReason> {
        let mut sessions = self
            .sessions
            .lock()
            .expect("neural combat sessions mutex poisoned");
        let guardian_stop = sessions
            .guardian
            .get_mut(account)
            .map(|entry| entry.session.driver.stop());
        let stopped = sessions
            .slots
            .get_mut(account)
            .map(|session| session.driver.stop())
            .or(guardian_stop);
        self.publish_active_count(&sessions);
        stopped
    }

    /// Remove `account`'s neural combat session when a slot worker retires.
    pub fn remove_slot(&self, account: &str) {
        let mut sessions = self
            .sessions
            .lock()
            .expect("neural combat sessions mutex poisoned");
        sessions.slots.remove(account);
        sessions.guardian.remove(account);
        self.publish_active_count(&sessions);
    }

    /// Stop `account`'s session and keep `reason` as why it failed.
    fn fail_slot(&self, account: &str, reason: String) {
        let mut sessions = self
            .sessions
            .lock()
            .expect("neural combat sessions mutex poisoned");
        if let Some(session) = sessions.slots.get_mut(account) {
            let _ = session.driver.stop();
            session.failure = Some(reason);
        }
        self.publish_active_count(&sessions);
    }

    fn fail_guardian_slot(&self, account: &str, reason: String) {
        let mut sessions = self
            .sessions
            .lock()
            .expect("neural combat sessions mutex poisoned");
        if let Some(entry) = sessions.guardian.get_mut(account) {
            let _ = entry.session.driver.stop();
            entry.session.failure = Some(reason);
        }
        self.publish_active_count(&sessions);
    }

    /// Start `account`'s session for the script request `token` (`api.combat.neural` or native `CombatSeat`).
    pub(crate) fn start_script_slot(
        &self,
        account: &str,
        config: NeuralCombatConfig,
        world: Option<Arc<NavWorld>>,
        token: u64,
    ) -> Result<(), NeuralCombatError> {
        let session = self.build_session(config, world, Some(token))?;
        let mut sessions = self
            .sessions
            .lock()
            .expect("neural combat sessions mutex poisoned");
        sessions.slots.insert(account.to_owned(), session);
        self.publish_active_count(&sessions);
        Ok(())
    }

    /// The request `token` that owns `account`'s live session, if a script started it.
    pub(crate) fn script_token(&self, account: &str) -> Option<u64> {
        self.sessions
            .lock()
            .expect("neural combat sessions mutex poisoned")
            .slots
            .get(account)
            .and_then(|session| session.script_token)
    }

    /// Stop `account`'s session when a script started it. The script's own
    /// lifecycle (Stop, Pause, reset, the watchdog) ends such a session at once.
    pub(crate) fn stop_script_slot(&self, account: &str) -> bool {
        let mut sessions = self
            .sessions
            .lock()
            .expect("neural combat sessions mutex poisoned");
        let stopped = match sessions.slots.get_mut(account) {
            Some(session) if session.script_token.is_some() => {
                let _ = session.driver.stop();
                true
            }
            _ => false,
        };
        self.publish_active_count(&sessions);
        stopped
    }

    /// The one report of a finished script-owned session: its request token and
    /// how it ended. The token is released, so a session reports once.
    pub(crate) fn take_script_report(&self, account: &str) -> Option<ScriptReport> {
        let mut sessions = self
            .sessions
            .lock()
            .expect("neural combat sessions mutex poisoned");
        let session = sessions.slots.get_mut(account)?;
        let reason = session.driver.stop_reason()?;
        let token = session.script_token.take()?;
        let ticks = session.driver.ticks_elapsed();
        let failure = session.failure.take();
        self.publish_active_count(&sessions);
        Some(match failure {
            Some(error) => ScriptReport {
                token,
                outcome: NeuralOutcome::Failed,
                ticks,
                error: Some(error),
            },
            None => ScriptReport {
                token,
                outcome: NeuralOutcome::from_stop_reason(reason),
                ticks,
                error: None,
            },
        })
    }

    /// Start a Guardian-owned neural combat session for `account` under `token`.
    pub(crate) fn start_guardian_slot(
        &self,
        account: &str,
        config: NeuralCombatConfig,
        world: Option<Arc<NavWorld>>,
        token: FightToken,
    ) -> Result<(), NeuralCombatError> {
        let session = self.build_session(config, world, None)?;
        let mut sessions = self
            .sessions
            .lock()
            .expect("neural combat sessions mutex poisoned");
        sessions
            .guardian
            .insert(account.to_owned(), GuardianSession { token, session });
        self.publish_active_count(&sessions);
        Ok(())
    }

    /// Active Guardian Fight token registered on `account`, if any.
    pub(crate) fn guardian_token(&self, account: &str) -> Option<FightToken> {
        self.sessions
            .lock()
            .expect("neural combat sessions mutex poisoned")
            .guardian
            .get(account)
            .map(|entry| entry.token)
    }

    /// Stop and remove `account`'s Guardian-owned neural combat session, if any.
    pub(crate) fn stop_guardian_slot(&self, account: &str) -> bool {
        let mut sessions = self
            .sessions
            .lock()
            .expect("neural combat sessions mutex poisoned");
        if let Some(mut entry) = sessions.guardian.remove(account) {
            let _ = entry.session.driver.stop();
            self.publish_active_count(&sessions);
            true
        } else {
            false
        }
    }

    /// Take the terminal report of a finished Guardian-owned neural combat session once.
    pub(crate) fn take_guardian_report(&self, account: &str) -> Option<GuardianReport> {
        let mut sessions = self
            .sessions
            .lock()
            .expect("neural combat sessions mutex poisoned");
        let finished = sessions
            .guardian
            .get(account)
            .is_some_and(|entry| entry.session.driver.stop_reason().is_some());
        if !finished {
            return None;
        }
        let removed = sessions.guardian.remove(account);
        self.publish_active_count(&sessions);
        let mut entry = removed?;
        let reason = entry.session.driver.stop_reason()?;
        let outcome = if entry.session.failure.take().is_some() {
            NeuralOutcome::Failed
        } else {
            NeuralOutcome::from_stop_reason(reason)
        };
        Some(GuardianReport {
            token: entry.token,
            outcome,
        })
    }

    /// Query `account`'s latest neural combat session status.
    pub fn slot_status(&self, account: &str) -> Option<NeuralCombatSlotStatus> {
        self.sessions
            .lock()
            .expect("neural combat sessions mutex poisoned")
            .slots
            .get(account)
            .map(SlotSession::status)
    }

    /// Fast check whether `account` currently runs an active (unstopped) neural combat session.
    pub fn is_running(&self, account: &str) -> bool {
        if self.active.load(Ordering::Acquire) == 0 {
            return false;
        }
        let sessions = self
            .sessions
            .lock()
            .expect("neural combat sessions mutex poisoned");
        sessions
            .slots
            .get(account)
            .is_some_and(|session| session.driver.stop_reason().is_none())
            || sessions
                .guardian
                .get(account)
                .is_some_and(|entry| entry.session.driver.stop_reason().is_none())
    }

    /// Notify `account`'s active session that the client disconnected/logged out.
    pub(crate) fn notify_session_exit(
        &self,
        account: &str,
        snapshot: &GameSnapshot,
        client: &mut Client,
        game_data: Option<&Arc<SelectedGameData>>,
    ) {
        let Some(selected) = game_data else {
            return;
        };
        let Ok(tables) = self.tables(selected) else {
            return;
        };
        let mut sessions = self
            .sessions
            .lock()
            .expect("neural combat sessions mutex poisoned");
        if let Some(session) = sessions.slots.get_mut(account) {
            if session.driver.stop_reason().is_none() {
                let _ = session
                    .driver
                    .step(client, snapshot, tables, None, &mut session.rng);
            }
        }
        if let Some(entry) = sessions.guardian.get_mut(account) {
            if entry.session.driver.stop_reason().is_none() {
                let _ = entry.session.driver.step(
                    client,
                    snapshot,
                    tables,
                    None,
                    &mut entry.session.rng,
                );
            }
        }
        self.publish_active_count(&sessions);
    }

    /// Step `account`'s active neural combat session on a `PLAYER_INFO` game-tick edge.
    pub(crate) fn step_slot_tick(&self, env: NeuralSlotTickEnv<'_>) -> bool {
        let Some(selected) = env.game_data else {
            return false;
        };
        let tables = match self.tables(selected) {
            Ok(tables) => tables,
            Err(err) => {
                self.fail_slot(env.account, format!("combat tables unavailable: {err}"));
                host_log!(
                    Category::Lifecycle,
                    Level::Warn,
                    slot = env.account,
                    "neural combat stopped: combat tables unavailable: {err}"
                );
                return false;
            }
        };
        let mut sessions = self
            .sessions
            .lock()
            .expect("neural combat sessions mutex poisoned");
        let Some(session) = sessions.slots.get_mut(env.account) else {
            return false;
        };
        let stepped = step_session(session, env, tables);
        self.publish_active_count(&sessions);
        stepped
    }

    /// Step `account`'s active Guardian neural combat session on a `PLAYER_INFO` game-tick edge.
    pub(crate) fn step_guardian_slot_tick(&self, env: NeuralSlotTickEnv<'_>) -> bool {
        let Some(selected) = env.game_data else {
            return false;
        };
        let tables = match self.tables(selected) {
            Ok(tables) => tables,
            Err(err) => {
                self.fail_guardian_slot(env.account, format!("combat tables unavailable: {err}"));
                host_log!(
                    Category::RandomEvent,
                    Level::Warn,
                    slot = env.account,
                    "guardian neural combat stopped: combat tables unavailable: {err}"
                );
                return false;
            }
        };
        let mut sessions = self
            .sessions
            .lock()
            .expect("neural combat sessions mutex poisoned");
        let Some(entry) = sessions.guardian.get_mut(env.account) else {
            return false;
        };
        let stepped = step_session(&mut entry.session, env, tables);
        self.publish_active_count(&sessions);
        stepped
    }
}

fn step_session(
    session: &mut SlotSession,
    env: NeuralSlotTickEnv<'_>,
    tables: &CombatTables,
) -> bool {
    if session.driver.stop_reason().is_some() {
        return false;
    }
    let friendly = SlotSession::refresh_friendly(
        &mut session.cached_friendly,
        env.account,
        env.registry,
        env.preferences,
        env.teams,
    );
    match session.driver.step(
        env.client,
        env.snapshot,
        tables,
        Some(friendly),
        &mut session.rng,
    ) {
        Ok(NeuralCombatStepOutcome::Stepped { .. }) => true,
        Ok(NeuralCombatStepOutcome::Stopped(reason)) => {
            host_log!(
                Category::Lifecycle,
                Level::Info,
                slot = env.account,
                "neural combat finished reason={reason:?}"
            );
            false
        }
        Err(err) => {
            let _ = session.driver.stop();
            session.failure = Some(err.to_string());
            host_log!(
                Category::Lifecycle,
                Level::Warn,
                slot = env.account,
                "neural combat stopped on error: {err}"
            );
            false
        }
    }
}
