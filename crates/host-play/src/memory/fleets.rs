use super::*;

/// The same sustained Thiever setup, ending before any script is loaded.
/// Keep the original idle workload available as the unseeded login control.
pub(super) fn seeded_idle_scenario() -> scenario::Scenario {
    let mut scenario = scenario::thiever_sustained_scenario();
    let start = scenario
        .steps
        .iter()
        .position(|step| matches!(step.kind, scenario::StepKind::StartScript))
        .expect("Thiever StartScript");
    let arrival = scenario
        .steps
        .iter()
        .find(|step| step.name == "seed stats, food, and tele to the guard stand")
        .expect("Thiever seed")
        .wait
        .arm;
    scenario.steps.truncate(start);
    scenario.proof = arrival;
    scenario.settings.start_script = None;
    scenario.settings.terminal_shot = None;
    scenario
}

/// Preserve every scenario predicate while letting a fleet share the local
/// engine's actors. Scenario budgets count dirty snapshots, so single-bot
/// budgets are too short when slots contend for one combat area.
pub(super) fn widen_fleet_post_start_waits(scenario: &mut scenario::Scenario, n: usize) {
    if n <= 1 {
        return;
    }
    let minimum = (n as u32).saturating_mul(20).clamp(300, 1_800);
    let Some(start) = scenario
        .steps
        .iter()
        .position(|step| matches!(step.kind, scenario::StepKind::StartScript))
    else {
        return;
    };
    for step in &mut scenario.steps[start + 1..] {
        step.wait.budget_ticks = step.wait.budget_ticks.max(minimum);
    }
}
/// Shared single-combat actors cannot award XP to every fleet member: the
/// frozen card counts another player's target disappearing as a kill. Keep the
/// N=1 XP proof, but require a fail-closed local engagement for fleets.
pub(super) fn qualify_contentious_moss_fleet(
    scenario: &mut scenario::Scenario,
    n: usize,
) -> Result<(), String> {
    if n <= 1 || scenario.name != "moss_giant_bank_start" {
        return Ok(());
    }
    let start = scenario
        .steps
        .iter()
        .position(|step| matches!(step.kind, scenario::StepKind::StartScript))
        .ok_or("moss fleet qualification is missing StartScript")?;
    let step = scenario.steps[start + 1..]
        .iter_mut()
        .find(|step| {
            step.name == "watch fresh Strength XP after the startup bank return"
                && step.wait.arm == scenario::Proof::FreshStatXpGain { id: 2, min: 1 }
        })
        .ok_or("moss fleet qualification is missing its post-return Strength XP watch")?;
    step.name = "watch the local player target a Moss giant after the startup bank return";
    step.wait.arm = scenario::Proof::LocalTargetingNpcName { name: "Moss giant" };
    Ok(())
}

pub(super) const GATHERER_FLEET_BUDGET_TICKS: u32 = 300;

/// Replace the per-account XP gate only for the contested Draynor fleet. The
/// collector in `memory_diagnostics` supplies the stricter host oracle.
pub(super) fn qualify_gatherer_fleet(
    scenario: &mut scenario::Scenario,
    n: usize,
) -> Result<(), String> {
    if n <= 1 || scenario.name != "gatherer" {
        return Ok(());
    }
    let step = scenario.steps.iter_mut().find(|step| {
        step.name == "watch the compiled Gatherer produce fresh Woodcutting XP"
            && step.wait.arm == scenario::Proof::FreshStatXpGain { id: 8, min: 1 }
    });
    let step = step.ok_or("Gatherer fleet qualification is missing its post-Start XP watch")?;
    let first_tick = Arc::new(Mutex::new(None));
    let ready_tick = Arc::clone(&first_tick);
    step.name = "watch Gatherer fleet safety and contention evidence";
    // The runner counts the step-transition tick against its 300-tick wait,
    // while this closure first sees the next snapshot; the collector still
    // requires the exact start+300 endpoint.
    step.kind = scenario::StepKind::Await {
        evidence: "gatherer_fleet_safety_and_contention",
        ready: Box::new(move |snapshot| {
            let tick = snapshot.tick();
            let mut first = ready_tick.lock().expect("ready_tick mutex poisoned");
            let start = *first.get_or_insert(tick);
            tick >= start && tick - start >= GATHERER_FLEET_BUDGET_TICKS.saturating_sub(1)
        }),
        summary: None,
    };
    step.wait = scenario::Wait {
        arm: scenario::Proof::ScriptRunning,
        budget_ticks: GATHERER_FLEET_BUDGET_TICKS,
    };
    scenario.proof = scenario::Proof::ScriptRunning;
    Ok(())
}

pub(super) fn seed_runner(
    scenario: scenario::Scenario,
    name: &str,
    world: Option<Arc<nav_planner::world::NavWorld>>,
    map_members: bool,
) -> Seed {
    let step_names = scenario.steps.iter().map(|step| step.name).collect();
    let deadline = if scenario.name == "duel_arena" {
        DUEL_FLEET_DEADLINE
    } else {
        Duration::from_secs(1800)
    };
    let mut runner = scenario::ScenarioRunner::with_world(scenario, world);
    runner.set_map_members(map_members);
    runner.set_live_names(&[name.to_owned()]);
    runner.set_deadline(deadline);
    Seed {
        runner,
        started: false,
        step_names,
        last_step: None,
        duel: None,
    }
}

/// The Luau workload of the release memory A/B. Both arms run the multi-bot
/// Gatherer fleet with the same seeds, settings and proof; only the Start
/// differs. The candidate runs a Luau script over `api.gather.run` and paints
/// each frame; the control starts the native Gatherer card, so the difference
/// is the per-bot cost of the Luau surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LuauGathererArm {
    Luau,
    FeatureOff,
}

impl LuauGathererArm {
    /// The scenario whose seeds and fleet both arms run.
    pub(super) const BASE_SCENARIO: &'static str = "gatherer";

    pub(super) fn parse(scenario: &str) -> Option<Self> {
        match scenario {
            "luau_gatherer" => Some(Self::Luau),
            "luau_gatherer_feature_off" => Some(Self::FeatureOff),
            _ => None,
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Luau => "luau_gatherer",
            Self::FeatureOff => "luau_gatherer_feature_off",
        }
    }

    /// Both arms need the fleet path, which starts the native card (or its
    /// Luau session) instead of a catalog card.
    pub(super) fn check(self, workload: Workload, n: usize) -> Result<(), String> {
        if workload != Workload::Active || n < 2 {
            return Err(format!(
                "{} requires BOT_MEMORY_WORKLOAD=active and BOT_MEMORY_N >= 2",
                self.as_str()
            ));
        }
        if self == Self::Luau && !cfg!(feature = "luau") {
            return Err("luau_gatherer requires a build with the luau feature".into());
        }
        Ok(())
    }
}

#[cfg(feature = "luau")]
pub(super) const LUAU_GATHERER_SOURCE: &str = include_str!("../memory_luau_gatherer.luau");

pub(super) struct ScriptCard {
    /// Native Gatherer does not need a foreign catalog card.
    pub(super) catalog: Option<Arc<script_js::surface::JsStartCard>>,
    pub(super) bag: Arc<script::native::SettingsBag>,
    pub(super) loadouts: Arc<[api::loadout::Loadout]>,
}

pub(super) fn scenario_loadouts(
    settings: &scenario::ScenarioSettings,
) -> Arc<[api::loadout::Loadout]> {
    settings
        .fixture_loadouts
        .unwrap_or(&[])
        .iter()
        .map(fixture_loadout)
        .collect::<Vec<_>>()
        .into()
}

/// One fixture row as a loadout: its name with each carried item added in order.
fn fixture_loadout(row: &scenario::FixtureLoadout) -> api::loadout::Loadout {
    row.carry.iter().fold(
        api::loadout::Loadout::new(row.name),
        |loadout, &(item, qty)| loadout.with_carry(item, qty),
    )
}

pub(super) fn q4_accountleveler_probe_card(
    arm: Q4FrameArm,
    cell: Q4FrameCell,
) -> Result<ScriptCard, String> {
    let source = q4_accountleveler_probe_source(arm, cell)?;
    let (js, checked) =
        script_js::compile_origin(std::path::Path::new("Q4AccountlevelerProbe.ts"), &source)
            .map_err(|refusal| refusal.to_string())?;
    let bag = script::settings_store::merge_bag(&[], &serde_json::Map::new(), None);
    Ok(ScriptCard {
        catalog: Some(crate::script_runtime::js_start_card(
            "Q4 Accountleveler Probe",
            js,
            checked,
            Vec::new(),
        )),
        bag: Arc::new(bag),
        loadouts: Arc::from(Vec::<api::loadout::Loadout>::new()),
    })
}
