//! Auto-run: the host turns run on according to its true/20 defaults plus an
//! optional script-run overlay.

use api::run_policy::{RunEnergyMin, RunPolicyOverride};

pub const RUN_AUTO_DEFAULT: bool = true;
/// Default minimum run energy (0–100) at which the host sends `set_run(true)`.
pub const RUN_ENERGY_THRESHOLD: i32 = 20;

/// Resolved auto-run policy for one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunPolicy {
    pub run_auto: bool,
    pub energy_min: RunEnergyMin,
}

impl Default for RunPolicy {
    fn default() -> Self {
        Self {
            run_auto: RUN_AUTO_DEFAULT,
            energy_min: RunEnergyMin::Floor(RUN_ENERGY_THRESHOLD),
        }
    }
}

/// Resolve a script snapshot over the host defaults. Each absent override
/// field falls through independently; finite floors are clamped like frozen
/// `resolveRunPolicy`, while NaN remains unmatchable.
pub fn resolve_run_policy(over: Option<RunPolicyOverride>, defaults: RunPolicy) -> RunPolicy {
    let energy_min = match over
        .and_then(|policy| policy.energy_min)
        .unwrap_or(defaults.energy_min)
    {
        RunEnergyMin::Floor(energy_min) => RunEnergyMin::Floor(energy_min.clamp(0, 100)),
        RunEnergyMin::NotANumber => RunEnergyMin::NotANumber,
    };
    RunPolicy {
        run_auto: over
            .and_then(|policy| policy.run_auto)
            .unwrap_or(defaults.run_auto),
        energy_min,
    }
}

/// True iff the host should send `set_run(true)` this tick: auto-run is
/// enabled, energy is at or above the resolved threshold, and run is not
/// already on. Stateless per call — the slot owns `run_on`, flips it true
/// after an accepted send, and clears it when energy hits 0.
pub fn auto_run_tick(energy: i32, run_on: bool, policy: RunPolicy) -> bool {
    policy.run_auto
        && !run_on
        && match policy.energy_min {
            RunEnergyMin::Floor(floor) => energy >= floor,
            RunEnergyMin::NotANumber => false,
        }
}

/// Auto-run is a bothost host feature (2004 had no always-on run). The
/// IF_BUTTON orb send is ignored on the title / before the controls
/// overlay exists, so we only arm once `ingame && scene_state == 2`.
/// Sending earlier sticks `run_on` and never retries.
pub fn auto_run_ready(ingame: bool, scene_state: i32) -> bool {
    ingame && scene_state == 2
}

/// The run orb may be pressed only while no modal is open. The engine's
/// run-on button script begins with `if_close`
/// (`interface_controls/scripts/player_controls.rs2:34-35`), and the
/// controls tab stays visible under a modal (`Player.ts:2126-2128`), so a
/// press with the bank or a dialogue open closes it: the bank runs
/// `closebank` (`bank.rs2:16,25-27`) under the transfer in flight. The press
/// waits; `run_on` stays false, so the next modal-free frame sends it.
pub fn modal_free(main_modal_id: i32, chat_modal_id: i32, side_modal_id: i32) -> bool {
    main_modal_id == -1 && chat_modal_id == -1 && side_modal_id == -1
}
