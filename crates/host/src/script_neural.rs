//! Host side of the script-owned neural combat seat (`api.combat.neural`).
//! The seat of a slot's script carries the request and waits; the hub owns the
//! session and steps it on the game tick. Each frame this module hands a new
//! request to the hub, reports a finished session to the seat, and stops a
//! session whose seat ended some other way (Stop, Pause, reset, the watchdog),
//! so the neural driver never acts after its script has.
use std::sync::Arc;

use api::host_log;
use api::hostlog::{Category, Level};
use api::snapshot::GameSnapshot;
use nav_planner::world::NavWorld;
use script::neural_combat::{
    NativeCombatNeuralOffer, NeuralCombatConfig, NeuralOutcome, NeuralRipcord, NeuralSeatState,
};

use crate::combat_engine::CombatEngineRegistry;
use crate::neural_combat::NeuralCombatHub;
use crate::script_runtime::{script_slot, ScriptWall};

fn snapshot_hp(snapshot: Option<&GameSnapshot>) -> Option<(i32, i32)> {
    let stat = snapshot?
        .stats()
        .iter()
        .find(|s| s.index == 3 && s.base > 0)?;
    Some((stat.effective.max(0), stat.base))
}

fn guardian_ripcord(snapshot: Option<&GameSnapshot>) -> NeuralRipcord {
    let max_hp = snapshot_hp(snapshot).map_or(0, |(_, max_hp)| max_hp);
    NeuralRipcord {
        flee_out_of_food_hp_pct: Some(50),
        flee_out_of_prayer: false,
        emergency_hp: (max_hp >= 50).then_some(25),
    }
}

fn native_combat_ripcord(snapshot: Option<&GameSnapshot>) -> NeuralRipcord {
    let Some((hp, max_hp)) = snapshot_hp(snapshot) else {
        return NeuralRipcord::default();
    };
    let safe_for_pct = max_hp >= 30 && hp.saturating_mul(2) > max_hp;
    NeuralRipcord {
        flee_out_of_food_hp_pct: safe_for_pct.then_some(25),
        flee_out_of_prayer: false,
        emergency_hp: (max_hp >= 50).then_some(15),
    }
}

/// What a slot's script and the hub need to agree on for one frame.
pub(crate) struct ScriptNeural<'a> {
    pub(crate) hub: &'a NeuralCombatHub,
    pub(crate) scripts: &'a ScriptWall,
    pub(crate) combat_engine: &'a CombatEngineRegistry,
    pub(crate) account: &'a str,
    pub(crate) world: Option<Arc<NavWorld>>,
    pub(crate) snapshot: Option<&'a GameSnapshot>,
    /// Whether this `Play` profile has selected game data to step a session on.
    pub(crate) has_game_data: bool,
}
struct SlotSeatSnapshot {
    state: NeuralSeatState,
    pending: Option<(u64, NeuralCombatConfig)>,
    offer: Option<NativeCombatNeuralOffer>,
    compiled_offer: Option<NativeCombatNeuralOffer>,
}

impl ScriptNeural<'_> {
    /// Start the session of a new request (`api.combat.neural` or delegated native `CombatSeat`),
    /// and stop one whose seat is gone. Runs before the hub steps this frame, so a new session
    /// steps at once. Never nests `slot`, `hub`, or `combat_engine` locks.
    pub(crate) fn begin(&self) -> bool {
        let Some(cell) = script_slot(self.scripts, self.account) else {
            self.hub.stop_script_slot(self.account);
            return false;
        };
        let Some(snapshot) = self.snapshot_slot_seat(&cell) else {
            return false;
        };
        match snapshot.state {
            NeuralSeatState::Idle => {
                let delegated = snapshot
                    .offer
                    .is_some_and(|offer| self.try_delegate_native_combat(&cell, offer))
                    || snapshot
                        .compiled_offer
                        .is_some_and(|offer| self.try_delegate_compiled_combat(&cell, offer));
                if !delegated {
                    self.hub.stop_script_slot(self.account);
                }
                false
            }
            NeuralSeatState::Running(token) => self.begin_running(&cell, token),
            NeuralSeatState::Pending(_) => self.begin_pending(&cell, snapshot.pending),
        }
    }

    fn snapshot_slot_seat(
        &self,
        cell: &crate::script_runtime::ScriptSlot,
    ) -> Option<SlotSeatSnapshot> {
        let mut slot = cell.lock().ok()?;
        let state = slot.neural_seat();
        let pending = matches!(state, NeuralSeatState::Pending(_))
            .then(|| slot.neural_seat_take_start())
            .flatten();
        let offer = matches!(state, NeuralSeatState::Idle)
            .then(|| slot.native_combat_neural_offer())
            .flatten();
        let compiled_offer = matches!(state, NeuralSeatState::Idle)
            .then(|| slot.compiled_neural_offer())
            .flatten();
        Some(SlotSeatSnapshot {
            state,
            pending,
            offer,
            compiled_offer,
        })
    }

    fn begin_running(&self, cell: &crate::script_runtime::ScriptSlot, token: u64) -> bool {
        if self.hub.script_token(self.account) == Some(token) {
            return false;
        }
        let Ok(mut slot) = cell.lock() else {
            return false;
        };
        slot.neural_seat_finish(
            token,
            NeuralOutcome::Failed,
            0,
            Some("the neural combat session is gone".to_owned()),
        )
    }

    fn begin_pending(
        &self,
        cell: &crate::script_runtime::ScriptSlot,
        pending_start: Option<(u64, NeuralCombatConfig)>,
    ) -> bool {
        let Some((token, config)) = pending_start else {
            return false;
        };
        let started = if self.has_game_data {
            self.hub
                .start_script_slot(self.account, config, self.world.clone(), token)
                .map_err(|error| error.to_string())
        } else {
            Err("neural combat requires selected game data on this Play profile".to_owned())
        };
        match started {
            Ok(()) => false,
            Err(error) => {
                let Ok(mut slot) = cell.lock() else {
                    return false;
                };
                slot.neural_seat_finish(token, NeuralOutcome::Failed, 0, Some(error))
            }
        }
    }

    /// Attempt to delegate a pending native `CombatSeat` to `NeuralCombatHub` when
    /// `CombatEngineMode::NeuralPolicy` is active with a valid `.rlg` path.
    fn try_delegate_native_combat(
        &self,
        cell: &crate::script_runtime::ScriptSlot,
        offer: NativeCombatNeuralOffer,
    ) -> bool {
        if !self.has_game_data {
            return false;
        }
        let pref = self.combat_engine.get();
        let Some(policy_path) = pref.active_neural_policy_path() else {
            return false;
        };
        let mut config = NeuralCombatConfig::new(policy_path)
            .with_stochastic(1.0)
            .with_stop_on_npc_dead(offer.target_npc_id)
            .with_lock_equip_switches(offer.lock_equip_switches)
            .with_ripcord(native_combat_ripcord(self.snapshot));
        if offer.budget_ticks > 0 {
            config = config.with_max_ticks(u32::from(offer.budget_ticks));
        }
        match self
            .hub
            .start_script_slot(self.account, config, self.world.clone(), offer.token)
        {
            Ok(()) => {
                let adopted = cell.lock().ok().is_some_and(|mut slot| {
                    slot.adopt_native_combat_neural(offer.token, Some(offer.target_npc_id))
                });
                if !adopted {
                    self.hub.stop_script_slot(self.account);
                }
                adopted
            }
            Err(err) => {
                host_log!(
                    Category::Lifecycle,
                    Level::Warn,
                    slot = self.account,
                    "native combat neural policy load failed ({policy_path}): {err}; falling back to legacy"
                );
                if let Ok(mut slot) = cell.lock() {
                    slot.decline_native_combat_neural(offer.token);
                }
                false
            }
        }
    }

    /// Delegate a compiled script's (e.g. Quester v2) combat offer to `NeuralCombatHub`,
    /// defaulting to the bundled `"pve"` model when no custom `.rlg` policy is configured.
    fn try_delegate_compiled_combat(
        &self,
        cell: &crate::script_runtime::ScriptSlot,
        offer: NativeCombatNeuralOffer,
    ) -> bool {
        if !self.has_game_data {
            return false;
        }
        let pref = self.combat_engine.get();
        let policy_path = pref
            .active_neural_policy_path()
            .unwrap_or(crate::combat_engine::BUNDLED_PVE_POLICY);
        let mut config = NeuralCombatConfig::new(policy_path)
            .with_stop_on_npc_dead(offer.target_npc_id)
            .with_lock_equip_switches(offer.lock_equip_switches)
            .with_ripcord(native_combat_ripcord(self.snapshot));
        if offer.budget_ticks > 0 {
            config = config.with_max_ticks(u32::from(offer.budget_ticks));
        }
        match self
            .hub
            .start_script_slot(self.account, config, self.world.clone(), offer.token)
        {
            Ok(()) => {
                let adopted = cell
                    .lock()
                    .ok()
                    .is_some_and(|mut slot| slot.adopt_compiled_neural(offer.token));
                if !adopted {
                    self.hub.stop_script_slot(self.account);
                }
                adopted
            }
            Err(err) => {
                host_log!(
                    Category::Lifecycle,
                    Level::Warn,
                    slot = self.account,
                    "compiled script neural PvE load failed ({policy_path}): {err}; falling back to legacy"
                );
                if let Ok(mut slot) = cell.lock() {
                    slot.decline_compiled_neural(offer.token);
                }
                false
            }
        }
    }

    /// Report a session that finished (this frame or by a stop) to its seat.
    /// Returns whether a report reached the script.
    pub(crate) fn settle(&self) -> bool {
        let Some(report) = self.hub.take_script_report(self.account) else {
            return false;
        };
        let Some(cell) = script_slot(self.scripts, self.account) else {
            return false;
        };
        let Ok(mut slot) = cell.lock() else {
            return false;
        };
        slot.neural_seat_finish(report.token, report.outcome, report.ticks, report.error)
    }
}

/// Host-side coordinator delegating Random-Event Guardian `Fight` offers to `NeuralCombatHub`
/// when `CombatEngineMode::NeuralPolicy` is active with a valid `.rlg` path.
pub(crate) struct GuardianNeural<'a> {
    pub(crate) hub: &'a NeuralCombatHub,
    pub(crate) scripts: &'a ScriptWall,
    pub(crate) combat_engine: &'a CombatEngineRegistry,
    pub(crate) account: &'a str,
    pub(crate) world: Option<Arc<NavWorld>>,
    pub(crate) snapshot: Option<&'a GameSnapshot>,
    pub(crate) has_game_data: bool,
}

impl GuardianNeural<'_> {
    /// Run before `SlotScript::guardian_tick`: stop stale Guardian neural sessions, and delegate
    /// any pending Guardian `FightOffer` to `NeuralCombatHub` when `NeuralPolicy` is active.
    /// Falls back cleanly to legacy/Escape on policy load failure (logging once per offer).
    pub(crate) fn prepare(&self) {
        let Some(cell) = script_slot(self.scripts, self.account) else {
            self.hub.stop_guardian_slot(self.account);
            return;
        };
        let (active_token, pending_offer) = {
            let Ok(slot) = cell.lock() else {
                return;
            };
            (slot.guardian_neural_token(), slot.guardian_neural_offer())
        };
        if active_token.is_none() {
            self.hub.stop_guardian_slot(self.account);
        }
        let Some(offer) = pending_offer else {
            return;
        };
        if !self.has_game_data {
            return;
        }
        let pref = self.combat_engine.get();
        let Some(policy_path) = pref.active_neural_policy_path() else {
            return;
        };
        let mut config = NeuralCombatConfig::new(policy_path)
            .with_stochastic(1.0)
            .with_stop_on_npc_dead(i32::from(offer.actor.npc_type))
            .with_ripcord(guardian_ripcord(self.snapshot));
        if offer.budget_ticks > 0 {
            config = config.with_max_ticks(u32::from(offer.budget_ticks));
        }
        match self
            .hub
            .start_guardian_slot(self.account, config, self.world.clone(), offer.token)
        {
            Ok(()) => {
                let began = cell
                    .lock()
                    .ok()
                    .is_some_and(|mut slot| slot.guardian_begin_neural(offer.token));
                if !began {
                    self.hub.stop_guardian_slot(self.account);
                }
            }
            Err(err) => {
                host_log!(
                    Category::RandomEvent,
                    Level::Warn,
                    slot = self.account,
                    "guardian neural policy load failed ({policy_path}): {err}; falling back to legacy"
                );
                if let Ok(mut slot) = cell.lock() {
                    slot.guardian_decline_neural(offer.token);
                }
            }
        }
    }

    /// Fold any finished Guardian neural session outcome back into the slot's Guardian child so
    /// Guardian cleanly marks Killed, Died, or hands off to Escape on Flee/failure.
    pub(crate) fn settle(&self, observed_tick: u32) -> bool {
        let Some(cell) = script_slot(self.scripts, self.account) else {
            self.hub.stop_guardian_slot(self.account);
            return false;
        };
        if let Some(report) = self.hub.take_guardian_report(self.account) {
            let Ok(mut slot) = cell.lock() else {
                return false;
            };
            return slot.guardian_finish_neural(report.token, report.outcome, observed_tick);
        }
        let active_token = cell
            .lock()
            .ok()
            .and_then(|slot| slot.guardian_neural_token());
        if let Some(token) = active_token {
            if self.hub.guardian_token(self.account) != Some(token) {
                if let Ok(mut slot) = cell.lock() {
                    return slot.guardian_finish_neural(
                        token,
                        NeuralOutcome::Failed,
                        observed_tick,
                    );
                }
            }
        }
        false
    }
}
