use super::*;

pub(super) struct Seed {
    pub(super) runner: scenario::ScenarioRunner,
    pub(super) started: bool,
    /// Scenario step names in order, so a stuck slot's record names the step
    /// it never left (the runner reports only an index).
    pub(super) step_names: Vec<&'static str>,
    /// The step the runner was last polled executing: a runner that fails
    /// reports only its message, so this keeps where it stopped.
    pub(super) last_step: Option<usize>,
    /// This slot's place in a `duel_arena` fleet's shared pair gate.
    pub(super) duel: Option<DuelSlot>,
}

#[derive(Clone)]
pub(super) struct DuelSlot {
    pub(super) gate: Arc<DuelPairGate>,
    pub(super) slot: usize,
}

/// Per-slot benchmark seed runners installed by [`Run::prepare`] for
/// seeded-idle, active, and lifecycle runs. Unseeded idle leaves this empty.
pub(super) static SEEDS: Mutex<Option<HashMap<String, Arc<Mutex<Seed>>>>> = Mutex::new(None);

/// Called from the existing frontend slot observe hook. Drives the selected
/// benchmark's seed/proof; unseeded idle installs no seeds.
pub(crate) fn client_frame(
    c: &mut client::client::Client,
    name: &str,
    hold: bool,
    run_state: Option<script::RunState>,
) {
    mark_startup(StartupMark::FirstClientFrame);
    observe_frame_bank(c, name);
    crate::memory_diagnostics::gatherer_frame(c, name, run_state);
    crate::memory_diagnostics::frame(c, name, hold);
    observe_gameplay_phase(c, name, run_state == Some(script::RunState::Running));
    let seed = {
        let seeds = SEEDS.lock().expect("SEEDS mutex poisoned");
        seeds.as_ref().and_then(|m| m.get(name).cloned())
    };
    let Some(seed) = seed else {
        return;
    };
    let mut seed = seed.lock().expect("seed mutex poisoned");
    if seed.runner.on_start_script() {
        crate::memory_diagnostics::gatherer_anchor(name, c);
    }
    seed_frame(&mut seed, c, hold);
}

/// One client frame of a slot's seed. A duel slot reports its tile to the pair
/// gate on every in-scene frame, even when the runner or a pending Start sends
/// nothing.
pub(super) fn seed_frame(seed: &mut Seed, c: &mut client::client::Client, hold: bool) {
    if let Some(duel) = &seed.duel {
        if let Some(tile) = duel_scene_tile(c) {
            duel.gate.observe(duel.slot, tile);
        }
    }
    if seed.runner.on_start_script() && !seed.started {
        return;
    }
    seed.runner.tick_with_hold(c, hold);
}
