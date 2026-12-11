//! Host side of the script-owned neural combat seat (`api.combat.neural`).
//! The seat of a slot's script carries the request and waits; the hub owns the
//! session and steps it on the game tick. Each frame this module hands a new
//! request to the hub, reports a finished session to the seat, and stops a
//! session whose seat ended some other way (Stop, Pause, reset, the watchdog),
//! so the neural driver never acts after its script has.
use std::sync::Arc;

use nav_planner::world::NavWorld;
use script::neural_combat::{NeuralOutcome, NeuralSeatState};

use crate::neural_combat::NeuralCombatHub;
use crate::script_runtime::{script_slot, ScriptWall};

/// What a slot's script and the hub need to agree on for one frame.
pub(crate) struct ScriptNeural<'a> {
    pub(crate) hub: &'a NeuralCombatHub,
    pub(crate) scripts: &'a ScriptWall,
    pub(crate) account: &'a str,
    pub(crate) world: Option<Arc<NavWorld>>,
    /// Whether this `Play` profile has selected game data to step a session on.
    pub(crate) has_game_data: bool,
}

impl ScriptNeural<'_> {
    /// Start the session of a new request, and stop one whose seat is gone.
    /// Runs before the hub steps this frame, so a new session steps at once.
    /// Returns whether it settled the seat with a failure (a start that
    /// failed, or a session that is gone): the script then waits to resume,
    /// so the caller wakes its slot.
    pub(crate) fn begin(&self) -> bool {
        let Some(cell) = script_slot(self.scripts, self.account) else {
            self.hub.stop_script_slot(self.account);
            return false;
        };
        let Ok(mut slot) = cell.lock() else {
            return false;
        };
        match slot.neural_seat() {
            NeuralSeatState::Idle => {
                drop(slot);
                self.hub.stop_script_slot(self.account);
                false
            }
            NeuralSeatState::Running(token) => {
                self.hub.script_token(self.account) != Some(token)
                    && slot.neural_seat_finish(
                        token,
                        NeuralOutcome::Failed,
                        0,
                        Some("the neural combat session is gone".to_owned()),
                    )
            }
            NeuralSeatState::Pending(_) => {
                let Some((token, config)) = slot.neural_seat_take_start() else {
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
                        slot.neural_seat_finish(token, NeuralOutcome::Failed, 0, Some(error))
                    }
                }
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
