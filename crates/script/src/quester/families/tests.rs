use super::*;
use crate::native::{
    ledger, HostAuthority, HostEffect, NativeOutput, NativeTick, RetainedMemory, ScriptStatus,
    WalkEnd,
};
use api::obj_names::ItemDefView;
use api::quest_progress::{EvidenceStamp, ProgressFlag, QuestProgress};
use api::selected::{ClientRevision, FactKey, Knowledge, RunKey, Truth};
use api::snapshot::{
    GameSnapshot, GroundItemView, ItemActionFamily, ItemContainer, ItemView, LocLayer, LocView,
    SnapshotView,
};
use std::time::Instant;
fn test_args<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> T {
    serde_json::from_value(value).expect("valid typed family test args")
}

pub fn compile_with_tree_crossing(
    document: &crate::quester::path::PathDocument,
    data: &api::game_data::SelectedGameData,
    quests: &api::quest_facts::QuestCatalog,
) -> Result<Arc<crate::quester::compile::CompiledPath>, CompileError> {
    let lease = crate::quester::compile::stage_cross_lease(&["nasty_tree@3108,3346,0"]);
    crate::quester::compile::compile_uncached_for_test_with_zones(
        document,
        data,
        quests,
        lease.zones().expect("tree fixture zone catalog"),
    )
}

struct Output;
impl NativeOutput for Output {
    fn status(&mut self, _: ScriptStatus) {}
    fn paint(&mut self, _: Arc<crate::paint::ScriptPaint>) {}
    fn log(&mut self, _: api::hostlog::Level, _: &str) {}
    fn settings_applied(&mut self, _: u64) {}
}
pub fn with_tick<R>(
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    with_tick_output(snapshot, ledger, tick, &mut Output, f)
}
/// Two observations sharing one tick context, ledger and event budget.
pub(crate) fn with_tick_snapshots<R>(
    snapshot: &GameSnapshot,
    next_snapshot: &GameSnapshot,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    f: impl for<'a> FnOnce(&mut NativeTick<'a>, &'a GameSnapshot) -> R,
) -> R {
    with_tick_output_reach(
        snapshot,
        None,
        Truth::Unknown,
        ledger,
        tick,
        &mut Output,
        None,
        None,
        next_snapshot,
        None,
        |native, later, _| f(native, later),
    )
}
pub(crate) fn with_tick_output<R>(
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    output: &mut dyn NativeOutput,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    with_tick_output_reach(
        snapshot,
        None,
        Truth::Unknown,
        ledger,
        tick,
        output,
        None,
        None,
        snapshot,
        None,
        |native, _, _| f(native),
    )
}

pub(crate) fn with_tick_reach<R>(
    snapshot: &GameSnapshot,
    reach: &api::query::ReachQueryView,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    with_tick_output_reach(
        snapshot,
        Some(reach),
        Truth::Unknown,
        ledger,
        tick,
        &mut Output,
        None,
        None,
        snapshot,
        None,
        |native, _, _| f(native),
    )
}

/// Publish the same collision flood as the host for scene-backed fixtures.
pub(crate) fn with_tick_scene_reach<R>(
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    with_tick_scene_bank(snapshot, None, ledger, tick, f)
}

pub(crate) fn scene_reach(snapshot: &GameSnapshot) -> api::query::ReachQueryView {
    let scene = snapshot.scene();
    let here = snapshot.local_player().map(|player| player.player.network);
    let flood = api::query::SceneQuery::new(scene, here).flood_reach();
    api::query::pack_reach_query(scene, flood.as_ref())
}

pub(crate) fn with_tick_scene_bank<R>(
    snapshot: &GameSnapshot,
    bank: Option<&api::bank_memory::BankMemory>,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    let reach = scene_reach(snapshot);
    with_tick_output_reach(
        snapshot,
        Some(&reach),
        Truth::Unknown,
        ledger,
        tick,
        &mut Output,
        bank,
        None,
        snapshot,
        None,
        |native, _, _| f(native),
    )
}

/// Geometry of the two reviewed prerequisite fixtures, including the blocked
/// A1 anchor and the A2 straight wall's engine-operable north and south stands.
pub(crate) fn seed_prereq_crossing(
    snapshot: &mut GameSnapshot,
    row: &api::prereq_steps::PrereqStep,
    crossing: &api::prereq_steps::CrossingId,
) {
    assert!(row.crossing(crossing).is_some());
    let barrier = row.consent == api::prereq_steps::ConsentSwitch::PrereqDialogue;
    let mut actions = vec![None; usize::from(crossing.option)];
    actions[usize::from(crossing.option) - 1] =
        Some(if barrier { "Pass-through" } else { "Open" }.into());
    snapshot.seed_locs(vec![LocView {
        id: crossing.loc_id,
        name: Some("Prerequisite crossing".into()),
        actions,
        tile: crossing.at,
        distance: 1,
        typecode: 0,
        info: 0,
        description: None,
        layer: if barrier {
            LocLayer::Ground
        } else {
            LocLayer::Wall
        },
        shape: if barrier { 10 } else { 0 },
        angle: if barrier { 1 } else { 3 },
        width: 1,
        length: 1,
        footprint_width: 1,
        footprint_length: 1,
        block_walk: true,
        block_range: false,
        active: true,
        animation: -1,
        map_function: -1,
        map_scene: -1,
        force_approach: 0,
    }]);
    let mut scene = api::snapshot::SceneView {
        available: true,
        base_x: crossing.at.x - 2,
        base_z: crossing.at.z - 2,
        level: crossing.at.level,
        width: 5,
        height: 5,
        collision_flags: vec![0; 25],
    };
    if barrier {
        scene.collision_flags[12] = client::dash3d::CollisionFlag::SQ_BLOCKED;
    }
    snapshot.seed_scene(scene);
}

pub(crate) fn with_tick_reach_snapshots<R>(
    snapshot: &GameSnapshot,
    next_snapshot: &GameSnapshot,
    reach: &api::query::ReachQueryView,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    f: impl for<'a> FnOnce(&mut NativeTick<'a>, SnapshotView<'a>) -> R,
) -> R {
    with_tick_output_reach(
        snapshot,
        Some(reach),
        Truth::Unknown,
        ledger,
        tick,
        &mut Output,
        None,
        None,
        next_snapshot,
        None,
        |native, _, later| f(native, later),
    )
}

/// A tick whose snapshot view carries the host-bound world type.
pub(crate) fn with_tick_world<R>(
    snapshot: &GameSnapshot,
    world_members: Truth,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    with_tick_output_reach(
        snapshot,
        None,
        world_members,
        ledger,
        tick,
        &mut Output,
        None,
        None,
        snapshot,
        None,
        |native, _, _| f(native),
    )
}

pub(crate) fn with_tick_bank<R>(
    snapshot: &GameSnapshot,
    bank: Option<&api::bank_memory::BankMemory>,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    with_tick_output_reach(
        snapshot,
        None,
        Truth::Unknown,
        ledger,
        tick,
        &mut Output,
        bank,
        None,
        snapshot,
        None,
        |native, _, _| f(native),
    )
}

pub(crate) fn with_tick_shop<R>(
    snapshot: &GameSnapshot,
    facts: &Arc<api::service_pick::ShopKeeperFacts>,
    bank: Option<&api::bank_memory::BankMemory>,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    with_tick_output_reach(
        snapshot,
        None,
        Truth::Unknown,
        ledger,
        tick,
        &mut Output,
        bank,
        Some(facts),
        snapshot,
        None,
        |native, _, _| f(native),
    )
}

pub(crate) fn with_tick_output_bank<R>(
    snapshot: &GameSnapshot,
    bank: Option<&api::bank_memory::BankMemory>,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    output: &mut dyn NativeOutput,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    with_tick_output_reach(
        snapshot,
        None,
        Truth::Unknown,
        ledger,
        tick,
        output,
        bank,
        None,
        snapshot,
        None,
        |native, _, _| f(native),
    )
}

/// A tick whose frame carries a baked collision view, as the host's does
/// when a nav pack is loaded. Planners read it from `frame.compiled`.
pub(crate) fn with_tick_collision<R>(
    snapshot: &GameSnapshot,
    collision: nav_planner::contract::CollisionView<'_>,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    with_tick_output_reach(
        snapshot,
        None,
        Truth::Unknown,
        ledger,
        tick,
        &mut Output,
        None,
        None,
        snapshot,
        Some(collision),
        |native, _, _| f(native),
    )
}

// The world type, bank memory and same-tick observation updates use one builder.
#[expect(
    clippy::too_many_arguments,
    reason = "Explicit fixture inputs share one builder for same-tick world observations."
)]
fn with_tick_output_reach<R>(
    snapshot: &GameSnapshot,
    reach: Option<&api::query::ReachQueryView>,
    world_members: Truth,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    output: &mut dyn NativeOutput,
    bank: Option<&api::bank_memory::BankMemory>,
    shop_keepers: Option<&Arc<api::service_pick::ShopKeeperFacts>>,
    next_snapshot: &GameSnapshot,
    collision: Option<nav_planner::contract::CollisionView<'_>>,
    f: impl for<'a> FnOnce(&mut NativeTick<'a>, &'a GameSnapshot, SnapshotView<'a>) -> R,
) -> R {
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    with_tick_output_reach_selected(
        TickReachInputs {
            snapshot,
            reach,
            world_members,
            next_snapshot,
            collision,
            nav: None,
            selected: Some(selected),
        },
        ledger,
        tick,
        output,
        bank,
        shop_keepers,
        f,
    )
}

/// One tick whose host frame borrows `nav`, a test pack's zones and
/// collision (`CompiledTick::nav`).
pub(crate) fn with_tick_output_nav<R>(
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    output: &mut dyn NativeOutput,
    nav: Option<&nav_planner::contract::NavLease>,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    with_tick_output_reach_selected(
        TickReachInputs {
            snapshot,
            reach: None,
            world_members: Truth::Unknown,
            next_snapshot: snapshot,
            collision: None,
            nav,
            selected: Some(selected),
        },
        ledger,
        tick,
        output,
        None,
        None,
        |native, _, _| f(native),
    )
}

/// One tick with no selected game-data dependency, for unit tests that do not
/// consult `api::game_data` and must run in clones without staged game data.
pub(crate) fn with_tick_without_selected<R>(
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    with_tick_output_reach_selected(
        TickReachInputs {
            snapshot,
            reach: None,
            world_members: Truth::Unknown,
            next_snapshot: snapshot,
            collision: None,
            nav: None,
            selected: None,
        },
        ledger,
        tick,
        &mut Output,
        None,
        None,
        |native, _, _| f(native),
    )
}

struct TickReachInputs<'snapshot, 'reach, 'next_snapshot, 'collision, 'nav> {
    snapshot: &'snapshot GameSnapshot,
    reach: Option<&'reach api::query::ReachQueryView>,
    world_members: Truth,
    next_snapshot: &'next_snapshot GameSnapshot,
    collision: Option<nav_planner::contract::CollisionView<'collision>>,
    nav: Option<&'nav nav_planner::contract::NavLease>,
    selected: Option<Arc<api::game_data::SelectedGameData>>,
}

fn with_tick_output_reach_selected<R>(
    inputs: TickReachInputs<'_, '_, '_, '_, '_>,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    output: &mut dyn NativeOutput,
    bank: Option<&api::bank_memory::BankMemory>,
    shop_keepers: Option<&Arc<api::service_pick::ShopKeeperFacts>>,
    f: impl for<'a> FnOnce(&mut NativeTick<'a>, &'a GameSnapshot, SnapshotView<'a>) -> R,
) -> R {
    let TickReachInputs {
        snapshot,
        reach,
        world_members,
        next_snapshot,
        collision,
        nav,
        selected,
    } = inputs;
    let evidence = api::quest_progress::EvidenceStamp {
        run: RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        tick,
        sequence: tick,
    };
    let mut retained = RetainedMemory::default();
    let mut budget = ledger::TickBudget::default();
    budget.observe(tick);
    let mut actions = NativeActions { _private: () };
    let mut native = NativeTick {
        walk_danger: Some(&crate::native::AllowWalkDanger),
        pvp_globals: None,
        state: None,
        service_authority: None,
        prompt_port: None,
        actions: &mut actions,
        cx: crate::native::ActionContext {
            stage_cross: None,
            stage_progress: None,
            protected_items: None,
            bank_preferences: Default::default(),
            quester_npc_scope: Default::default(),
            walk_prereq: Default::default(),
            condition: None,
            poison_unknown_pulse: u8::MAX,
            cure_poison: crate::survival::CurePoison::WhenNeeded,
            evidence,
            observed_walk_outcome_seq: 0,
            observed_walk_cancel_reason: crate::native::WalkCancelReason::None,
            shop_keepers,
            wilderness: None,
            revision: ClientRevision::R289,
            snapshot: SnapshotView::new(Some(snapshot), evidence)
                .with_reach(reach)
                .with_world_members(world_members)
                .with_bank_memory(bank),
            retained: &mut retained,
            action_id: 0,
            active_now: Duration::from_millis(tick * 600),
            eligible_ticks: tick,
            wall_now: Instant::now(),
            ledger,
            run_policy: &mut None,
            pending_note_progress: None,
            budget: &mut budget,
            eligible: true,
        },
        output,
        pairs: None,
        frame: crate::native::HostFrame {
            here: None,
            snapshot: Some(snapshot),
            obj_names: None,
            compiled: crate::CompiledTick {
                nav,
                condition: None,
                poison_unknown_pulse: None,
                cure_poison: crate::survival::CurePoison::WhenNeeded,
                walk_danger: Some(&crate::native::AllowWalkDanger),
                wilderness: None,
                pvp_globals: None,
                selected: selected.as_deref(),
                reach: None,
                reach_flood: None,
                bank_memory: bank,
                bank_preferences: Default::default(),
                shop_keepers,
                collision,
                hold: false,
                world_members,
                interacts: Some(Vec::new()),
                service_gate: None,
            },
        },
    };
    let next_view = SnapshotView::new(Some(next_snapshot), evidence)
        .with_reach(reach)
        .with_world_members(world_members)
        .with_bank_memory(bank);
    f(&mut native, next_snapshot, next_view)
}
/// Build a tick without selected game data for tests that use only posted facts.
pub(crate) fn with_tick_without_selected_game_data<R>(
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    with_tick_output_reach_selected(
        TickReachInputs {
            snapshot,
            reach: None,
            world_members: Truth::Unknown,
            next_snapshot: snapshot,
            collision: None,
            nav: None,
            selected: None,
        },
        ledger,
        tick,
        &mut Output,
        None,
        None,
        |native, _, _| f(native),
    )
}
/// One observed tick on a budget that outlives the call, so a guardian hold
/// the test starts and ends on it ([`ledger::TickBudget::hold_begin`],
/// [`ledger::TickBudget::hold_end`]) moves on tick by tick as the slot's does
/// (`Runtime::budget`). Every other helper starts each tick from a fresh budget.
pub(crate) fn with_tick_budget<R>(
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<ledger::Ledger>>,
    budget: &mut ledger::TickBudget,
    tick: u64,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    with_tick_budget_output(snapshot, ledger, budget, tick, &mut Output, f)
}

pub(crate) fn with_tick_budget_reach<R>(
    snapshot: &GameSnapshot,
    reach: Option<&api::query::ReachQueryView>,
    ledger: &mut Option<Box<ledger::Ledger>>,
    budget: &mut ledger::TickBudget,
    tick: u64,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    with_tick_retained_reach_output(
        snapshot,
        ledger,
        budget,
        (&mut RetainedMemory::default(), None, reach),
        tick,
        &mut Output,
        f,
    )
}

pub(crate) fn with_tick_budget_output<R>(
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<ledger::Ledger>>,
    budget: &mut ledger::TickBudget,
    tick: u64,
    output: &mut dyn NativeOutput,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    with_tick_retained_output(
        snapshot,
        ledger,
        budget,
        (&mut RetainedMemory::default(), None),
        tick,
        output,
        f,
    )
}

/// [`with_tick_budget_output`] with the slot's retained cells and state
/// capability that outlive the call, as the slot's do (`Runtime::retained`):
/// every other helper starts each tick from fresh cells and no capability.
// One builder for every tick helper above: the extra parts are what a slot owns.
pub(crate) fn with_tick_retained_output<R>(
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<ledger::Ledger>>,
    budget: &mut ledger::TickBudget,
    (retained, state): (&mut RetainedMemory, Option<&crate::local_state::SlotState>),
    tick: u64,
    output: &mut dyn NativeOutput,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    with_tick_retained_reach_output(
        snapshot,
        ledger,
        budget,
        (retained, state, None),
        tick,
        output,
        f,
    )
}

fn with_tick_retained_reach_output<R>(
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<ledger::Ledger>>,
    budget: &mut ledger::TickBudget,
    (retained, state, reach): (
        &mut RetainedMemory,
        Option<&crate::local_state::SlotState>,
        Option<&api::query::ReachQueryView>,
    ),
    tick: u64,
    output: &mut dyn NativeOutput,
    f: impl FnOnce(&mut NativeTick<'_>) -> R,
) -> R {
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let evidence = api::quest_progress::EvidenceStamp {
        run: RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        tick,
        sequence: tick,
    };
    budget.observe_frame(tick, Some(snapshot));
    let mut actions = NativeActions { _private: () };
    let mut native = NativeTick {
        walk_danger: Some(&crate::native::AllowWalkDanger),
        pvp_globals: None,
        state,
        service_authority: None,
        prompt_port: None,
        actions: &mut actions,
        cx: crate::native::ActionContext {
            stage_cross: None,
            stage_progress: None,
            quester_npc_scope: Default::default(),
            walk_prereq: Default::default(),
            protected_items: None,
            bank_preferences: Default::default(),
            condition: None,
            poison_unknown_pulse: u8::MAX,
            cure_poison: crate::survival::CurePoison::WhenNeeded,
            evidence,
            observed_walk_outcome_seq: 0,
            observed_walk_cancel_reason: crate::native::WalkCancelReason::None,
            shop_keepers: None,
            wilderness: None,
            revision: ClientRevision::R289,
            snapshot: SnapshotView::new(Some(snapshot), evidence).with_reach(reach),
            retained,
            action_id: 0,
            active_now: Duration::from_millis(tick * 600),
            eligible_ticks: tick,
            wall_now: Instant::now(),
            ledger,
            run_policy: &mut None,
            pending_note_progress: None,
            budget,
            eligible: true,
        },
        output,
        pairs: None,
        frame: crate::native::HostFrame {
            here: None,
            snapshot: Some(snapshot),
            obj_names: None,
            compiled: crate::CompiledTick {
                nav: None,
                condition: None,
                poison_unknown_pulse: None,
                cure_poison: crate::survival::CurePoison::WhenNeeded,
                walk_danger: Some(&crate::native::AllowWalkDanger),
                wilderness: None,
                shop_keepers: None,
                pvp_globals: None,
                selected: Some(&data),
                reach: None,
                reach_flood: None,
                bank_memory: None,
                bank_preferences: Default::default(),
                collision: None,
                hold: false,
                world_members: Truth::Unknown,
                interacts: Some(Vec::new()),
                service_gate: None,
            },
        },
    };
    f(&mut native)
}

/// What the host does with the queued native work when a guardian hold
/// starts: it takes none of it, and dropping each action marks its request
/// unsent (`HostCustody`).
pub(crate) fn host_drops_queued_work(ledger: &mut Option<Box<ledger::Ledger>>) -> usize {
    let outbox = &mut ledger.as_mut().expect("native ledger").outbox;
    let dropped = outbox.len();
    outbox.clear();
    dropped
}

/// What the host does with the queued native work in a pass that may
/// dispatch: it takes each action (releasing its custody) and answers it
/// later, or not at all. Returns the effects it sent.
pub(crate) fn host_takes_queued_work(
    ledger: &mut Option<Box<ledger::Ledger>>,
) -> Vec<(HostAuthority, HostEffect)> {
    std::mem::take(&mut ledger.as_mut().expect("native ledger").outbox)
        .into_iter()
        .map(|mut action| {
            action.release_custody();
            (action.authority(), action.effect)
        })
        .collect()
}

/// The host accepts a request it took, on `tick`.
pub(crate) fn host_accepts(
    ledger: &mut Option<Box<ledger::Ledger>>,
    authority: &HostAuthority,
    tick: u64,
) {
    ledger.as_mut().unwrap().complete_interaction(
        authority,
        crate::native::InteractionReceipt {
            request_id: authority.request_id().get(),
            evidence: EvidenceStamp {
                run: authority.run(),
                tick,
                sequence: tick,
            },
            accepted: true,
            chat_since: 0,
        },
    );
}

fn accept_last(ledger: &mut Option<Box<ledger::Ledger>>, tick: u64, accepted: bool) {
    let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
    ledger.as_mut().unwrap().complete_interaction(
        &authority,
        crate::native::InteractionReceipt {
            request_id: authority.request_id().get(),
            evidence: EvidenceStamp {
                run: authority.run(),
                tick,
                sequence: tick,
            },
            accepted,
            chat_since: 0,
        },
    );
}
/// Complete the queued route assessment as the host does when the router
/// finishes its advisory job: the route length in ticks, or a refusal.
pub(crate) fn post_assess_receipt(
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    route_ticks: u32,
    refusal: Option<crate::native::WalkRefusal>,
) -> u64 {
    let ledger = ledger.as_mut().expect("an assessment must be queued");
    let (request_id, run) = ledger
        .outbox
        .iter()
        .rev()
        .find(|action| matches!(&action.effect, HostEffect::AssessWalk(_)))
        .map(|action| (action.request_id.get(), action.run()))
        .expect("an assessment must be queued");
    ledger.assess_receipt = Some(crate::native::AssessReceipt {
        request_id,
        evidence: EvidenceStamp {
            run,
            tick,
            sequence: tick,
        },
        assessment: None,
        detail: refusal.as_ref().map(|_| Arc::from("router found no route")),
        refusal,
        route_ticks,
        food_route: None,
    });
    request_id
}
pub(crate) fn last_route_effect(ledger: &Option<Box<ledger::Ledger>>) -> &HostEffect {
    &ledger.as_ref().unwrap().outbox.last().unwrap().effect
}
fn ready() -> GameSnapshot {
    let mut s = GameSnapshot::new();
    s.seed_ingame(2);
    s.seed_inventory(vec![], 28);
    s
}
fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}
pub(crate) fn def(id: i32, name: &str) -> ItemDefView {
    ItemDefView {
        id,
        name: Some(name.into()),
        stackable: false,
        members: false,
        base_value: 1,
        noted: false,
        certificate_link: -1,
        certificate_template: -1,
    }
}
fn ground() -> GroundItemView {
    GroundItemView {
        def: def(1944, "Egg"),
        count: 1,
        actions: vec![Some("Take".into())],
        tile: tile(3229, 3302),
        distance: 5,
    }
}
fn loc(id: i32, name: &str, op: &str) -> LocView {
    LocView {
        id,
        name: Some(name.into()),
        actions: vec![Some(op.into())],
        tile: tile(3167, 3308),
        distance: 3,
        typecode: 0,
        info: 0,
        description: None,
        layer: LocLayer::GroundDecoration,
        shape: 0,
        angle: 0,
        width: 1,
        length: 1,
        footprint_width: 1,
        footprint_length: 1,
        block_walk: false,
        block_range: false,
        active: true,
        animation: -1,
        map_function: -1,
        map_scene: -1,
        force_approach: 0,
    }
}
pub(crate) fn local_player(tile: WorldTile) -> api::snapshot::LocalPlayerView {
    api::snapshot::LocalPlayerView {
        player: api::snapshot::PlayerView {
            index: 0,
            network: tile,
            actor: api::snapshot::ActorView {
                name: None,
                actions: vec![],
                tile,
                distance: 0,
                animation: -1,
                animation_frame: 0,
                pose_animation: -1,
                orientation: 0,
                target_orientation: 0,
                overhead_text: None,
                spot_animation: -1,
                spot_animation_stamp: 0,
                health: 10,
                total_health: 10,
                face_entity: -1,
                target: None,
                moving: false,
                running: false,
                in_combat: false,
            },
            combat_level: 3,
            skill_level: 0,
            headicons: 0,
            weapon: None,
        },
        energy: 100,
        weight: 0,
        animation_update: None,
    }
}
pub(crate) fn local_player_with_network(
    rendered: WorldTile,
    network: WorldTile,
) -> api::snapshot::LocalPlayerView {
    let mut player = local_player(rendered);
    player.player.network = network;
    player
}

pub(crate) fn policy_s2_recipe_run(child: Box<dyn StepRun>) -> Box<dyn StepRun> {
    Box::new(AcquireRun {
        recipe: Arc::from("policy-s2-recipe"),
        steps: Arc::from(vec![CompiledAcquireStep {
            id: FactKey::new("policy-child"),
            advances: false,
            skip_if: Arc::new(AnyPlan { items: vec![] }),
            skip_if_summary: Arc::from("never"),
            settle: Arc::new(AllPlan { items: vec![] }),
            incoming: None,
            plan: Arc::new(WaitPlan {
                until: Arc::new(AllPlan { items: vec![] }),
                max_ticks: 2,
                park_on_timeout: false,
            }),
        }]),
        goal: None,
        max_restarts: 0,
        restarts: 0,
        pass_began_child: false,
        goal_chat_since: 0,
        current: Some(child),
        child_outcome: None,
        index: 0,
        chat_since: 0,
        settling: false,
        settle_deadline: Duration::ZERO,
        waiting_for_read: false,
        selection_since: None,
        capacity_pending: false,
        prayer_cleanup_owned: crate::combat::RaisedPrayers::empty(),
        clear_prayers: None,
        trace_events: std::collections::VecDeque::new(),
    })
}

#[test]
fn typed_bank_deposit_failure_keeps_user_text_in_acquisition_trace() {
    if !api::test_support::game_data_available() {
        return;
    }
    struct RefusedDeposit;
    impl StepRun for RefusedDeposit {
        fn poll(&mut self, _: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
            Poll::Ready(Err(ActionError::BankDeposit(
                crate::bank::ops::DepositFailure::FullStack,
            )))
        }
        fn cancel(&mut self, _: &mut NativeActions) {}
    }

    let snapshot = ready();
    let mut ledger = None;
    let mut run = policy_s2_recipe_run(Box::new(RefusedDeposit));
    assert!(matches!(
        with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| run.poll(cx))
        }),
        Poll::Ready(Err(ActionError::BankDeposit(
            crate::bank::ops::DepositFailure::FullStack
        )))
    ));
    assert!(matches!(
        run.take_trace_event(),
        Some(StepTraceEvent::Acquisition {
            outcome: AcquisitionTraceOutcome::Failed(reason),
            ..
        }) if reason.as_ref() == "bank deposit refused: full stack in bank"
    ));
}

/// An acquisition recipe's child step can own a bank transfer (a `bank` or
/// loadout child). The recipe forwards the transfer query and the interrupt,
/// so a survival click waits for the per-transfer boundary instead of
/// cancelling the transfer mid-flight (Argon review finding 5; design A6.5
/// Quester items 4 and 5).
#[test]
fn acquire_recipe_forwards_its_child_transfer_to_survival() {
    if !api::test_support::game_data_available() {
        return;
    }
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Transfer(Arc<AtomicBool>);
    impl StepRun for Transfer {
        fn poll(&mut self, _: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
            Poll::Pending
        }
        fn cancel(&mut self, _: &mut NativeActions) {}
        fn transfer_in_flight(&self) -> bool {
            !self.0.load(Ordering::Relaxed)
        }
        fn interrupt_transfer(&mut self, _: &mut NativeActions) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    let interrupted = Arc::new(AtomicBool::new(false));
    let snapshot = ready();
    let mut ledger = None;
    let mut run = policy_s2_recipe_run(Box::new(Transfer(Arc::clone(&interrupted))));
    assert!(run.transfer_in_flight());
    with_tick(&snapshot, &mut ledger, 1, |tick| {
        run.interrupt_transfer(tick.actions);
    });
    assert!(interrupted.load(Ordering::Relaxed));
    assert!(!run.transfer_in_flight());
}

pub(crate) fn post_user_input_walk_receipt(
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
) -> u64 {
    let (request_id, run) = {
        let ledger = ledger.as_ref().expect("walk request must be queued");
        let action = ledger
            .outbox
            .iter()
            .rev()
            .find(|action| matches!(&action.effect, HostEffect::Walk(_)))
            .expect("walk request must be queued");
        (action.request_id.get(), action.run())
    };
    ledger.as_mut().expect("ledger must remain present").walk = Some(crate::native::WalkReceipt {
        goal: None,
        request_id,
        evidence: EvidenceStamp {
            run,
            tick,
            sequence: tick,
        },
        end: crate::native::WalkEnd::UserInput,
        blocked: None,
        detail: None,
        refusal: None,
        assessment: None,
        escape: None,
        prereq_allow: None,
    });
    request_id
}
pub(crate) fn post_walk_receipt(
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    end: WalkEnd,
    detail: Option<&str>,
) -> u64 {
    post_walk_receipt_with(ledger, tick, end, detail, None, None)
}
pub(crate) fn post_walk_receipt_with(
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    end: WalkEnd,
    detail: Option<&str>,
    refusal: Option<crate::native::WalkRefusal>,
    blocked: Option<Arc<[nav_planner::contract::ZoneKey]>>,
) -> u64 {
    let (request_id, run) = {
        let ledger = ledger.as_ref().expect("walk request must be queued");
        let action = ledger
            .outbox
            .iter()
            .rev()
            .find(|action| matches!(&action.effect, HostEffect::Walk(_)))
            .expect("walk request must be queued");
        (action.request_id.get(), action.run())
    };
    ledger.as_mut().expect("ledger must remain present").walk = Some(crate::native::WalkReceipt {
        goal: None,
        request_id,
        evidence: EvidenceStamp {
            run,
            tick,
            sequence: tick,
        },
        end,
        blocked,
        detail: detail.map(Arc::from),
        refusal,
        assessment: None,
        escape: None,
        prereq_allow: None,
    });
    request_id
}

fn walk_retry_plan(target: WorldTile) -> WalkPlan {
    parse_walk_plan(test_args::<WalkArgs>(serde_json::json!({
        "tile": [target.x, target.z, target.level],
        "source": "walk retry test"
    })))
    .expect("valid walk retry plan")
}

#[test]
fn walk_provisioning_target_does_not_change_nearest_selection_anchor() {
    let target = tile(3224, 3200);
    let plan = walk_retry_plan(target);
    assert_eq!(plan.provisioning_anchor(), Some(target));
    assert_eq!(plan.anchor(), None);
}

fn latest_walk_request(ledger: &Option<Box<ledger::Ledger>>) -> (u64, u64) {
    let action = ledger
        .as_ref()
        .expect("ledger must be present")
        .outbox
        .iter()
        .rev()
        .find(|action| matches!(&action.effect, HostEffect::Walk(_)))
        .expect("walk request must be queued");
    let HostEffect::Walk(request) = &action.effect else {
        unreachable!();
    };
    (action.request_id.get(), request.required_after.tick)
}
fn walk_request_count(ledger: &Option<Box<ledger::Ledger>>) -> usize {
    ledger.as_ref().map_or(0, |ledger| {
        ledger
            .outbox
            .iter()
            .filter(|action| matches!(&action.effect, HostEffect::Walk(_)))
            .count()
    })
}

fn assert_terminal_walk_receipt(
    end: WalkEnd,
    detail: Option<&str>,
    refusal: Option<crate::native::WalkRefusal>,
    blocked: Option<Arc<[nav_planner::contract::ZoneKey]>>,
    expected_detail: &str,
) {
    let target = tile(3200, 3200);
    let plan = walk_retry_plan(target);
    let snapshot = ready();
    let mut ledger = None;
    let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| plan.begin(cx).unwrap())
    });
    let first_request = latest_walk_request(&ledger).0;
    assert_eq!(
        post_walk_receipt_with(&mut ledger, 2, end, detail, refusal, blocked),
        first_request
    );
    let result = with_tick(&snapshot, &mut ledger, 2, |tick| {
        with_step(tick, |cx| run.poll(cx))
    });
    assert!(
        matches!(result, Poll::Ready(Err(ActionError::Blocked(reason))) if reason.as_ref() == expected_detail),
        "the receipt must stop the walk with its original detail"
    );
    assert_eq!(walk_request_count(&ledger), 1);
    assert_eq!(latest_walk_request(&ledger).0, first_request);
    assert!(run.take_trace_event().is_none());
}

fn assert_manual_movement(result: Poll<Result<StepOutcome, ActionError>>) {
    assert!(matches!(result, Poll::Ready(Err(ActionError::UserInput))));
}
fn mapped_walk_receipt(
    end: crate::native::WalkEnd,
    detail: Option<Arc<str>>,
) -> crate::native::WalkReceipt {
    crate::native::WalkReceipt {
        goal: None,
        request_id: 7,
        evidence: EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 2,
                session: 3,
            },
            tick: 4,
            sequence: 5,
        },
        end,
        blocked: None,
        detail,
        refusal: None,
        assessment: None,
        escape: None,
        prereq_allow: None,
    }
}

#[test]
fn quest_walk_step_requires_arrival_and_preserves_refusal_or_user_input() {
    let route_end = walk_step_evidence(mapped_walk_receipt(
        crate::native::WalkEnd::RouteEnded,
        Some(Arc::from("route stopped short")),
    ));
    assert!(matches!(
        route_end,
        Err(ActionError::Blocked(detail)) if detail.as_ref() == "route stopped short"
    ));
    assert_eq!(
        walk_step_evidence(mapped_walk_receipt(crate::native::WalkEnd::UserInput, None)),
        Err(ActionError::UserInput)
    );
    assert_eq!(
        walk_step_evidence(mapped_walk_receipt(crate::native::WalkEnd::Cancelled, None)),
        Err(ActionError::Cancelled)
    );
}
#[test]
fn quest_walk_step_retries_a_failed_route_and_completes_on_arrival() {
    if !api::test_support::game_data_available() {
        return;
    }
    let target = tile(3200, 3200);
    let start = tile(3190, 3200);
    let next = tile(3191, 3200);
    let plan = walk_retry_plan(target);
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(start));
    let mut ledger = None;
    let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| plan.begin(cx).unwrap())
    });
    let initial_request = latest_walk_request(&ledger).0;

    let first_request = post_walk_receipt(
        &mut ledger,
        2,
        WalkEnd::NoPath,
        Some("temporary route failure"),
    );
    assert_eq!(first_request, initial_request);
    assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    assert_eq!(
        latest_walk_request(&ledger).0,
        first_request,
        "retry waits for a new game tick"
    );
    snapshot.seed_local_player(local_player(next));
    assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    let outbox = &ledger.as_ref().unwrap().outbox;
    let second = outbox
        .iter()
        .rev()
        .find(|action| matches!(&action.effect, HostEffect::Walk(_)))
        .unwrap();
    let second_request = second.request_id.get();
    assert_ne!(first_request, second_request);
    let HostEffect::Walk(request) = &second.effect else {
        unreachable!();
    };
    assert_eq!(request.target, target);
    assert_eq!(request.required_after.tick, 3);

    snapshot.seed_local_player(local_player(target));
    post_walk_receipt(&mut ledger, 4, WalkEnd::Arrived, None);
    assert!(matches!(
        with_tick(&snapshot, &mut ledger, 4, |tick| {
            with_step(tick, |cx| run.poll(cx))
        }),
        Poll::Ready(Ok(_))
    ));
}
fn assert_retryable_walk_receipt(
    end: WalkEnd,
    blocked: Option<Arc<[nav_planner::contract::ZoneKey]>>,
) {
    let target = tile(3200, 3200);
    let plan = walk_retry_plan(target);
    let mut snapshot = ready();
    // `RouteEnded` is a successful route terminal, but the native adapter
    // waits for observed idle movement before returning that receipt.
    snapshot.seed_local_player(local_player(tile(3195, 3200)));
    let mut ledger = None;
    let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| plan.begin(cx).unwrap())
    });
    let first_request = latest_walk_request(&ledger).0;
    assert_eq!(
        post_walk_receipt_with(
            &mut ledger,
            2,
            end,
            Some("retryable failure"),
            None,
            blocked,
        ),
        first_request
    );
    assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());

    let event = run
        .take_trace_event()
        .expect("each retry emits one trace event");
    let rendered = format!("{event:?}");
    assert!(rendered.contains("attempt: 2"));
    assert!(rendered.contains("failure_detail: \"retryable failure\""));
    assert!(run.take_trace_event().is_none());

    assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    let (retry_request, required_after_tick) = latest_walk_request(&ledger);
    assert_ne!(retry_request, first_request);
    assert_eq!(required_after_tick, 3);
    assert!(run.take_trace_event().is_none());
}

#[test]
fn quest_walk_no_path_receipt_retries() {
    if !api::test_support::game_data_available() {
        return;
    }
    assert_retryable_walk_receipt(WalkEnd::NoPath, None);
}

#[test]
fn quest_walk_route_ended_receipt_retries() {
    if !api::test_support::game_data_available() {
        return;
    }
    assert_retryable_walk_receipt(WalkEnd::RouteEnded, None);
}

#[test]
fn quest_walk_stalled_receipt_retries() {
    if !api::test_support::game_data_available() {
        return;
    }
    assert_retryable_walk_receipt(
        WalkEnd::Stalled(Arc::new(crate::native::WalkStall {
            at: tile(3190, 3200),
            aiming: tile(3200, 3200),
            why: crate::native::WalkStallReason::EndBlocked,
            tries: 1,
        })),
        None,
    );
}

#[test]
fn quest_walk_failed_receipt_retries_when_blocked_zone_list_is_empty() {
    if !api::test_support::game_data_available() {
        return;
    }
    let empty_zones: Arc<[nav_planner::contract::ZoneKey]> =
        Vec::<nav_planner::contract::ZoneKey>::new().into();
    assert_retryable_walk_receipt(WalkEnd::Failed, Some(empty_zones));
}

#[test]
fn quest_walk_risk_refusals_stop_without_retry() {
    if !api::test_support::game_data_available() {
        return;
    }
    assert_terminal_walk_receipt(
        WalkEnd::Refused,
        Some("route refused by risk assessment"),
        Some(crate::native::WalkRefusal::Unsurvivable),
        None,
        "route refused by risk assessment",
    );
    assert_terminal_walk_receipt(
        WalkEnd::NoPath,
        None,
        Some(crate::native::WalkRefusal::Unsurvivable),
        None,
        "route is unsurvivable",
    );
}

#[test]
fn quest_walk_blocked_danger_zones_stop_without_retry() {
    if !api::test_support::game_data_available() {
        return;
    }
    assert_terminal_walk_receipt(
        WalkEnd::NoPath,
        Some("route requires a blocked danger zone"),
        None,
        Some(Arc::from([nav_planner::contract::ZoneKey::Zone(0)])),
        "route requires a blocked danger zone",
    );
}

#[test]
fn quest_walk_entrance_requirement_stops_without_retry() {
    if !api::test_support::game_data_available() {
        return;
    }
    assert_terminal_walk_receipt(
        WalkEnd::Blocked,
        Some("entrance requires a missing item"),
        None,
        None,
        "entrance requires a missing item",
    );
}

#[test]
fn quest_walk_aborted_receipt_stops_without_retry() {
    if !api::test_support::game_data_available() {
        return;
    }
    assert_terminal_walk_receipt(
        WalkEnd::Aborted,
        Some("walk was aborted"),
        None,
        None,
        "walk was aborted",
    );
}

#[test]
fn quest_walk_user_input_and_cancelled_stop_without_retry() {
    if !api::test_support::game_data_available() {
        return;
    }
    let failures = [
        (WalkEnd::UserInput, ActionError::UserInput),
        (WalkEnd::Cancelled, ActionError::Cancelled),
    ];

    for (end, expected) in failures {
        let plan = walk_retry_plan(tile(3200, 3200));
        let snapshot = ready();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        let first_request = latest_walk_request(&ledger).0;
        assert_eq!(post_walk_receipt(&mut ledger, 2, end, None), first_request);
        let result = with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        });
        assert!(
            matches!(result, Poll::Ready(Err(error)) if error == expected),
            "typed walk failure must end the step at once"
        );
        assert_eq!(walk_request_count(&ledger), 1);
        assert_eq!(latest_walk_request(&ledger).0, first_request);
        assert!(run.take_trace_event().is_none());
    }
}

#[test]
fn quest_walk_relocated_receipt_ends_the_step_without_a_retry_or_a_blocked_stop() {
    if !api::test_support::game_data_available() {
        return;
    }
    let relocation = Arc::new(crate::native::WalkRelocation {
        from: tile(3190, 3200),
        at: tile(2772, 2794),
    });
    let plan = walk_retry_plan(tile(3200, 3200));
    let snapshot = ready();
    let mut ledger = None;
    let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| plan.begin(cx).unwrap())
    });
    let first_request = latest_walk_request(&ledger).0;
    assert_eq!(
        post_walk_receipt(
            &mut ledger,
            2,
            WalkEnd::Relocated(Arc::clone(&relocation)),
            None
        ),
        first_request
    );
    let result = with_tick(&snapshot, &mut ledger, 2, |tick| {
        with_step(tick, |cx| run.poll(cx))
    });
    assert!(
        matches!(result, Poll::Ready(Err(ActionError::Relocated(found))) if found == relocation),
        "the step ends with the typed relocation, not NoPath or Blocked"
    );
    assert_eq!(
        walk_request_count(&ledger),
        1,
        "no fresh plan toward the old goal"
    );
}

#[test]
fn quest_walk_missing_quest_evidence_waits_one_observed_tick_without_retry() {
    if !api::test_support::game_data_available() {
        return;
    }
    let gates: Arc<[api::selected::QuestGate]> = Arc::from([api::selected::QuestGate::Complete(
        FactKey::new("walk-gate"),
    )]);
    let plan = walk_retry_plan(tile(3200, 3200));
    let snapshot = ready();
    let mut ledger = None;
    let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| plan.begin(cx).unwrap())
    });
    let first_request = latest_walk_request(&ledger).0;
    assert_eq!(
        post_walk_receipt(
            &mut ledger,
            2,
            WalkEnd::NeedsEvidence(Arc::clone(&gates)),
            None,
        ),
        first_request
    );
    for _ in 0..2 {
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert_eq!(walk_request_count(&ledger), 1);
    }
    let result = with_tick(&snapshot, &mut ledger, 3, |tick| {
        with_step(tick, |cx| run.poll(cx))
    });
    assert!(
        matches!(&result, Poll::Ready(Err(ActionError::NeedsEvidence(actual))) if actual == &gates),
        "the same typed refusal ends the step after one observed evidence tick"
    );
    assert_eq!(walk_request_count(&ledger), 1);
    assert_eq!(latest_walk_request(&ledger).0, first_request);
    assert!(run.take_trace_event().is_none());
}

#[test]
fn quest_walk_retry_begin_defers_when_the_tick_budget_is_exhausted() {
    if !api::test_support::game_data_available() {
        return;
    }
    let plan = walk_retry_plan(tile(3200, 3200));
    let snapshot = ready();
    let mut ledger = None;
    let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| plan.begin(cx).unwrap())
    });
    let first_request = latest_walk_request(&ledger).0;
    post_walk_receipt(&mut ledger, 2, WalkEnd::NoPath, Some("first route failure"));
    assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    assert!(run.take_trace_event().is_some());

    assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
        for _ in 0..32 {
            assert!(tick.cx.budget.transition());
        }
        assert!(!tick.cx.budget.transition());
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    assert_eq!(walk_request_count(&ledger), 1);
    assert_eq!(latest_walk_request(&ledger).0, first_request);

    assert!(with_tick(&snapshot, &mut ledger, 4, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    let second_request = latest_walk_request(&ledger).0;
    assert_ne!(second_request, first_request);
    assert_eq!(walk_request_count(&ledger), 1);

    post_walk_receipt(
        &mut ledger,
        5,
        WalkEnd::NoPath,
        Some("second route failure"),
    );
    assert!(with_tick(&snapshot, &mut ledger, 5, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    assert!(run.take_trace_event().is_some());
    assert!(with_tick(&snapshot, &mut ledger, 6, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    assert_ne!(latest_walk_request(&ledger).0, second_request);
    assert_eq!(walk_request_count(&ledger), 1);
}

#[test]
fn quest_walk_step_blocks_after_three_failures_with_the_last_detail() {
    if !api::test_support::game_data_available() {
        return;
    }
    let target = tile(3200, 3200);
    let plan = walk_retry_plan(target);
    let snapshot = ready();
    let mut ledger = None;
    let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| plan.begin(cx).unwrap())
    });

    let mut active_request = latest_walk_request(&ledger).0;
    for attempt in 1u8..=3 {
        let failure_tick = u64::from(attempt) * 2;
        let detail = format!("route failure {attempt}");
        let failed_request =
            post_walk_receipt(&mut ledger, failure_tick, WalkEnd::NoPath, Some(&detail));
        assert_eq!(failed_request, active_request);
        let result = with_tick(&snapshot, &mut ledger, failure_tick, |tick| {
            with_step(tick, |cx| run.poll(cx))
        });
        if attempt < 3 {
            assert!(result.is_pending(), "attempt {attempt} must be retried");
            assert_eq!(latest_walk_request(&ledger).0, failed_request);
            assert!(with_tick(&snapshot, &mut ledger, failure_tick + 1, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            let (retry_request, required_after_tick) = latest_walk_request(&ledger);
            assert_ne!(retry_request, failed_request);
            assert_eq!(required_after_tick, failure_tick + 1);
            active_request = retry_request;
        } else {
            assert!(
                matches!(result, Poll::Ready(Err(ActionError::Blocked(reason))) if reason.as_ref() == detail),
                "the exhausted budget must keep the last route failure"
            );
        }
    }
    assert_eq!(latest_walk_request(&ledger).0, active_request);
}

#[test]
fn prereq_walk_ordinary_failures_keep_bounded_retries_and_last_detail() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(tile(3190, 3200)));
    let mut ledger = None;
    let mut run = WalkRun {
        plan: walk_retry_plan(tile(3200, 3200)),
        handle: None,
        retry: crate::native::WalkRetryState::default(),
        warning: None,
        trace_event: None,
    };
    with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| run.begin_walk(cx).unwrap())
    });
    let _: &PrereqWalk = run
        .handle
        .as_ref()
        .expect("the real prerequisite walk owns the route");
    let mut submissions = vec![latest_walk_request(&ledger).0];
    for (index, end) in [WalkEnd::NoPath, WalkEnd::RouteEnded, WalkEnd::Failed]
        .into_iter()
        .enumerate()
    {
        let attempt = index + 1;
        let failure_tick = attempt as u64 * 2;
        let detail = format!("ordinary prerequisite walk failure {attempt}");
        let request = post_walk_receipt(&mut ledger, failure_tick, end, Some(&detail));
        assert_eq!(Some(&request), submissions.last());
        let result = with_tick(&snapshot, &mut ledger, failure_tick, |tick| {
            with_step(tick, |cx| run.poll(cx))
        });
        if attempt < usize::from(crate::native::QUEST_WALK_MAX_ATTEMPTS) {
            assert!(result.is_pending());
            assert!(matches!(
                run.take_trace_event(),
                Some(StepTraceEvent::WalkRetry { attempt: retry, failure_detail })
                    if usize::from(retry) == attempt + 1 && failure_detail.as_ref() == detail
            ));
            assert!(with_tick(&snapshot, &mut ledger, failure_tick, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            assert_eq!(
                latest_walk_request(&ledger).0,
                request,
                "no same-tick retry"
            );
            assert!(with_tick(&snapshot, &mut ledger, failure_tick + 1, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            let (retry, required_after) = latest_walk_request(&ledger);
            assert_ne!(retry, request);
            assert_eq!(required_after, failure_tick + 1);
            submissions.push(retry);
        } else {
            assert!(matches!(
                result,
                Poll::Ready(Err(ActionError::Blocked(reason))) if reason.as_ref() == detail
            ));
            assert!(run.take_trace_event().is_none());
        }
    }
    assert_eq!(
        submissions.len(),
        usize::from(crate::native::QUEST_WALK_MAX_ATTEMPTS)
    );
    let terminal_requests = walk_request_count(&ledger);
    assert!(matches!(
        with_tick(&snapshot, &mut ledger, 7, |tick| {
            with_step(tick, |cx| run.poll(cx))
        }),
        Poll::Ready(Err(ActionError::Stale))
    ));
    assert_eq!(
        walk_request_count(&ledger),
        terminal_requests,
        "no fourth request"
    );
}

#[test]
fn quest_walk_step_retry_budget_resets_for_a_new_step() {
    if !api::test_support::game_data_available() {
        return;
    }
    let first_target = tile(3200, 3200);
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(tile(3190, 3200)));
    let first_plan = walk_retry_plan(first_target);
    let mut ledger = None;
    let mut first = with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| first_plan.begin(cx).unwrap())
    });
    let mut active_request = latest_walk_request(&ledger).0;

    for attempt in 1u8..=2 {
        let failure_tick = u64::from(attempt) * 2;
        let detail = format!("first step failure {attempt}");
        let failed_request =
            post_walk_receipt(&mut ledger, failure_tick, WalkEnd::NoPath, Some(&detail));
        assert_eq!(failed_request, active_request);
        assert!(with_tick(&snapshot, &mut ledger, failure_tick, |tick| {
            with_step(tick, |cx| first.poll(cx))
        })
        .is_pending());
        assert_eq!(latest_walk_request(&ledger).0, failed_request);
        assert!(with_tick(&snapshot, &mut ledger, failure_tick + 1, |tick| {
            with_step(tick, |cx| first.poll(cx))
        })
        .is_pending());
        let (retry_request, required_after_tick) = latest_walk_request(&ledger);
        assert_ne!(retry_request, failed_request);
        assert_eq!(required_after_tick, failure_tick + 1);
        active_request = retry_request;
    }

    snapshot.seed_local_player(local_player(first_target));
    let completed_request = post_walk_receipt(&mut ledger, 6, WalkEnd::Arrived, None);
    assert_eq!(completed_request, active_request);
    assert!(matches!(
        with_tick(&snapshot, &mut ledger, 6, |tick| {
            with_step(tick, |cx| first.poll(cx))
        }),
        Poll::Ready(Ok(_))
    ));

    let second_plan = walk_retry_plan(tile(3210, 3200));
    let mut second = with_tick(&snapshot, &mut ledger, 7, |tick| {
        with_step(tick, |cx| second_plan.begin(cx).unwrap())
    });
    let second_initial_request = latest_walk_request(&ledger).0;
    let failed_request = post_walk_receipt(
        &mut ledger,
        8,
        WalkEnd::NoPath,
        Some("second step first failure"),
    );
    assert_eq!(failed_request, second_initial_request);
    assert!(
        with_tick(&snapshot, &mut ledger, 8, |tick| {
            with_step(tick, |cx| second.poll(cx))
        })
        .is_pending(),
        "a new step must receive its full retry budget"
    );
    assert_eq!(latest_walk_request(&ledger).0, failed_request);
    assert!(with_tick(&snapshot, &mut ledger, 9, |tick| {
        with_step(tick, |cx| second.poll(cx))
    })
    .is_pending());
    let (second_retry_request, required_after_tick) = latest_walk_request(&ledger);
    assert_ne!(second_retry_request, second_initial_request);
    assert_eq!(required_after_tick, 9);
}

#[test]
fn quest_walk_step_keeps_needs_evidence_typed() {
    let gates: Arc<[api::selected::QuestGate]> = Arc::from([api::selected::QuestGate::Complete(
        FactKey::new("reach-gate"),
    )]);
    let error = walk_step_evidence(mapped_walk_receipt(
        crate::native::WalkEnd::NeedsEvidence(Arc::clone(&gates)),
        None,
    ))
    .unwrap_err();
    assert_eq!(
        format!("{error:?}"),
        format!("NeedsEvidence({gates:?})"),
        "quester needs typed gates, not a debug-string Blocked"
    );
}

pub(crate) fn wall_door_reach_view() -> api::query::ReachQueryView {
    let mut reachable = vec![0u32];
    reachable[0] = 1 << 4;
    let mut exact_rank = vec![u16::MAX; 9];
    exact_rank[4] = 0;
    api::query::ReachQueryView {
        available: true,
        base_x: 4,
        base_z: 4,
        level: 0,
        width: 3,
        height: 3,
        walkable: vec![0b1_1111_1111],
        reachable,
        reachable_adj: vec![1 << 4],
        adjacent_rank: exact_rank.clone(),
        exact_rank,
        step: vec![0; 9],
        canlight: Vec::new(),
    }
}

/// The open 3x3 scene under [`wall_door_reach_view`]: with it posted, the
/// reach capability reads a door it has no wall model for through that flood's
/// tile arrival, not through the straight line it falls back to without a
/// scene.
pub(crate) fn wall_door_scene() -> api::snapshot::SceneView {
    api::snapshot::SceneView {
        available: true,
        base_x: 4,
        base_z: 4,
        level: 0,
        width: 3,
        height: 3,
        collision_flags: vec![0; 9],
    }
}
fn reach_args(kind: reach::ReachKind, wait: bool) -> reach::ReachArgs {
    reach::ReachArgs {
        kind,
        op: Arc::from("Take"),
        anchor: Some(tile(3227, 3300)),
        radius: 2,
        wait_if_missing: wait,
        target_tile: None,
        reachable_only: false,
        approach: Default::default(),
    }
}
fn egg(wait: bool) -> reach::ReachArgs {
    reach_args(
        reach::ReachKind::Ground {
            id: 1944,
            obj: Arc::from("Egg"),
        },
        wait,
    )
}
fn emitted(ledger: &Option<Box<ledger::Ledger>>) -> &InteractReq {
    match &ledger.as_ref().unwrap().outbox.last().unwrap().effect {
        HostEffect::Interaction(req) => req,
        _ => panic!("unexpected walk"),
    }
}
#[test]
fn reach_takes_the_observed_stack_not_the_anchor() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut s = ready();
    s.seed_ground_items(vec![ground()]);
    let mut ledger = None;
    let _handle = with_tick(&s, &mut ledger, 1, |t| {
        t.actions
            .begin::<reach::Reach>(egg(true), &mut t.cx)
            .unwrap()
    });
    assert!(matches!(
        emitted(&ledger),
        InteractReq::Obj {
            x: 3229,
            z: 3302,
            id: Some(1944),
            ..
        }
    ));
}

#[test]
fn reach_held_transports_exact_item_identity() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = ready();
    snapshot.seed_inventory(
        vec![ItemView {
            def: def(758, "IOU"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 7,
            count: 1,
            actions: vec![Some("Read".into())],
            component_id: 0,
        }],
        28,
    );
    let mut args = reach_args(
        reach::ReachKind::Held {
            id: 758,
            obj: Arc::from("IOU"),
        },
        false,
    );
    args.op = Arc::from("Read");
    let mut ledger = None;
    let _handle = with_tick(&snapshot, &mut ledger, 1, |tick| {
        tick.actions
            .begin::<reach::Reach>(args, &mut tick.cx)
            .unwrap()
    });

    assert!(matches!(
        emitted(&ledger),
        InteractReq::Held {
            name,
            action,
            slot: Some(7),
            target_item_id: Some(758),
        } if name == "IOU" && action == "Read"
    ));
}

#[test]
fn missing_drop_waits_without_clicking_then_takes_a_spawn() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut s = ready();
    let mut ledger = None;
    let handle = with_tick(&s, &mut ledger, 1, |t| {
        t.actions
            .begin::<reach::Reach>(egg(true), &mut t.cx)
            .unwrap()
    });
    assert!(ledger.as_ref().unwrap().outbox.is_empty());
    assert!(with_tick(&s, &mut ledger, 60, |t| t.actions.poll(&handle, &mut t.cx)).is_pending());
    s.seed_ground_items(vec![ground()]);
    assert!(with_tick(&s, &mut ledger, 61, |t| t.actions.poll(&handle, &mut t.cx)).is_pending());
    assert!(matches!(
        emitted(&ledger),
        InteractReq::Obj {
            x: 3229,
            z: 3302,
            ..
        }
    ));
}
#[test]
fn unready_ground_is_not_evidence_of_a_take() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut s = GameSnapshot::new();
    let mut ledger = None;
    let handle = with_tick(&s, &mut ledger, 1, |t| {
        t.actions
            .begin::<reach::Reach>(egg(true), &mut t.cx)
            .unwrap()
    });
    assert!(with_tick(&s, &mut ledger, 2, |t| t.actions.poll(&handle, &mut t.cx)).is_pending());
    s.seed_ingame(2);
    assert!(with_tick(&s, &mut ledger, 3, |t| t.actions.poll(&handle, &mut t.cx)).is_pending());
    assert!(ledger.as_ref().unwrap().outbox.is_empty());
}
#[test]
fn reach_picks_the_observed_loc_not_the_anchor() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut s = ready();
    s.seed_locs(vec![loc(1551, "Wheat", "Pick")]);
    let mut ledger = None;
    let mut args = reach_args(
        reach::ReachKind::Loc {
            id: Some(1551),
            name: Some(Arc::from("wheat")),
        },
        false,
    );
    args.op = Arc::from("Pick");
    args.anchor = None;
    let _handle = with_tick(&s, &mut ledger, 1, |t| {
        t.actions.begin::<reach::Reach>(args, &mut t.cx).unwrap()
    });
    assert!(matches!(
        emitted(&ledger),
        InteractReq::Loc {
            x: 3167,
            z: 3308,
            id: Some(1551),
            ..
        }
    ));
}

#[test]
fn reach_walks_through_an_open_door_instead_of_closing_it() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut s = ready();
    s.seed_local_player(api::snapshot::LocalPlayerView {
        player: api::snapshot::PlayerView {
            index: 0,
            network: tile(3077, 3426),
            actor: api::snapshot::ActorView {
                name: None,
                actions: vec![],
                tile: tile(3077, 3426),
                distance: 0,
                animation: -1,
                animation_frame: 0,
                pose_animation: -1,
                orientation: 0,
                target_orientation: 0,
                overhead_text: None,
                spot_animation: -1,
                spot_animation_stamp: 0,
                health: 10,
                total_health: 10,
                face_entity: -1,
                target: None,
                moving: false,
                running: false,
                in_combat: false,
            },
            combat_level: 3,
            skill_level: 0,
            headicons: 0,
            weapon: None,
        },
        energy: 100,
        weight: 0,
        animation_update: None,
    });
    let mut wheel = loc(2644, "Spinning wheel", "Spin");
    wheel.tile = tile(3081, 3430);
    wheel.distance = 4;
    let mut leaf = loc(1531, "Door", "Close");
    leaf.tile = tile(3076, 3426);
    leaf.distance = 1;
    let mut other_door = loc(1530, "Door", "Open");
    other_door.tile = tile(3077, 3431);
    other_door.distance = 5;
    s.seed_locs(vec![wheel.clone(), leaf, other_door]);
    let mut args = reach_args(
        reach::ReachKind::Loc {
            id: Some(2644),
            name: None,
        },
        false,
    );
    args.op = Arc::from("Spin");
    args.anchor = Some(wheel.tile);
    let mut ledger = None;
    let handle = with_tick(&s, &mut ledger, 1, |t| {
        t.actions.begin::<reach::Reach>(args, &mut t.cx).unwrap()
    });
    s.seed_chat_lines(vec![api::snapshot::ChatLineView {
        sequence: 1,
        text: "I can't reach that!".into(),
        type_: 0,
        username: None,
    }]);
    assert!(with_tick(&s, &mut ledger, 2, |t| t.actions.poll(&handle, &mut t.cx)).is_pending());
    match &ledger.as_ref().unwrap().outbox.last().unwrap().effect {
        HostEffect::Walk(request) => {
            assert_eq!(request.target, wheel.tile);
            assert_eq!(request.radius, 1);
        }
        HostEffect::Interaction(request) => panic!("open door recovery must walk, got {request:?}"),
        HostEffect::BankPick(_)
        | HostEffect::ServicePick(_)
        | HostEffect::AssessWalk(_)
        | HostEffect::ServerOrdered(_) => {
            panic!("open door recovery cannot select a bank or advisory")
        }
    }
    assert!(
        !ledger.as_ref().unwrap().outbox.iter().any(|entry| matches!(
            &entry.effect,
            HostEffect::Interaction(InteractReq::Loc { action, .. })
                if action.eq_ignore_ascii_case("close")
        ))
    );
}

#[test]
fn same_tick_reach_seek_retries_new_target_on_next_tick() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut initial = ready();
    initial.seed_ground_items(Vec::new());
    let mut later = ready();
    later.seed_ground_items(vec![ground()]);
    let mut ledger = None;
    let handle = with_tick_snapshots(&initial, &later, &mut ledger, 1, |tick, later| {
        let handle = tick
            .actions
            .begin::<reach::Reach>(egg(true), &mut tick.cx)
            .unwrap();
        tick.cx.emit(InteractReq::CloseModal).unwrap();
        tick.cx.snapshot = SnapshotView::new(Some(later), tick.cx.evidence());
        for _ in 0..3 {
            assert!(tick.actions.poll(&handle, &mut tick.cx).is_pending());
        }
        assert_eq!(tick.cx.ledger.as_ref().unwrap().outbox.len(), 1);
        handle
    });
    assert!(with_tick(&later, &mut ledger, 2, |tick| {
        tick.actions.poll(&handle, &mut tick.cx)
    })
    .is_pending());
    assert!(matches!(emitted(&ledger), InteractReq::Obj { .. }));
}

#[test]
fn same_tick_cant_reach_retarget_preserves_avoid_and_attempt_budget() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut initial = ready();
    let first = ground();
    let mut second = first.clone();
    second.tile = tile(3228, 3302);
    second.distance = first.distance + 1;
    initial.seed_ground_items(vec![first.clone(), second.clone()]);
    let mut later = ready();
    later.seed_ground_items(vec![first, second]);
    later.seed_chat_lines(vec![api::snapshot::ChatLineView {
        sequence: 1,
        text: "I can't reach that!".into(),
        type_: 0,
        username: None,
    }]);
    let mut ledger = None;
    let handle = with_tick_snapshots(&initial, &later, &mut ledger, 1, |tick, later| {
        let handle = tick
            .actions
            .begin::<reach::Reach>(egg(true), &mut tick.cx)
            .unwrap();
        tick.cx.snapshot = SnapshotView::new(Some(later), tick.cx.evidence());
        for _ in 0..12 {
            assert!(tick.actions.poll(&handle, &mut tick.cx).is_pending());
        }
        assert_eq!(tick.cx.ledger.as_ref().unwrap().outbox.len(), 1);
        handle
    });
    assert!(with_tick(&later, &mut ledger, 2, |tick| {
        tick.actions.poll(&handle, &mut tick.cx)
    })
    .is_pending());
    assert!(matches!(
        emitted(&ledger),
        InteractReq::Obj {
            x: 3228,
            z: 3302,
            ..
        }
    ));
}

#[test]
fn reach_cant_reach_retarget_waits_for_scene_entry_tick() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut initial = ready();
    initial.seed_local_player(local_player(tile(3227, 3300)));
    initial.seed_world(api::snapshot::WorldStateView {
        map_base_x: 3200,
        map_base_z: 3280,
        ..Default::default()
    });
    let first = ground();
    let mut second = first.clone();
    second.tile = tile(3228, 3302);
    second.distance = first.distance + 1;
    initial.seed_ground_items(vec![first.clone(), second.clone()]);

    let mut entered = ready();
    entered.seed_local_player(local_player(tile(3227, 3300)));
    entered.seed_world(api::snapshot::WorldStateView {
        map_base_x: 3208,
        map_base_z: 3280,
        ..Default::default()
    });
    entered.seed_ground_items(vec![first, second]);
    entered.seed_chat_lines(vec![api::snapshot::ChatLineView {
        sequence: 1,
        text: "I can't reach that!".into(),
        type_: 0,
        username: None,
    }]);

    let mut ledger = None;
    let handle = with_tick(&initial, &mut ledger, 1, |tick| {
        tick.actions
            .begin::<reach::Reach>(egg(true), &mut tick.cx)
            .unwrap()
    });
    assert!(matches!(
        emitted(&ledger),
        InteractReq::Obj {
            x: 3229,
            z: 3302,
            ..
        }
    ));

    with_tick_snapshots(&initial, &entered, &mut ledger, 2, |tick, entered| {
        tick.cx.budget.observe_frame(2, Some(&initial));
        tick.cx.budget.observe_frame(2, Some(entered));
        assert!(tick.cx.entered_scene());
        tick.cx.snapshot = SnapshotView::new(Some(entered), tick.cx.evidence());
        for _ in 0..12 {
            assert!(tick.actions.poll(&handle, &mut tick.cx).is_pending());
        }
        assert_eq!(
            tick.cx.ledger.as_ref().unwrap().outbox.len(),
            1,
            "same-tick wakes must not retry from the scene-entry frame"
        );
    });

    assert!(with_tick(&entered, &mut ledger, 3, |tick| {
        tick.actions.poll(&handle, &mut tick.cx)
    })
    .is_pending());
    assert_eq!(ledger.as_ref().unwrap().outbox.len(), 2);
    assert!(matches!(
        emitted(&ledger),
        InteractReq::Obj {
            x: 3228,
            z: 3302,
            ..
        }
    ));
}

#[test]
fn reach_seek_waits_for_scene_entry_before_selecting_new_target() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut initial = ready();
    initial.seed_local_player(local_player(tile(3227, 3300)));
    initial.seed_world(api::snapshot::WorldStateView {
        map_base_x: 3200,
        map_base_z: 3280,
        ..Default::default()
    });

    let mut entered = ready();
    entered.seed_local_player(local_player(tile(3227, 3300)));
    entered.seed_world(api::snapshot::WorldStateView {
        map_base_x: 3208,
        map_base_z: 3280,
        ..Default::default()
    });
    entered.seed_ground_items(vec![ground()]);

    let mut ledger = None;
    let handle = with_tick(&initial, &mut ledger, 1, |tick| {
        tick.actions
            .begin::<reach::Reach>(egg(true), &mut tick.cx)
            .unwrap()
    });
    assert!(ledger.as_ref().unwrap().outbox.is_empty());

    with_tick_snapshots(&initial, &entered, &mut ledger, 2, |tick, entered| {
        tick.cx.budget.observe_frame(1, Some(&initial));
        tick.cx.budget.observe_frame(2, Some(entered));
        assert!(tick.cx.entered_scene());
        tick.cx.snapshot = SnapshotView::new(Some(entered), tick.cx.evidence());

        for _ in 0..12 {
            assert!(tick.actions.poll(&handle, &mut tick.cx).is_pending());
        }
        assert!(
            tick.cx.ledger.as_ref().unwrap().outbox.is_empty(),
            "Seek must not click a target from the scene-entry frame"
        );
    });

    assert!(with_tick(&entered, &mut ledger, 3, |tick| {
        tick.actions.poll(&handle, &mut tick.cx)
    })
    .is_pending());
    assert!(matches!(
        emitted(&ledger),
        InteractReq::Obj {
            x: 3229,
            z: 3302,
            ..
        }
    ));
}

#[test]
fn same_tick_cant_reach_door_open_waits_for_next_tick() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut initial = ready();
    initial.seed_local_player(local_player(tile(5, 5)));
    let mut wheel = loc(2644, "Spinning wheel", "Spin");
    wheel.tile = tile(8, 5);
    let mut door = loc(1530, "Door", "Open");
    door.tile = tile(6, 5);
    door.distance = 1;
    door.layer = LocLayer::Wall;
    door.shape = 0;
    door.angle = 0;
    initial.seed_locs(vec![wheel.clone(), door.clone()]);
    let mut later = ready();
    later.seed_local_player(local_player(tile(5, 5)));
    later.seed_locs(vec![wheel.clone(), door]);
    later.seed_chat_lines(vec![api::snapshot::ChatLineView {
        sequence: 1,
        text: "I can't reach that!".into(),
        type_: 0,
        username: None,
    }]);
    let mut args = reach_args(
        reach::ReachKind::Loc {
            id: Some(2644),
            name: None,
        },
        false,
    );
    args.op = Arc::from("Spin");
    args.anchor = Some(wheel.tile);
    let flood = wall_door_reach_view();
    let mut ledger = None;
    let handle =
        with_tick_reach_snapshots(&initial, &later, &flood, &mut ledger, 1, |tick, later| {
            let handle = tick
                .actions
                .begin::<reach::Reach>(args, &mut tick.cx)
                .unwrap();
            tick.cx.snapshot = later;
            assert!(tick.actions.poll(&handle, &mut tick.cx).is_pending());
            assert_eq!(tick.cx.ledger.as_ref().unwrap().outbox.len(), 1);
            handle
        });
    assert!(with_tick_reach(&later, &flood, &mut ledger, 2, |tick| {
        tick.actions.poll(&handle, &mut tick.cx)
    })
    .is_pending());
    assert!(matches!(
        emitted(&ledger),
        InteractReq::Loc { id: Some(1530), .. }
    ));

    // Once the door wait expires, a later drain must also preserve the
    // recovery walk when this tick's event was spent elsewhere.
    with_tick_reach(&later, &flood, &mut ledger, 10, |tick| {
        assert!(tick.cx.budget.event(false));
        for _ in 0..3 {
            assert!(tick.actions.poll(&handle, &mut tick.cx).is_pending());
            assert_eq!(tick.cx.ledger.as_ref().unwrap().outbox.len(), 2);
        }
    });
    assert!(with_tick_reach(&later, &flood, &mut ledger, 11, |tick| {
        tick.actions.poll(&handle, &mut tick.cx)
    })
    .is_pending());
    assert!(matches!(
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
        HostEffect::Walk(request) if request.target == wheel.tile
    ));
}
#[test]
fn west_straight_wall_door_opens_from_engine_reachable_side_without_walk() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut s = ready();
    let mut player = local_player(tile(5, 5));
    player.player.actor.tile = tile(4, 5);
    player.player.actor.moving = true;
    s.seed_local_player(player);
    let mut wheel = loc(2644, "Spinning wheel", "Spin");
    wheel.tile = tile(8, 5);
    let mut door = loc(1530, "Door", "Open");
    door.tile = tile(6, 5);
    door.distance = 1;
    door.layer = LocLayer::Wall;
    door.shape = 0;
    door.angle = 0;
    s.seed_locs(vec![wheel.clone(), door]);

    let mut args = reach_args(
        reach::ReachKind::Loc {
            id: Some(2644),
            name: None,
        },
        false,
    );
    args.op = Arc::from("Spin");
    args.anchor = Some(wheel.tile);
    let mut ledger = None;
    let reach = wall_door_reach_view();
    let handle = with_tick_reach(&s, &reach, &mut ledger, 1, |t| {
        t.actions.begin::<reach::Reach>(args, &mut t.cx).unwrap()
    });
    s.seed_chat_lines(vec![api::snapshot::ChatLineView {
        sequence: 1,
        text: "I can't reach that!".into(),
        type_: 0,
        username: None,
    }]);

    assert!(with_tick_reach(&s, &reach, &mut ledger, 2, |t| t
        .actions
        .poll(&handle, &mut t.cx))
    .is_pending());
    assert!(matches!(
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
        HostEffect::Interaction(InteractReq::Loc {
            x: 6,
            z: 5,
            action,
            id: Some(1530),
            ..
        }) if action.eq_ignore_ascii_case("open")
    ));
    let outbox = &ledger.as_ref().unwrap().outbox;
    assert!(!outbox
        .iter()
        .any(|entry| matches!(&entry.effect, HostEffect::Walk(_))));
    assert!(!outbox.iter().any(|entry| matches!(
        &entry.effect,
        HostEffect::Interaction(InteractReq::Loc { action, .. })
            if action.eq_ignore_ascii_case("close")
    )));
}

/// TICK-FIX #8 (C-REACH-WAITDOOR): the engine's `open_door` proc deletes the
/// shut door and adds the open leaf in the op's own execution
/// (`content/scripts/doors/scripts/doors.rs2:6-20`, `loc_del` + `loc_add`),
/// so the passage's collision changes on the tick the swap is observed. The
/// fallback walks then instead of waiting out `DOOR_WAIT_MS` (still the bound).
#[test]
fn door_fallback_walks_on_the_tick_the_opened_door_is_observed() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut s = ready();
    s.seed_local_player(local_player(tile(5, 5)));
    let mut wheel = loc(2644, "Spinning wheel", "Spin");
    wheel.tile = tile(8, 5);
    let mut door = loc(1530, "Door", "Open");
    door.tile = tile(6, 5);
    door.distance = 1;
    door.layer = LocLayer::Wall;
    door.shape = 0;
    door.angle = 0;
    s.seed_locs(vec![wheel.clone(), door]);
    let mut args = reach_args(
        reach::ReachKind::Loc {
            id: Some(2644),
            name: None,
        },
        false,
    );
    args.op = Arc::from("Spin");
    args.anchor = Some(wheel.tile);
    let mut ledger = None;
    let reach = wall_door_reach_view();
    let handle = with_tick_reach(&s, &reach, &mut ledger, 1, |t| {
        t.actions.begin::<reach::Reach>(args, &mut t.cx).unwrap()
    });
    s.seed_chat_lines(vec![api::snapshot::ChatLineView {
        sequence: 1,
        text: "I can't reach that!".into(),
        type_: 0,
        username: None,
    }]);
    assert!(with_tick_reach(&s, &reach, &mut ledger, 2, |t| t
        .actions
        .poll(&handle, &mut t.cx))
    .is_pending());
    ledger.as_mut().unwrap().outbox.clear();
    // Still shut on the next tick: no walk yet.
    assert!(with_tick_reach(&s, &reach, &mut ledger, 3, |t| t
        .actions
        .poll(&handle, &mut t.cx))
    .is_pending());
    assert!(ledger.as_ref().unwrap().outbox.is_empty());
    // The swap lands: the shut door is gone and the open leaf stands beside it.
    let mut leaf = loc(1531, "Door", "Close");
    leaf.tile = tile(6, 6);
    leaf.distance = 1;
    leaf.layer = LocLayer::Wall;
    s.seed_locs(vec![wheel, leaf]);
    assert!(with_tick_reach(&s, &reach, &mut ledger, 4, |t| t
        .actions
        .poll(&handle, &mut t.cx))
    .is_pending());
    assert!(
        ledger
            .as_ref()
            .unwrap()
            .outbox
            .iter()
            .any(|entry| matches!(&entry.effect, HostEffect::Walk(_))),
        "the fallback walks on the tick the open door is observed, well inside the 5 s bound"
    );
}

#[test]
fn door_recovery_opens_after_network_arrival_while_render_trails() {
    if !api::test_support::game_data_available() {
        return;
    }
    for rendered_x in [5, 4, 0] {
        let mut s = ready();
        let mut player = local_player(tile(5, 5));
        player.player.actor.tile = tile(rendered_x, 5);
        player.player.actor.moving = rendered_x != 5;
        s.seed_local_player(player);
        let mut wheel = loc(2644, "Spinning wheel", "Spin");
        wheel.tile = tile(8, 5);
        let mut door = loc(1530, "Door", "Open");
        door.tile = tile(6, 5);
        door.distance = 1;
        door.layer = LocLayer::Wall;
        door.shape = 9;
        door.angle = 0;
        s.seed_locs(vec![wheel.clone(), door.clone()]);
        let mut args = reach_args(
            reach::ReachKind::Loc {
                id: Some(2644),
                name: None,
            },
            false,
        );
        args.op = Arc::from("Spin");
        args.anchor = Some(wheel.tile);
        // The host flood and native arrival use the network tile (5, 5).
        let mut reach = wall_door_reach_view();
        reach.reachable[0] = (1 << 4) | (1 << 7);
        reach.reachable_adj = vec![(1 << 4) | (1 << 7)];
        reach.exact_rank[7] = 1;
        reach.adjacent_rank[7] = 1;
        let mut ledger = None;
        let handle = with_tick_reach(&s, &reach, &mut ledger, 1, |t| {
            t.actions.begin::<reach::Reach>(args, &mut t.cx).unwrap()
        });
        s.seed_chat_lines(vec![api::snapshot::ChatLineView {
            sequence: 1,
            text: "I can't reach that!".into(),
            type_: 0,
            username: None,
        }]);
        assert!(with_tick_reach(&s, &reach, &mut ledger, 2, |t| t
            .actions
            .poll(&handle, &mut t.cx))
        .is_pending());
        // The reach capability operates the door from the network tile (5, 5)
        // beside it, so the recovery opens it with no walk first.
        assert!(
            !ledger
                .as_ref()
                .unwrap()
                .outbox
                .iter()
                .any(|entry| matches!(&entry.effect, HostEffect::Walk(_))),
            "rendered x={rendered_x}: no walk to a door already operable"
        );
        let result = with_tick_reach(&s, &reach, &mut ledger, 3, |t| {
            t.actions.poll(&handle, &mut t.cx)
        });
        assert!(result.is_pending(), "rendered x={rendered_x}: {result:?}");
        assert!(
            ledger.as_ref().unwrap().outbox.iter().any(|entry| matches!(
                &entry.effect,
                HostEffect::Interaction(InteractReq::Loc { action, .. })
                    if action.eq_ignore_ascii_case("open")
            )),
            "network arrival must send Open even at rendered x={rendered_x}"
        );
    }
}

#[test]
fn talk_and_interact_near_checks_use_network_position() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = ready();
    let target = tile(5, 5);
    let mut player = local_player(target);
    player.player.actor.tile = tile(0, 5);
    player.player.actor.moving = true;
    snapshot.seed_local_player(player);
    let mut ledger = None;
    let mut talk = TalkRun {
        target: dialogue::DialogueTarget::Npc {
            id: 42,
            name: Arc::from("test npc"),
        },
        tile: Some(target),
        leash: 1,
        options: dialogue::DialogueOptions::default(),
        expect_combat: None,
        walk: None,
        walk_retry: crate::native::WalkRetryState::default(),
        dialogue: None,
        started: false,
        open_page: false,
    };
    assert!(with_tick(&snapshot, &mut ledger, 1, |t| {
        with_step(t, |cx| talk.poll(cx))
    })
    .is_pending());
    assert!(talk.walk.is_none());
    assert!(talk.started);
    assert!(talk.dialogue.is_some());

    let mut ledger = None;
    let plan = InteractPlan {
        kind: egg(true).kind,
        op: Arc::from("Take"),
        modal_root: None,
        tile: Some(target),
        radius: 2,
        wait_if_missing: true,
        settle_ms: Some(20_000),
        ambiguous: false,
        default_dialogue: true,
        dialogue_options: None,
        until: None,
        target_tile: None,
        reachable_only: false,
        approach: Default::default(),
        wait_until: None,
    };
    let mut run = with_tick(&snapshot, &mut ledger, 1, |t| {
        with_step(t, |cx| plan.begin(cx).unwrap())
    });
    assert!(with_tick(&snapshot, &mut ledger, 2, |t| {
        with_step(t, |cx| run.poll(cx))
    })
    .is_pending());
    assert!(
        !ledger
            .as_ref()
            .unwrap()
            .outbox
            .iter()
            .any(|entry| { matches!(entry.effect, HostEffect::Walk(_)) }),
        "an absent interaction target must not rewalk from a lagging render"
    );
}

#[test]
fn non_straight_wall_door_route_end_before_arrival_does_not_open_the_door() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut s = ready();
    s.seed_local_player(local_player(tile(5, 5)));
    s.seed_scene(wall_door_scene());
    let mut wheel = loc(2644, "Spinning wheel", "Spin");
    wheel.tile = tile(8, 5);
    let mut door = loc(1530, "Door", "Open");
    door.tile = tile(6, 5);
    door.distance = 1;
    door.layer = LocLayer::Wall;
    door.shape = 9;
    door.angle = 0;
    s.seed_locs(vec![wheel.clone(), door.clone()]);

    let mut args = reach_args(
        reach::ReachKind::Loc {
            id: Some(2644),
            name: None,
        },
        false,
    );
    args.op = Arc::from("Spin");
    args.anchor = Some(wheel.tile);
    let mut ledger = None;
    let reach = wall_door_reach_view();
    let handle = with_tick_reach(&s, &reach, &mut ledger, 1, |t| {
        t.actions.begin::<reach::Reach>(args, &mut t.cx).unwrap()
    });
    s.seed_chat_lines(vec![api::snapshot::ChatLineView {
        sequence: 1,
        text: "I can't reach that!".into(),
        type_: 0,
        username: None,
    }]);

    assert!(with_tick_reach(&s, &reach, &mut ledger, 2, |t| t
        .actions
        .poll(&handle, &mut t.cx))
    .is_pending());
    assert!(matches!(
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
        HostEffect::Walk(request) if request.target == door.tile && request.radius == 1
    ));

    let request_id = ledger
        .as_ref()
        .unwrap()
        .outbox
        .last()
        .unwrap()
        .request_id
        .get();
    ledger.as_mut().unwrap().walk = Some(crate::native::WalkReceipt {
        goal: None,
        request_id,
        evidence: EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 3,
            sequence: 3,
        },
        end: crate::native::WalkEnd::RouteEnded,
        blocked: None,
        detail: Some(Arc::from("route stopped short")),
        refusal: None,
        assessment: None,
        escape: None,
        prereq_allow: None,
    });
    assert!(with_tick_reach(&s, &reach, &mut ledger, 3, |t| t
        .actions
        .poll(&handle, &mut t.cx))
    .is_pending());
    assert!(with_tick_reach(&s, &reach, &mut ledger, 4, |t| t
        .actions
        .poll(&handle, &mut t.cx))
    .is_pending());
    let retry = ledger.as_ref().unwrap().outbox.last().unwrap();
    assert_ne!(retry.request_id.get(), request_id);
    assert!(matches!(
        &retry.effect,
        HostEffect::Walk(request) if request.target == door.tile && request.radius == 1
    ));
    assert!(
        !ledger.as_ref().unwrap().outbox.iter().any(|entry| matches!(
            &entry.effect,
            HostEffect::Interaction(InteractReq::Loc { action, .. })
                if action.eq_ignore_ascii_case("open") || action.eq_ignore_ascii_case("close")
        ))
    );
}

#[test]
fn reach_wait_walk_preserves_typed_needs_evidence() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut s = ready();
    s.seed_local_player(local_player(tile(5, 5)));
    s.seed_scene(wall_door_scene());
    let mut wheel = loc(2644, "Spinning wheel", "Spin");
    wheel.tile = tile(8, 5);
    let mut door = loc(1530, "Door", "Open");
    door.tile = tile(6, 5);
    door.distance = 1;
    door.layer = LocLayer::Wall;
    door.shape = 9;
    door.angle = 0;
    s.seed_locs(vec![wheel.clone(), door]);

    let mut args = reach_args(
        reach::ReachKind::Loc {
            id: Some(2644),
            name: None,
        },
        false,
    );
    args.op = Arc::from("Spin");
    args.anchor = Some(wheel.tile);
    let mut ledger = None;
    let reach = wall_door_reach_view();
    let handle = with_tick_reach(&s, &reach, &mut ledger, 1, |t| {
        t.actions.begin::<reach::Reach>(args, &mut t.cx).unwrap()
    });
    s.seed_chat_lines(vec![api::snapshot::ChatLineView {
        sequence: 1,
        text: "I can't reach that!".into(),
        type_: 0,
        username: None,
    }]);
    assert!(with_tick_reach(&s, &reach, &mut ledger, 2, |t| t
        .actions
        .poll(&handle, &mut t.cx))
    .is_pending());
    assert!(matches!(
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
        HostEffect::Walk(_)
    ));
    let request_id = ledger
        .as_ref()
        .unwrap()
        .outbox
        .last()
        .unwrap()
        .request_id
        .get();
    let gates: Arc<[api::selected::QuestGate]> = Arc::from([api::selected::QuestGate::Complete(
        FactKey::new("reach-gate"),
    )]);
    ledger.as_mut().unwrap().walk = Some(crate::native::WalkReceipt {
        goal: None,
        request_id,
        evidence: EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 3,
            sequence: 3,
        },
        end: crate::native::WalkEnd::NeedsEvidence(Arc::clone(&gates)),
        blocked: None,
        detail: None,
        refusal: None,
        assessment: None,
        escape: None,
        prereq_allow: None,
    });

    assert!(with_tick_reach(&s, &reach, &mut ledger, 3, |t| {
        t.actions.poll(&handle, &mut t.cx)
    })
    .is_pending());
    let result = with_tick_reach(&s, &reach, &mut ledger, 4, |t| {
        t.actions.poll(&handle, &mut t.cx)
    });
    assert_eq!(
        format!("{result:?}"),
        format!("Ready(Err(NeedsEvidence({gates:?})))"),
        "reach must retain typed gates instead of flattening them to Blocked"
    );
}

#[test]
fn closed_door_recovery_walks_to_an_operable_side_before_opening() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut s = ready();
    let mut wheel = loc(2644, "Spinning wheel", "Spin");
    wheel.tile = tile(3081, 3430);
    let mut door = loc(1530, "Door", "Open");
    door.tile = tile(3076, 3427);
    door.distance = 1;
    s.seed_locs(vec![wheel.clone(), door.clone()]);
    let mut args = reach_args(
        reach::ReachKind::Loc {
            id: Some(2644),
            name: None,
        },
        false,
    );
    args.op = Arc::from("Spin");
    args.anchor = Some(wheel.tile);
    let mut ledger = None;
    let handle = with_tick(&s, &mut ledger, 1, |t| {
        t.actions.begin::<reach::Reach>(args, &mut t.cx).unwrap()
    });
    s.seed_chat_lines(vec![api::snapshot::ChatLineView {
        sequence: 1,
        text: "I can't reach that!".into(),
        type_: 0,
        username: None,
    }]);
    assert!(with_tick(&s, &mut ledger, 2, |t| t.actions.poll(&handle, &mut t.cx)).is_pending());
    match &ledger.as_ref().unwrap().outbox.last().unwrap().effect {
        HostEffect::Walk(request) => {
            assert_eq!(request.target, door.tile);
            assert_eq!(request.radius, 1);
        }
        HostEffect::Interaction(request) => {
            panic!("door must be approached before Open, got {request:?}")
        }
        HostEffect::BankPick(_)
        | HostEffect::ServicePick(_)
        | HostEffect::AssessWalk(_)
        | HostEffect::ServerOrdered(_) => {
            panic!("door approach cannot select a bank or advisory")
        }
    }
}

#[test]
fn vanished_clicked_loc_rejected_dispatch_fails_without_retargeting_a_replacement() {
    if !api::test_support::game_data_available() {
        return;
    }
    for kind in [
        reach::ReachKind::Loc {
            id: Some(1551),
            name: Some(Arc::from("Wheat")),
        },
        reach::ReachKind::Name {
            name: Arc::from("Wheat"),
        },
    ] {
        let mut s = ready();
        let original = loc(1551, "Wheat", "Pick");
        s.seed_locs(vec![original.clone()]);
        let mut args = reach_args(kind, false);
        args.op = Arc::from("Pick");
        args.anchor = Some(original.tile);
        args.radius = 4;
        let mut ledger = None;
        let handle = with_tick(&s, &mut ledger, 1, |t| {
            t.actions.begin::<reach::Reach>(args, &mut t.cx).unwrap()
        });
        let mut replacement = original;
        replacement.tile.x += 1;
        s.seed_locs(vec![replacement]);
        accept_last(&mut ledger, 2, false);
        assert!(matches!(
            with_tick(&s, &mut ledger, 2, |t| t.actions.poll(&handle, &mut t.cx)),
            Poll::Ready(Ok(false))
        ));
    }
}

#[test]
fn vanished_clicked_loc_with_accepted_dispatch_does_not_retarget_replacements() {
    if !api::test_support::game_data_available() {
        return;
    }
    for kind in [
        reach::ReachKind::Loc {
            id: Some(1551),
            name: Some(Arc::from("Door")),
        },
        reach::ReachKind::Name {
            name: Arc::from("Door"),
        },
    ] {
        for replacement_offset in [None, Some(0), Some(1)] {
            let mut snapshot = ready();
            let original = loc(1551, "Door", "Open");
            snapshot.seed_locs(vec![original.clone()]);
            let mut args = reach_args(kind.clone(), false);
            args.op = Arc::from("Open");
            args.anchor = Some(original.tile);
            args.radius = 4;
            let mut ledger = None;
            let handle = with_tick(&snapshot, &mut ledger, 1, |tick| {
                tick.actions
                    .begin::<reach::Reach>(args, &mut tick.cx)
                    .unwrap()
            });
            let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
            ledger.as_mut().unwrap().complete_interaction(
                &authority,
                crate::native::InteractionReceipt {
                    request_id: authority.request_id().get(),
                    evidence: EvidenceStamp {
                        run: authority.run(),
                        tick: 2,
                        sequence: 2,
                    },
                    accepted: true,
                    chat_since: 0,
                },
            );
            snapshot.seed_locs(
                replacement_offset
                    .map(|offset| {
                        let mut opened = loc(1552, "Door", "Close");
                        opened.tile = original.tile;
                        opened.tile.x += offset;
                        vec![opened]
                    })
                    .unwrap_or_default(),
            );
            assert!(matches!(
                with_tick(&snapshot, &mut ledger, 2, |tick| {
                    tick.actions.poll(&handle, &mut tick.cx)
                }),
                Poll::Ready(Ok(true))
            ));
            assert_eq!(ledger.as_ref().unwrap().outbox.len(), 1);
        }
    }
}

#[test]
fn vanished_clicked_loc_with_rejected_dispatch_fails_without_retargeting() {
    if !api::test_support::game_data_available() {
        return;
    }
    for kind in [
        reach::ReachKind::Loc {
            id: Some(1551),
            name: Some(Arc::from("Door")),
        },
        reach::ReachKind::Name {
            name: Arc::from("Door"),
        },
    ] {
        for replacement_offset in [None, Some(0), Some(1)] {
            let mut snapshot = ready();
            let original = loc(1551, "Door", "Open");
            snapshot.seed_locs(vec![original.clone()]);
            let mut args = reach_args(kind.clone(), false);
            args.op = Arc::from("Open");
            args.anchor = Some(original.tile);
            args.radius = 4;
            let mut ledger = None;
            let handle = with_tick(&snapshot, &mut ledger, 1, |tick| {
                tick.actions
                    .begin::<reach::Reach>(args, &mut tick.cx)
                    .unwrap()
            });
            let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
            ledger.as_mut().unwrap().complete_interaction(
                &authority,
                crate::native::InteractionReceipt {
                    request_id: authority.request_id().get(),
                    evidence: EvidenceStamp {
                        run: authority.run(),
                        tick: 2,
                        sequence: 2,
                    },
                    accepted: false,
                    chat_since: 0,
                },
            );
            snapshot.seed_locs(
                replacement_offset
                    .map(|offset| {
                        let mut opened = loc(1552, "Door", "Close");
                        opened.tile = original.tile;
                        opened.tile.x += offset;
                        vec![opened]
                    })
                    .unwrap_or_default(),
            );
            assert!(matches!(
                with_tick(&snapshot, &mut ledger, 2, |tick| {
                    tick.actions.poll(&handle, &mut tick.cx)
                }),
                Poll::Ready(Ok(false))
            ));
            assert_eq!(ledger.as_ref().unwrap().outbox.len(), 1);
        }
    }
}
fn with_step<R>(t: &mut NativeTick<'_>, f: impl FnOnce(&mut StepContext<'_, '_>) -> R) -> R {
    with_step_banks(t, &Arc::new(api::named_banks::NamedBankFacts::empty()), f)
}
fn with_step_banks<R>(
    t: &mut NativeTick<'_>,
    banks: &Arc<api::named_banks::NamedBankFacts>,
    f: impl FnOnce(&mut StepContext<'_, '_>) -> R,
) -> R {
    let quests = api::quest_facts::QuestCatalog::empty();
    let required_after = t.cx.evidence();
    f(&mut StepContext {
        tick: t,
        quests: &quests,
        progress: &[],
        required_after,
        banks,
        choices: &crate::quester::choices::QuestChoices::default(),
    })
}

fn path_bank_context<'a>(
    base: &CompileContext<'a>,
    bank_tile: WorldTile,
    required: bool,
) -> CompileContext<'a> {
    CompileContext {
        path: base.path,
        kind: base.kind,
        pair: base.pair,
        progress: base.progress,
        selected: base.selected,
        quests: base.quests,
        gathering: base.gathering,
        areas: base.areas,
        recipes: base.recipes,
        bank: Some(api::named_banks::NamedBank::new("Path bank", bank_tile)),
        bank_required: required,
        loadouts: base.loadouts,
        loadout_carry: base.loadout_carry,
        keep_ids: base.keep_ids,
    }
}

fn bank_pick_for_plan(
    plan: Arc<dyn StepPlan>,
    snapshot: &GameSnapshot,
    banks: &Arc<api::named_banks::NamedBankFacts>,
    ledger: &mut Option<Box<ledger::Ledger>>,
) -> Result<crate::native_bank::BankPickRequest, crate::native::ActionError> {
    let mut run = with_tick(snapshot, ledger, 1, |tick| {
        with_step_banks(tick, banks, |cx| plan.begin(cx).unwrap())
    });
    for now in 2..=5 {
        let result = with_tick(snapshot, ledger, now, |tick| {
            with_step_banks(tick, banks, |cx| run.poll(cx))
        });
        if let Some(request) = ledger.as_ref().and_then(|ledger| {
            ledger
                .outbox
                .iter()
                .find_map(|action| match &action.effect {
                    HostEffect::BankPick(request) => Some(request.clone()),
                    _ => None,
                })
        }) {
            return Ok(request);
        }
        match result {
            Poll::Pending => {}
            Poll::Ready(Err(error)) => return Err(error),
            Poll::Ready(Ok(_)) => {
                return Err(crate::native::ActionError::Unavailable(Arc::from(
                    "bank run completed without selection",
                )))
            }
        }
    }
    Err(crate::native::ActionError::Unavailable(Arc::from(
        "bank selection did not emit a request",
    )))
}

#[test]
fn bank_without_candidates_fails_before_walk_or_open() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|compile| {
        let plan = s2::compile_bank(
            test_args::<s2::BankArgs>(serde_json::json!({"op": "scan"})),
            compile,
        )
        .unwrap();
        let mut snapshot = ready();
        seed_dialogue_combat(&mut snapshot, false);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        // Select is polled on its begin tick (TICK-FIX #4), so the empty
        // candidate set fails on the first poll.
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 2, |tick| {
                with_step(tick, |cx| run.poll(cx))
            }),
            Poll::Ready(Err(crate::native::ActionError::Unavailable(reason)))
                if reason.as_ref() == "no eligible bank"
        ));
        assert!(ledger
            .as_ref()
            .is_none_or(|ledger| ledger.outbox.is_empty()));
    });
}

#[test]
fn native_bank_without_explicit_selection_opens_the_context_bank() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|compile| {
        let plan = s2::compile_bank(
            test_args::<s2::BankArgs>(serde_json::json!({"op": "scan"})),
            compile,
        )
        .unwrap();
        let mut snapshot = ready();
        seed_dialogue_combat(&mut snapshot, false);
        let bank_tile = snapshot.local_player().unwrap().player.actor.tile;
        let bank = api::named_banks::NamedBank::new("Native nearest", bank_tile);
        let banks = Arc::new(api::named_banks::NamedBankFacts::from_banks(vec![bank]));
        let mut booth = loc(2213, "Bank booth", "Use-quickly");
        booth.tile = bank_tile;
        booth.distance = 0;
        snapshot.seed_locs(vec![booth]);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step_banks(tick, &banks, |cx| plan.begin(cx).unwrap())
        });
        for now in 2..=3 {
            assert!(with_tick(&snapshot, &mut ledger, now, |tick| {
                with_step_banks(tick, &banks, |cx| run.poll(cx))
            })
            .is_pending());
        }
        let action = ledger.as_mut().unwrap().outbox.pop().unwrap();
        let HostEffect::BankPick(request) = &action.effect else {
            panic!("native bank selection must precede walking or opening");
        };
        assert!(request.explicit_bank.is_none());
        ledger.as_mut().unwrap().complete_bank_pick(
            &action.authority(),
            crate::bank::BankPickReceipt {
                request_id: action.request_id.get(),
                evidence: EvidenceStamp {
                    run: action.authority().run(),
                    tick: 3,
                    sequence: 3,
                },
                outcome: crate::bank::BankPickOutcome::Selected(crate::bank::SelectedBank {
                    bank_index: 0,
                    access_tile: bank_tile,
                    kind: crate::bank::PickKind::AirFallback,
                    access: Some(Arc::new(crate::bank::BankStandAccess {
                        bank,
                        stand_tile: bank_tile,
                        kind: crate::bank::AccessKind::Booth,
                        stand_op: 1,
                        name: None,
                        choose: None,
                    })),
                }),
            },
        );
        for now in 4..=7 {
            assert!(with_tick(&snapshot, &mut ledger, now, |tick| {
                with_step_banks(tick, &banks, |cx| run.poll(cx))
            })
            .is_pending());
            if !ledger.as_ref().unwrap().outbox.is_empty() {
                break;
            }
        }
        assert!(matches!(
            emitted(&ledger),
            InteractReq::OpenStand {
                x: 3253,
                z: 3401,
                level: 0,
                kind,
                name,
                stand_op: Some(1),
                ..
            } if kind == "booth" && name.as_deref() == Some("Bank booth")
        ));
    });
}

#[test]
fn authored_draynor_varrock_and_unmatched_tiles_select_nearest_without_explicit_bank() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|base| {
        let draynor = tile(3092, 3242);
        let varrock_west = tile(3185, 3438);
        let banks = Arc::new(api::named_banks::NamedBankFacts::from_banks(vec![
            api::named_banks::NamedBank::new("Draynor Village", draynor),
            api::named_banks::NamedBank::new("Varrock West", varrock_west),
        ]));
        for authored in [draynor, varrock_west, tile(3200, 3200)] {
            let compile = path_bank_context(base, authored, false);
            let plan = s2::compile_bank(
                test_args::<s2::BankArgs>(serde_json::json!({"op": "scan"})),
                &compile,
            )
            .unwrap();
            let mut snapshot = ready();
            snapshot.seed_local_player(local_player(tile(3100, 3240)));
            let mut ledger = None;
            let request = bank_pick_for_plan(plan, &snapshot, &banks, &mut ledger).unwrap();
            assert!(
                request.explicit_bank.is_none(),
                "authored tile {authored:?} must not constrain bank ranking"
            );
        }
    });
}

#[test]
fn required_draynor_bank_is_explicit_and_unmatched_required_bank_refuses() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|base| {
        let draynor = tile(3092, 3242);
        let banks = Arc::new(api::named_banks::NamedBankFacts::from_banks(vec![
            api::named_banks::NamedBank::new("Draynor Village", draynor),
        ]));
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(tile(3100, 3240)));
        let compile = path_bank_context(base, draynor, true);
        let plan = s2::compile_bank(
            test_args::<s2::BankArgs>(serde_json::json!({"op": "scan"})),
            &compile,
        )
        .unwrap();
        let mut ledger = None;
        let request = bank_pick_for_plan(plan, &snapshot, &banks, &mut ledger).unwrap();
        assert_eq!(request.explicit_bank, Some(0));

        let unmatched = tile(3200, 3200);
        let compile = path_bank_context(base, unmatched, true);
        let plan = s2::compile_bank(
            test_args::<s2::BankArgs>(serde_json::json!({"op": "scan"})),
            &compile,
        )
        .unwrap();
        let mut ledger = None;
        assert!(matches!(
            bank_pick_for_plan(plan, &snapshot, &banks, &mut ledger),
            Err(crate::native::ActionError::Unavailable(reason))
                if reason.as_ref() == "required bank is not in the bank catalog"
        ));
        assert!(ledger
            .as_ref()
            .is_none_or(|ledger| ledger.outbox.is_empty()));
    });
}

#[test]
fn bank_walk_manual_takeover_parks_without_opening_or_rewalking() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|base| {
        let bank_tile = tile(3200, 3200);
        let bank = api::named_banks::NamedBank::new("Path bank", bank_tile);
        let banks = Arc::new(api::named_banks::NamedBankFacts::from_banks(vec![bank]));
        let compile = path_bank_context(base, bank_tile, false);
        let plan = s2::compile_bank(
            test_args::<s2::BankArgs>(serde_json::json!({"op": "scan"})),
            &compile,
        )
        .unwrap();
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(tile(3100, 3200)));
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step_banks(tick, &banks, |cx| plan.begin(cx).unwrap())
        });
        for now in 2..=3 {
            assert!(with_tick(&snapshot, &mut ledger, now, |tick| {
                with_step_banks(tick, &banks, |cx| run.poll(cx))
            })
            .is_pending());
        }
        let action = ledger.as_mut().unwrap().outbox.pop().unwrap();
        let HostEffect::BankPick(request) = &action.effect else {
            panic!("native bank selection must precede walking");
        };
        assert!(request.explicit_bank.is_none());
        ledger.as_mut().unwrap().complete_bank_pick(
            &action.authority(),
            crate::bank::BankPickReceipt {
                request_id: action.request_id.get(),
                evidence: EvidenceStamp {
                    run: action.authority().run(),
                    tick: 3,
                    sequence: 3,
                },
                outcome: crate::bank::BankPickOutcome::Selected(crate::bank::SelectedBank {
                    bank_index: 0,
                    access_tile: bank_tile,
                    kind: crate::bank::PickKind::Reachable,
                    access: Some(Arc::new(crate::bank::BankStandAccess {
                        bank,
                        stand_tile: bank_tile,
                        kind: crate::bank::AccessKind::Booth,
                        stand_op: 1,
                        name: None,
                        choose: None,
                    })),
                }),
            },
        );
        assert!(with_tick(&snapshot, &mut ledger, 4, |tick| {
            with_step_banks(tick, &banks, |cx| run.poll(cx))
        })
        .is_pending());
        post_user_input_walk_receipt(&mut ledger, 5);
        ledger.as_mut().unwrap().outbox.clear();
        assert_manual_movement(with_tick(&snapshot, &mut ledger, 5, |tick| {
            with_step_banks(tick, &banks, |cx| run.poll(cx))
        }));
        assert!(ledger.as_ref().unwrap().outbox.is_empty());
    });
}

#[test]
fn interact_false_is_failure_not_success() {
    if !api::test_support::game_data_available() {
        return;
    }
    let s = ready();
    let mut ledger = None;
    let handle = with_tick(&s, &mut ledger, 1, |t| {
        crate::quester::prereq::reach::PrereqReach::begin(egg(false), t.actions, &mut t.cx).unwrap()
    });
    // Reach's observed-missing result is Ok(false), not an action error.
    let mut run = InteractRun {
        kind: egg(false).kind,
        op: Arc::from("Take"),
        tile: None,
        radius: 2,
        wait_if_missing: false,
        deadline: None,
        dialogue_cap: None,
        dialogue_page: None,
        missing_deadline: None,
        waiting: None,
        settle_duration: Duration::from_secs(20),
        walk: None,
        walk_retry: crate::native::WalkRetryState::default(),
        wall_fallback_tile: None,
        wall_fallback_pending: None,
        reach: Some(handle),
        default_dialogue: true,
        dialogue_options: None,
        dialogue: None,
        started: true,
        dialogue_started: None,
        dialogue_completed: false,
        accepted_tick: None,
        scene_activity_observed: false,
        scene_in_range_at_acceptance: false,
        until: None,
        until_progress: None,
        target_tile: None,
        reachable_only: false,
        approach: Default::default(),
        round_pick: None,
        retargets_left: reach::RETARGET_LIMIT,
        round_before: None,
        round_deadline: None,
        round_accepted: false,
        wait_until: None,
        open_page: false,
    };
    assert!(matches!(
        with_tick(&s, &mut ledger, 2, |t| with_step(t, |cx| run.poll(cx))),
        Poll::Ready(Err(_))
    ));
}
#[test]
fn interact_spawn_wait_is_bounded_independently_of_the_click_deadline() {
    if !api::test_support::game_data_available() {
        return;
    }
    let s = ready();
    let mut ledger = None;
    let plan = InteractPlan {
        kind: egg(true).kind,
        op: Arc::from("Take"),
        modal_root: None,
        tile: None,
        radius: 2,
        wait_if_missing: true,
        settle_ms: Some(20_000),
        ambiguous: false,
        default_dialogue: true,
        dialogue_options: None,
        until: None,
        target_tile: None,
        reachable_only: false,
        approach: Default::default(),
        wait_until: None,
    };
    let mut run = with_tick(&s, &mut ledger, 1, |t| {
        with_step(t, |cx| plan.begin(cx).unwrap())
    });
    assert!(with_tick(&s, &mut ledger, 2, |t| with_step(t, |cx| run.poll(cx))).is_pending());
    assert!(with_tick(&s, &mut ledger, 100, |t| with_step(t, |cx| run.poll(cx))).is_pending());
    assert!(ledger.as_ref().unwrap().outbox.is_empty());
    assert!(matches!(
        with_tick(&s, &mut ledger, 203, |t| with_step(t, |cx| run.poll(cx))),
        Poll::Ready(Err(ActionError::Unavailable(reason))) if reason.contains("Egg")
    ));
}

#[test]
fn missing_spawn_recovers_when_the_observed_stack_respawns() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut s = ready();
    s.seed_local_player(local_player(tile(3229, 3302)));
    let mut ledger = None;
    let plan = InteractPlan {
        kind: egg(true).kind,
        op: Arc::from("Take"),
        modal_root: None,
        tile: None,
        radius: 2,
        wait_if_missing: true,
        settle_ms: Some(20_000),
        ambiguous: false,
        default_dialogue: true,
        dialogue_options: None,
        until: None,
        target_tile: None,
        reachable_only: false,
        approach: Default::default(),
        wait_until: None,
    };
    let mut run = with_tick(&s, &mut ledger, 1, |t| {
        with_step(t, |cx| plan.begin(cx).unwrap())
    });
    assert!(with_tick(&s, &mut ledger, 2, |t| with_step(t, |cx| run.poll(cx))).is_pending());
    assert!(with_tick(&s, &mut ledger, 100, |t| with_step(t, |cx| run.poll(cx))).is_pending());
    assert!(ledger.as_ref().unwrap().outbox.is_empty());
    s.seed_ground_items(vec![ground()]);
    assert!(with_tick(&s, &mut ledger, 101, |t| with_step(t, |cx| run.poll(cx))).is_pending());
    assert!(run.waiting_for().is_none());
    assert!(
        matches!(emitted(&ledger), InteractReq::Obj {name: Some(name), action, ..} if name == "Egg" && action == "Take")
    );
    s.seed_inventory(
        vec![ItemView {
            def: def(1944, "Egg"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count: 1,
            actions: vec![],
            component_id: 0,
        }],
        28,
    );
    assert!(with_tick(&s, &mut ledger, 102, |t| with_step(t, |cx| run.poll(cx))).is_pending());
    assert!(matches!(
        with_tick(&s, &mut ledger, 103, |t| with_step(t, |cx| run.poll(cx))),
        Poll::Ready(Ok(_))
    ));
}
#[test]
fn use_on_item_target_emits_inventory_kind() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let source_id = resolve_obj(cx, "shears").unwrap();
        let target_id = resolve_obj(cx, "wool").unwrap();
        let source = ItemView {
            def: def(source_id, "Shears"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 3,
            count: 1,
            actions: vec![],
            component_id: 3214,
        };
        let target = ItemView {
            def: def(target_id, "Wool"),
            slot: 7,
            ..source.clone()
        };
        let mut snapshot = ready();
        snapshot.seed_inventory(vec![source, target], 28);
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "shears",
                "target": {"item": "wool"},
                "settle_ms": 20_000,
            })),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(matches!(
            emitted(&ledger),
            InteractReq::UseOn {
                kind,
                source_item_id: Some(source),
                source_item_slot: Some(3),
                target_item_id: Some(target),
                target_item_slot: Some(7),
                ..
            } if kind == "inv" && *source == source_id && *target == target_id
        ));
    });
}

#[test]
fn anchored_use_on_inventory_target_walks_from_network_tile() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let source_id = resolve_obj(cx, "shears").unwrap();
        let target_id = resolve_obj(cx, "wool").unwrap();
        let anchor = tile(3200, 3200);
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player_with_network(anchor, tile(3190, 3200)));
        let source = ItemView {
            def: def(source_id, "Shears"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 3,
            count: 1,
            actions: vec![],
            component_id: 3214,
        };
        let target = ItemView {
            def: def(target_id, "Wool"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 7,
            count: 1,
            actions: vec![],
            component_id: 3214,
        };
        snapshot.seed_inventory(vec![source, target], 28);
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "shears",
                "target": {"item": "wool"},
                "anchor": {"tile": [3200, 3200, 0], "source": "network tile fixture"},
                "radius": 3
            })),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |step| plan.begin(step).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(matches!(
            ledger.as_ref().unwrap().outbox.last().map(|entry| &entry.effect),
            Some(HostEffect::Walk(request)) if request.target == anchor
        ));
    });
}

/// The generic anchor walk is gated on `reach::within(tile, radius)`, so it
/// must accept any standable tile in the authored area rather than demand a
/// path onto the anchor tile.
#[test]
fn anchored_use_on_item_target_walks_the_anchor_area() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let source_id = resolve_obj(cx, "shears").unwrap();
        let target_id = resolve_obj(cx, "wool").unwrap();
        let anchor = tile(3200, 3200);
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player_with_network(anchor, tile(3190, 3200)));
        let source = ItemView {
            def: def(source_id, "Shears"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 3,
            count: 1,
            actions: vec![],
            component_id: 3214,
        };
        let target = ItemView {
            def: def(target_id, "Wool"),
            slot: 7,
            ..source.clone()
        };
        snapshot.seed_inventory(vec![source, target], 28);
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "shears",
                "target": {"item": "wool"},
                "anchor": {"tile": [3200, 3200, 0], "source": "network tile fixture"},
                "radius": 3
            })),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        let HostEffect::Walk(request) = &ledger.as_ref().unwrap().outbox[0].effect else {
            panic!("the anchored inventory target must approach its anchor");
        };
        assert_eq!(request.target, anchor);
        assert_eq!(request.radius, 3);
        assert_eq!(request.loc_id, None);
        assert_eq!(
            request.arrival,
            nav_planner::contract::ArrivalKind::Area,
            "the authored anchor radius accepts any standable tile inside it"
        );
    });
}

#[test]
fn same_tick_use_on_admission_waits_after_a_completed_interaction() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|compile| {
        let source_id = resolve_obj(compile, "shears").unwrap();
        let target_id = resolve_obj(compile, "wool").unwrap();
        let source = ItemView {
            def: def(source_id, "Shears"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 3,
            count: 1,
            actions: vec![],
            component_id: 3214,
        };
        let target = ItemView {
            def: def(target_id, "Wool"),
            slot: 7,
            ..source.clone()
        };
        let mut snapshot = ready();
        snapshot.seed_inventory(vec![source, target], 28);
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "shears", "target": {"item": "wool"}, "settle_ms": 20_000
            })),
            compile,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            let prior = tick
                .actions
                .begin::<UseOnAction>(InteractReq::CloseModal, &mut tick.cx)
                .unwrap();
            assert_eq!(tick.cx.ledger.as_ref().unwrap().outbox.len(), 1);
            accept_last(tick.cx.ledger, 1, true);
            assert!(matches!(
                tick.actions.poll(&prior, &mut tick.cx),
                Poll::Ready(Ok(_))
            ));
            let mut run = with_step(tick, |cx| plan.begin(cx).unwrap());
            for _ in 0..3 {
                assert!(with_step(tick, |cx| run.poll(cx)).is_pending());
            }
            assert!(tick.cx.ledger.as_ref().unwrap().outbox.is_empty());
            run
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(matches!(emitted(&ledger), InteractReq::UseOn {
            source_item_id: Some(source), target_item_id: Some(target), ..
        } if *source == source_id && *target == target_id));
        assert_eq!(ledger.as_ref().unwrap().outbox.len(), 1);
    });
}

#[test]
fn same_tick_composed_approaches_defer_before_native_dispatch() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|compile| {
        let anchor =
            serde_json::json!({"tile": [3220, 3200, 0], "source": "native admission fixture"});
        let plans = [
            compile_talk(test_args::<TalkArgs>(serde_json::json!({
                "npc": "fred_the_farmer", "anchor": anchor
            })), compile).unwrap(),
            compile_interact(test_args::<InteractArgs>(serde_json::json!({
                "target": {"loc": "spinningwheel"}, "op": "Spin", "anchor": anchor
            })), compile).unwrap(),
            compile_use_on(test_args::<UseOnArgs>(serde_json::json!({
                "item": "shears", "target": {"npc": "sheepunsheered"}, "anchor": anchor,
                "settle_ms": 20_000
            })), compile).unwrap(),
            s2::compile_buy(test_args::<s2::BuyArgs>(serde_json::json!({
                "shop": {"npc": "generalshopkeeper1", "anchor": anchor}, "obj": "rope", "qty": 1
            })), compile).unwrap(),
            s2::compile_make(test_args::<s2::MakeArgs>(serde_json::json!({
                "loc": {"name": "spinningwheel", "op": "Spin"}, "anchor": anchor,
                "product": "ball_of_wool", "menu": {"obj": "wool", "source": "native admission fixture"},
                "qty": 1
            })), compile).unwrap(),
        ];
        // Make is last and starts with its loc outside the observed scene.
        let make_index = plans.len() - 1;
        for (index, plan) in plans.into_iter().enumerate() {
            let mut snapshot = ready();
            snapshot.seed_local_player(local_player(tile(3200, 3200)));
            if index != make_index {
                let mut wheel = loc(
                    compile.selected.loc_by_config("spinningwheel").unwrap().id,
                    "Spinning wheel",
                    "Spin",
                );
                wheel.tile = tile(3220, 3200);
                wheel.distance = 20;
                snapshot.seed_locs(vec![wheel]);
            }
            snapshot.seed_inventory(
                vec![ItemView {
                    def: def(resolve_obj(compile, "shears").unwrap(), "Shears"),
                    container: ItemContainer::Inventory,
                    action_family: ItemActionFamily::Held,
                    slot: 0,
                    count: 1,
                    actions: vec![],
                    component_id: 3214,
                }],
                28,
            );
            let mut ledger = None;
            let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
                let mut run = with_step(tick, |cx| plan.begin(cx).unwrap());
                assert!(tick.cx.budget.event(false));
                for _ in 0..3 {
                    assert!(
                        with_step(tick, |cx| run.poll(cx)).is_pending(),
                        "plan {index}"
                    );
                }
                assert!(tick
                    .cx
                    .ledger
                    .as_ref()
                    .is_none_or(|ledger| ledger.outbox.is_empty()));
                run
            });
            assert!(
                with_tick(&snapshot, &mut ledger, 2, |tick| {
                    with_step(tick, |cx| run.poll(cx))
                })
                .is_pending(),
                "plan {index}"
            );
            assert!(
                matches!(
                    &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
                    HostEffect::Walk(request) if request.target == tile(3220, 3200)
                ),
                "plan {index}"
            );
        }
    });
}

#[test]
fn same_tick_make_trigger_retries_the_same_location_next_tick() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|compile| {
        let selected = compile.selected.loc_by_config("spinningwheel").unwrap();
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(tile(3200, 3200)));
        let mut wheel = loc(selected.id, "Spinning wheel", "Spin");
        wheel.tile = tile(3200, 3200);
        wheel.distance = 0;
        snapshot.seed_locs(vec![wheel]);
        let plan = s2::compile_make(test_args::<s2::MakeArgs>(serde_json::json!({
            "loc": {"name": "spinningwheel", "op": "Spin"},
            "anchor": {"tile": [3200, 3200, 0], "source": "native admission fixture"},
            "product": "ball_of_wool", "menu": {"obj": "wool", "source": "native admission fixture"},
            "qty": 1
        })), compile).unwrap();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            let mut run = with_step(tick, |cx| plan.begin(cx).unwrap());
            assert!(tick.cx.budget.event(false));
            for _ in 0..3 {
                assert!(with_step(tick, |cx| run.poll(cx)).is_pending());
            }
            assert!(tick
                .cx
                .ledger
                .as_ref()
                .is_none_or(|ledger| ledger.outbox.is_empty()));
            run
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(emitted(&ledger), InteractReq::Loc { id: Some(id), action, .. }
            if *id == selected.id && action == "Spin")
        );
    });
}
#[test]
fn make_walks_to_far_anchor_when_the_loc_is_not_observed() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|compile| {
        let anchor = tile(2982, 3315);
        let plan = s2::compile_make(
            test_args::<s2::MakeArgs>(serde_json::json!({
                "loc": {"name": "spinningwheel", "op": "Spin"},
                "anchor": {"tile": [2982, 3315, 0], "source": "review far-start probe"},
                "product": "ball_of_wool",
                "menu": {"obj": "wool", "source": "review far-start probe"},
                "qty": 1
            })),
            compile,
        )
        .unwrap();
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(tile(3092, 3243)));
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            let mut run = with_step(tick, |cx| plan.begin(cx).unwrap());
            assert!(tick.cx.budget.event(false));
            for _ in 0..3 {
                assert!(with_step(tick, |cx| run.poll(cx)).is_pending());
            }
            assert!(tick
                .cx
                .ledger
                .as_ref()
                .is_none_or(|ledger| ledger.outbox.is_empty()));
            run
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(matches!(
            ledger.as_ref().unwrap().outbox.last().map(|entry| &entry.effect),
            Some(HostEffect::Walk(request)) if request.target == anchor
        ));
    });
}

#[test]
fn buy_and_make_approach_from_the_network_tile() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|compile| {
        let anchor = serde_json::json!({
            "tile": [3200, 3200, 0],
            "source": "network tile fixture"
        });
        let plans = [
            s2::compile_buy(
                test_args::<s2::BuyArgs>(serde_json::json!({
                    "shop": {
                        "npc": "generalshopkeeper1",
                        "anchor": anchor
                    },
                    "obj": "rope",
                    "qty": 1
                })),
                compile,
            )
            .unwrap(),
            s2::compile_make(
                test_args::<s2::MakeArgs>(serde_json::json!({
                    "loc": {"name": "spinningwheel", "op": "Spin"},
                    "anchor": anchor,
                    "product": "ball_of_wool",
                    "menu": {"obj": "wool", "source": "network tile fixture"},
                    "qty": 1
                })),
                compile,
            )
            .unwrap(),
        ];
        for plan in plans {
            let mut snapshot = ready();
            snapshot.seed_local_player(local_player_with_network(
                tile(3200, 3200),
                tile(3193, 3200),
            ));
            let mut ledger = None;
            let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
                with_step(tick, |step| plan.begin(step).unwrap())
            });
            assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
                with_step(tick, |step| run.poll(step))
            })
            .is_pending());
            assert!(matches!(
                ledger.as_ref().unwrap().outbox.last().map(|entry| &entry.effect),
                Some(HostEffect::Walk(request)) if request.target == tile(3200, 3200)
            ));
        }
    });
}

#[test]
fn use_on_waits_for_visibility_and_uses_resolved_inventory_identity() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = api::quest_facts::QuestCatalog::empty();
    let path = FactKey::new("synthetic");
    let progress = test_progress();
    let areas = Default::default();
    let recipes = Default::default();
    let compile = CompileContext {
        path: &path,
        kind: crate::quester::path::PathKind::Quest,
        pair: None,
        progress: &progress,
        selected: &data,
        quests: &quests,
        gathering: None,
        areas: &areas,
        recipes: &recipes,
        bank: None,
        bank_required: false,
        keep_ids: &[],
        loadouts: &crate::quester::loadouts::LoadoutOverlay::new(Arc::from([]), Arc::from([])),
        loadout_carry: crate::quester::compile::empty_loadout_carry(),
    };
    let plan = compile_use_on(test_args::<UseOnArgs>(serde_json::json!({ "item": "grain", "target": {"loc": "hopper_lumbridge"}, "radius": 8, "settle_ms": 20000 })), &compile).unwrap();
    let id = resolve_obj(&compile, "grain").unwrap();
    let loc_id = resolve_loc(&compile, "hopper_lumbridge").unwrap();
    let mut s = ready();
    s.seed_inventory(
        vec![ItemView {
            def: def(id, "Grain"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 7,
            count: 1,
            actions: vec![],
            component_id: 3214,
        }],
        28,
    );
    let mut ledger = None;
    let mut run = with_tick(&s, &mut ledger, 1, |t| {
        with_step(t, |cx| plan.begin(cx).unwrap())
    });
    assert!(with_tick(&s, &mut ledger, 2, |t| with_step(t, |cx| run.poll(cx))).is_pending());
    assert!(ledger.as_ref().is_none_or(|l| l.outbox.is_empty()));
    s.seed_locs(vec![loc(loc_id, "Hopper", "Use")]);
    assert!(with_tick(&s, &mut ledger, 3, |t| with_step(t, |cx| run.poll(cx))).is_pending());
    assert!(
        matches!(emitted(&ledger), InteractReq::UseOn { name, x: 3167, z: 3308, source_item_id: Some(source), source_item_slot: Some(7), target_item_id: Some(target), .. } if name == "Grain" && *source == id && *target == loc_id)
    );
}

#[test]
fn use_on_product_continues_post_use_modal_before_settling() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        for (product_goal, chat_root) in [(true, 2100), (false, 2100), (true, -1), (false, -1)] {
            let source_id = resolve_obj(cx, "doogleleaves").unwrap();
            let target_id = resolve_obj(cx, "raw_sardine").unwrap();
            let product_id = resolve_obj(cx, "seasoned_sardine").unwrap();
            let source = ItemView {
                def: def(source_id, "Doogle leaves"),
                container: ItemContainer::Inventory,
                action_family: ItemActionFamily::Held,
                slot: 0,
                count: 1,
                actions: vec![],
                component_id: 3214,
            };
            let target = ItemView {
                def: def(target_id, "Raw sardine"),
                slot: 1,
                ..source.clone()
            };
            let product = ItemView {
                def: def(product_id, "Seasoned sardine"),
                slot: 2,
                ..source.clone()
            };
            let mut snapshot = ready();
            snapshot.seed_inventory(vec![source, target], 28);
            let plan = compile_use_on(
                test_args::<UseOnArgs>(serde_json::json!({
                    "item": "doogleleaves",
                    "target": {"item": "raw_sardine"},
                    "product": product_goal.then_some("seasoned_sardine"),
                    "settle_ms": 20_000
                })),
                cx,
            )
            .unwrap();
            let mut ledger = None;
            let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
                with_step(tick, |cx| plan.begin(cx).unwrap())
            });
            assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            assert!(matches!(
                emitted(&ledger),
                InteractReq::UseOn {
                    kind, source_item_id: Some(source), target_item_id: Some(target), ..
                } if kind == "inv" && *source == source_id && *target == target_id
            ));
            let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
            ledger.as_mut().unwrap().complete_interaction(
                &authority,
                crate::native::InteractionReceipt {
                    request_id: authority.request_id().get(),
                    evidence: EvidenceStamp {
                        run: authority.run(),
                        tick: 3,
                        sequence: 3,
                    },
                    accepted: true,
                    chat_since: 0,
                },
            );
            snapshot.seed_chat_modal(
                chat_root,
                vec!["You rub the doogle leaves over the sardine.".into()],
            );
            snapshot.seed_chat_options(vec![], 2105);
            for tick in 3..=4 {
                assert!(with_tick(&snapshot, &mut ledger, tick, |tick| {
                    with_step(tick, |cx| run.poll(cx))
                })
                .is_pending());
            }
            assert!(
                matches!(
                    emitted(&ledger),
                    InteractReq::ContinueDialog { component_id: None }
                ),
                "accepted use-on must drain root {chat_root} before product or no-product settlement"
            );
            let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
            ledger.as_mut().unwrap().complete_interaction(
                &authority,
                crate::native::InteractionReceipt {
                    request_id: authority.request_id().get(),
                    evidence: EvidenceStamp {
                        run: authority.run(),
                        tick: 5,
                        sequence: 5,
                    },
                    accepted: true,
                    chat_since: 0,
                },
            );
            snapshot.seed_chat_modal(-1, vec![]);
            snapshot.seed_chat_options(vec![], -1);
            snapshot.seed_inventory(vec![product], 28);
            let mut settled = Poll::Pending;
            for tick in 5..=15 {
                settled = with_tick(&snapshot, &mut ledger, tick, |tick| {
                    with_step(tick, |cx| run.poll(cx))
                });
                if settled.is_ready() {
                    break;
                }
            }
            assert!(
                matches!(settled, Poll::Ready(Ok(_))),
                "product goal {product_goal} must settle only after root {chat_root} is drained"
            );
        }
    });
}

#[test]
fn use_on_explicit_none_leaves_visible_pages_to_the_next_owner() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        for goal in ["until", "product", "none"] {
            for root in [2100, -1] {
                let source_id = resolve_obj(cx, "doogleleaves").unwrap();
                let target_id = resolve_obj(cx, "raw_sardine").unwrap();
                let product_id = resolve_obj(cx, "seasoned_sardine").unwrap();
                let source = ItemView {
                    def: def(source_id, "Doogle leaves"),
                    container: ItemContainer::Inventory,
                    action_family: ItemActionFamily::Held,
                    slot: 0,
                    count: 1,
                    actions: vec![],
                    component_id: 3214,
                };
                let target = ItemView {
                    def: def(target_id, "Raw sardine"),
                    slot: 1,
                    ..source.clone()
                };
                let product = ItemView {
                    def: def(product_id, "Seasoned sardine"),
                    slot: 2,
                    ..source.clone()
                };
                let mut args = serde_json::json!({
                    "item": "doogleleaves",
                    "target": {"item": "raw_sardine"},
                    "dialogue": "none"
                });
                match goal {
                    "until" => {
                        args["until"] = serde_json::json!({"obj":"seasoned_sardine","qty":1})
                    }
                    "product" => args["product"] = serde_json::json!("seasoned_sardine"),
                    _ => {}
                }
                let plan = compile_use_on(test_args::<UseOnArgs>(args), cx).unwrap();
                let mut snapshot = ready();
                snapshot.seed_inventory(vec![source, target], 28);
                if goal == "until" {
                    snapshot.seed_chat_modal(root, vec!["An existing page.".into()]);
                    snapshot.seed_chat_options(vec![], 2105);
                }
                let mut ledger = None;
                let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
                    with_step(tick, |cx| plan.begin(cx).unwrap())
                });
                assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
                    with_step(tick, |cx| run.poll(cx))
                })
                .is_pending());
                assert!(
                    matches!(emitted(&ledger), InteractReq::UseOn { kind, .. } if kind == "inv"),
                    "explicit none must not auto-continue before an until attempt"
                );
                let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
                ledger.as_mut().unwrap().complete_interaction(
                    &authority,
                    crate::native::InteractionReceipt {
                        request_id: authority.request_id().get(),
                        evidence: EvidenceStamp {
                            run: authority.run(),
                            tick: 3,
                            sequence: 3,
                        },
                        accepted: true,
                        chat_since: 0,
                    },
                );
                snapshot.seed_chat_modal(root, vec!["A post-use page.".into()]);
                snapshot.seed_chat_options(vec![], 2105);
                snapshot.seed_inventory(vec![product], 28);
                assert!(
                    matches!(
                        with_tick(&snapshot, &mut ledger, 3, |tick| {
                            with_step(tick, |cx| run.poll(cx))
                        }),
                        Poll::Ready(Ok(_))
                    ),
                    "explicit none leaves root {root} to the next owner for {goal}"
                );
                assert!(matches!(emitted(&ledger), InteractReq::UseOn { .. }));
                assert!(with_tick(&snapshot, &mut ledger, 4, |tick| {
                    tick.cx
                        .snapshot()
                        .chat_modal()
                        .is_some_and(|chat| chat.value.continue_component_id == 2105)
                }));
            }
        }
    });
}

fn use_on_footprint_fixture(
    cx: &CompileContext<'_>,
    from: WorldTile,
) -> (GameSnapshot, LocView, api::snapshot::SceneView) {
    let mut target = loc(
        resolve_loc(cx, "hopper_lumbridge").unwrap(),
        "Hopper",
        "Use",
    );
    target.shape = 10;
    target.angle = 1;
    target.width = 2;
    target.length = 3;
    target.footprint_width = 3;
    target.footprint_length = 2;
    target.force_approach = 14; // Rotates to 13: only the east side is open.
    target.distance = (from.x - target.tile.x)
        .abs()
        .max((from.z - target.tile.z).abs());
    let mut scene = api::snapshot::SceneView {
        available: true,
        base_x: target.tile.x - 4,
        base_z: target.tile.z - 3,
        level: target.tile.level,
        width: 10,
        height: 8,
        collision_flags: vec![0; 80],
    };
    for x in target.tile.x..target.tile.x + target.footprint_width {
        for z in target.tile.z..target.tile.z + target.footprint_length {
            let index = ((x - scene.base_x) * scene.height + z - scene.base_z) as usize;
            scene.collision_flags[index] = client::dash3d::CollisionFlag::SQ_BLOCKED;
        }
    }
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(from));
    snapshot.seed_scene(scene.clone());
    snapshot.seed_inventory(
        vec![ItemView {
            def: def(resolve_obj(cx, "grain").unwrap(), "Grain"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 7,
            count: 1,
            actions: vec![],
            component_id: 3214,
        }],
        28,
    );
    snapshot.seed_locs(vec![target.clone()]);
    (snapshot, target, scene)
}

#[test]
fn use_on_loc_walks_to_rotated_footprint_before_dispatch() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let origin = tile(3167, 3308);
        for offset in [-1, -3, 3] {
            let from = tile(origin.x + offset, origin.z);
            let (mut snapshot, mut target, mut scene) = use_on_footprint_fixture(cx, from);
            if offset == 3 {
                let index =
                    ((from.x - scene.base_x) * scene.height + from.z - scene.base_z) as usize;
                scene.collision_flags[index] |= client::dash3d::CollisionFlag::W_W;
                snapshot.seed_scene(scene.clone());
            }
            assert_eq!(
                api::query::loc_approach::can_operate_from(&target, &scene, from),
                Some(false)
            );
            let plan = compile_use_on(
                test_args::<UseOnArgs>(serde_json::json!({
                    "item": "grain", "target": {"loc": "hopper_lumbridge"}, "radius": 8
                })),
                cx,
            )
            .unwrap();
            let mut ledger = None;
            let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
                with_step(tick, |cx| plan.begin(cx).unwrap())
            });
            assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            assert!(
                matches!(&ledger.as_ref().unwrap().outbox[0].effect,
                    HostEffect::Walk(request) if request.target == origin
                        && request.loc_id == Some(target.id) && request.radius == 1),
                "offset {offset} must approach the selected footprint before use-on"
            );
            let walk_request = ledger.as_ref().unwrap().outbox[0].request_id;
            assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            assert_eq!(ledger.as_ref().unwrap().outbox.len(), 1);

            let stand = tile(origin.x + target.footprint_width, origin.z);
            let index = ((stand.x - scene.base_x) * scene.height + stand.z - scene.base_z) as usize;
            scene.collision_flags[index] = 0;
            snapshot.seed_scene(scene.clone());
            snapshot.seed_local_player(local_player(stand));
            target.distance = target.footprint_width;
            let mut nearer_same_id = target.clone();
            nearer_same_id.tile.x = stand.x + 1;
            nearer_same_id.distance = 1;
            let mut co_located_decoy = target.clone();
            co_located_decoy.id += 1;
            co_located_decoy.distance = 0;
            snapshot.seed_locs(vec![co_located_decoy, nearer_same_id, target.clone()]);
            assert!(with_tick(&snapshot, &mut ledger, 4, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            assert_eq!(ledger.as_ref().unwrap().outbox.len(), 1);
            assert_ne!(ledger.as_ref().unwrap().outbox[0].request_id, walk_request);
            assert!(matches!(
                emitted(&ledger),
                InteractReq::UseOn {
                    kind, x, z, target_name: Some(name),
                    source_item_id: Some(source), source_item_slot: Some(7),
                    target_item_id: Some(id), ..
                } if kind == "loc" && name == "Hopper"
                    && (*x, *z) == (origin.x, origin.z)
                    && *source == resolve_obj(cx, "grain").unwrap() && *id == target.id
            ));
        }
    });
}

#[test]
fn use_on_loc_ready_dispatch_keeps_exact_id_among_same_name_decoys() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let stand = tile(3170, 3308);
        let (mut snapshot, target, scene) = use_on_footprint_fixture(cx, stand);
        assert_eq!(
            api::query::loc_approach::can_operate_from(&target, &scene, stand),
            Some(true)
        );
        let mut decoy = target.clone();
        decoy.id += 1;
        decoy.distance = 0;
        snapshot.seed_locs(vec![decoy, target.clone()]);
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "grain", "target": {"loc": "hopper_lumbridge"}, "radius": 8
            })),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert_eq!(ledger.as_ref().unwrap().outbox.len(), 1);
        assert!(matches!(
            emitted(&ledger),
            InteractReq::UseOn { target_item_id: Some(id), .. } if *id == target.id
        ));
    });
}

#[test]
fn use_on_loc_unknown_scene_cannot_prove_readiness() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let (mut snapshot, target, mut scene) = use_on_footprint_fixture(cx, tile(3170, 3308));
        scene.available = false;
        snapshot.seed_scene(scene);
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "grain", "target": {"loc": "hopper_lumbridge"}, "radius": 8
            })),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        for tick in 2..=4 {
            assert!(with_tick(&snapshot, &mut ledger, tick, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            assert_eq!(ledger.as_ref().unwrap().outbox.len(), 1);
            assert!(matches!(&ledger.as_ref().unwrap().outbox[0].effect,
                HostEffect::Walk(request) if request.loc_id == Some(target.id)));
        }
    });
}

#[test]
fn acquire_waits_for_its_inner_settle_using_the_recipe_step_chat_mark() {
    if !api::test_support::game_data_available() {
        return;
    }
    use api::snapshot::ChatLineView;
    let line = |sequence| ChatLineView {
        sequence,
        text: "You put the grain in the hopper.".into(),
        type_: 0,
        username: None,
    };
    let mut s = ready();
    s.seed_chat_lines(vec![line(2)]);
    let plan = AcquirePlan {
        recipe: Arc::from("flour"),
        steps: Arc::from(vec![CompiledAcquireStep {
            id: FactKey::new("flour-child"),
            advances: false,
            skip_if: Arc::new(AnyPlan { items: vec![] }),
            skip_if_summary: Arc::from("never"),
            incoming: None,
            settle: Arc::new(Message {
                needles: vec!["grain in the hopper".into()],
            }),
            plan: Arc::new(WaitPlan {
                until: Arc::new(AllPlan { items: vec![] }),
                max_ticks: 2,
                park_on_timeout: false,
            }),
        }]),
        ..AcquirePlan::default()
    };
    let mut ledger = None;
    let mut run = with_tick(&s, &mut ledger, 5000, |t| {
        with_step(t, |cx| plan.begin(cx).unwrap())
    });
    assert!(with_tick(&s, &mut ledger, 5001, |t| with_step(t, |cx| run.poll(cx))).is_pending());
    assert!(with_tick(&s, &mut ledger, 5002, |t| with_step(t, |cx| run.poll(cx))).is_pending());
    s.seed_chat_lines(vec![line(3), line(2)]);
    assert!(matches!(
        with_tick(&s, &mut ledger, 5003, |t| with_step(t, |cx| run.poll(cx))),
        Poll::Ready(Ok(_))
    ));
}

#[test]
fn policy_s2_acquire_cleans_completed_child_debt_before_advancing() {
    if !api::test_support::game_data_available() {
        return;
    }
    struct CompletedChild(RaisedPrayers);
    impl StepRun for CompletedChild {
        fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
            Poll::Ready(Ok(StepOutcome {
                progress: None,
                evidence: cx.tick.cx.evidence(),
                receipt: None,
            }))
        }
        fn cancel(&mut self, _: &mut NativeActions) {}
        fn prayer_cleanup(&self) -> RaisedPrayers {
            self.0
        }
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let skin = data.prayer_by_name("Thick Skin").unwrap();
    let protect = data.prayer_by_name("Protect from Melee").unwrap();
    let mut owned = RaisedPrayers::empty();
    owned.accepted(protect.varp, true, 0);
    let varps = |raised| {
        data.prayers()
            .iter()
            .map(|row| api::snapshot::VarpView {
                index: row.varp,
                value: i32::from(row.varp == skin.varp || (raised && row.varp == protect.varp)),
            })
            .collect()
    };
    let mut snapshot = ready();
    snapshot.seed_varps(varps(true));
    let mut ledger = None;
    let mut run = policy_s2_recipe_run(Box::new(CompletedChild(owned)));
    assert!(with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    assert!(run.prayer_cleanup().contains(protect.varp));
    assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    let action = ledger.as_mut().unwrap().outbox.pop().unwrap();
    assert!(matches!(
        &action.effect,
        HostEffect::Interaction(InteractReq::IfButton { component_id })
            if *component_id == protect.button_com
    ));
    let authority = action.authority();
    ledger.as_mut().unwrap().complete_interaction(
        &authority,
        crate::native::InteractionReceipt {
            request_id: authority.request_id().get(),
            evidence: EvidenceStamp {
                run: authority.run(),
                tick: 4,
                sequence: 4,
            },
            accepted: true,
            chat_since: 0,
        },
    );
    snapshot.seed_varps(varps(false));
    assert!(matches!(
        with_tick(&snapshot, &mut ledger, 4, |tick| {
            with_step(tick, |cx| run.poll(cx))
        }),
        Poll::Ready(Ok(_))
    ));
    assert!(run.prayer_cleanup().is_empty());
    assert!(ledger.as_ref().unwrap().outbox.is_empty());
    assert_eq!(
        snapshot
            .varps()
            .iter()
            .find(|row| row.index == skin.varp)
            .unwrap()
            .value,
        1
    );
}

#[test]
fn a_disappearing_stack_is_not_success_until_held_count_grows() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut s = ready();
    s.seed_ground_items(vec![ground()]);
    let mut ledger = None;
    let handle = with_tick(&s, &mut ledger, 1, |t| {
        t.actions
            .begin::<reach::Reach>(egg(true), &mut t.cx)
            .unwrap()
    });
    s.seed_ground_items(vec![]);
    assert!(with_tick(&s, &mut ledger, 2, |t| t.actions.poll(&handle, &mut t.cx)).is_pending());
    s.seed_inventory(
        vec![ItemView {
            def: def(1944, "Egg"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count: 1,
            actions: vec![],
            component_id: 3214,
        }],
        28,
    );
    assert!(matches!(
        with_tick(&s, &mut ledger, 3, |t| t.actions.poll(&handle, &mut t.cx)),
        Poll::Ready(Ok(true))
    ));
}

fn flour_acquire_plan() -> Arc<dyn StepPlan> {
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = api::quest_facts::QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let document = crate::quester::compile::decode_cook().unwrap();
    let path =
        crate::quester::compile::compile_uncached_for_test(&document, &data, &quests).unwrap();
    path.sequences
        .iter()
        .flat_map(|sequence| &sequence.steps)
        .find(|step| step.id.0.as_ref() == "flour")
        .unwrap()
        .plan
        .clone()
}

#[test]
fn flour_acquire_resumes_at_the_bin_after_observed_grinding() {
    if !api::test_support::game_data_available() {
        return;
    }
    let line = |sequence, text: &str| ChatLineView {
        sequence,
        text: text.into(),
        type_: 0,
        username: None,
    };
    let grind = "You operate the hopper. The grain slides down the chute.";
    let consumed = "You fill a pot with the last of the flour in the bin.";
    for (lines, expected) in [
        (vec![line(2, grind)], tile(3166, 3306)),
        (vec![line(4, consumed), line(2, grind)], tile(3158, 3300)),
        (
            vec![
                line(2, grind),
                line(4, consumed),
                line(6, grind),
                line(8, "Ordinary chat"),
            ],
            tile(3166, 3306),
        ),
    ] {
        let mut s = ready();
        s.seed_inventory(
            vec![ItemView {
                def: def(1931, "Pot"),
                container: ItemContainer::Inventory,
                action_family: ItemActionFamily::Held,
                slot: 0,
                count: 1,
                actions: vec![],
                component_id: 3214,
            }],
            28,
        );
        s.seed_locs(vec![]);
        s.seed_chat_lines(lines);
        // Recovery's `near` skip predicates require observed position too.
        s.seed_local_player(api::snapshot::LocalPlayerView {
            player: api::snapshot::PlayerView {
                index: 0,
                network: tile(3209, 3215),
                actor: api::snapshot::ActorView {
                    name: None,
                    actions: vec![],
                    tile: tile(3209, 3215),
                    distance: 0,
                    animation: -1,
                    animation_frame: 0,
                    pose_animation: -1,
                    orientation: 0,
                    target_orientation: 0,
                    overhead_text: None,
                    spot_animation: -1,
                    spot_animation_stamp: -1,
                    health: 10,
                    total_health: 10,
                    face_entity: -1,
                    target: None,
                    moving: false,
                    running: false,
                    in_combat: false,
                },
                combat_level: 3,
                skill_level: 0,
                headicons: 0,
                weapon: None,
            },
            energy: 100,
            weight: 0,
            animation_update: None,
        });
        let mut ledger = None;
        let plan = flour_acquire_plan();
        let mut run = with_tick(&s, &mut ledger, 5000, |t| {
            with_step(t, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&s, &mut ledger, 5001, |t| with_step(t, |cx| run.poll(cx))).is_pending());
        match &ledger.as_ref().unwrap().outbox.last().unwrap().effect {
            HostEffect::Walk(request) => assert_eq!(request.target, expected),
            _ => panic!("recovery must return to the bin, not harvest or grind another grain"),
        }
    }
}

fn test_progress() -> crate::quester::progress::CompiledProgress {
    crate::quester::progress::CompiledProgress {
        binding: FactKey::new("journal:cook"),
        role: None,
        colour_not_started: FactKey::new("cook:0"),
        colour_in_progress: FactKey::new("cook:1"),
        colour_complete: FactKey::new("cook:2"),
        stage_keys: Arc::from(vec![
            FactKey::new("cook:0"),
            FactKey::new("cook:1"),
            FactKey::new("cook:2"),
        ]),
        rules: Arc::from([]),
        flags: Arc::from(vec![
            crate::quester::progress::CompiledProgressFlagRule {
                flag: FactKey::new("feather"),
                all: Arc::from([]),
                any: Arc::from([Arc::<str>::from("feather")]),
                count: None,
            },
            crate::quester::progress::CompiledProgressFlagRule {
                flag: FactKey::new("crystals"),
                all: Arc::from([]),
                any: Arc::from([Arc::<str>::from("crystals")]),
                count: Some(crate::quester::progress::CountCapture { max_digits: 9 }),
            },
        ]),
        monotonic: false,
    }
}

fn compile_context_test<R>(f: impl FnOnce(&CompileContext<'_>) -> R) -> R {
    compile_context_test_with_keep(&[], f)
}

fn compile_context_test_with_keep<R>(
    keep_ids: &[i32],
    f: impl FnOnce(&CompileContext<'_>) -> R,
) -> R {
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = api::quest_facts::QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let path = FactKey::new("cook");
    let progress = test_progress();
    f(&CompileContext {
        path: &path,
        kind: crate::quester::path::PathKind::Quest,
        pair: None,
        progress: &progress,
        selected: &data,
        quests: &quests,
        gathering: None,
        areas: &Default::default(),
        recipes: &Default::default(),
        bank: None,
        bank_required: false,
        keep_ids,
        loadouts: &crate::quester::loadouts::LoadoutOverlay::new(Arc::from([]), Arc::from([])),
        loadout_carry: crate::quester::compile::empty_loadout_carry(),
    })
}

#[test]
fn unequip_all_keeps_shared_protected_equipment() {
    if !api::test_support::game_data_available() {
        return;
    }
    let protected_id = 7;
    let plan = compile_context_test_with_keep(&[protected_id], |cx| {
        super::s2::compile_unequip(
            test_args::<s2::EquipArgs>(serde_json::json!({"all": true})),
            cx,
        )
        .unwrap()
    });
    let equipment = |id, name| ItemView {
        def: def(id, name),
        container: ItemContainer::Equipment,
        action_family: ItemActionFamily::Held,
        slot: 0,
        count: 1,
        actions: vec![],
        component_id: 0,
    };
    let mut snapshot = ready();
    snapshot.seed_equipment(vec![
        equipment(protected_id, "Protected"),
        equipment(42, "Other"),
    ]);
    let mut ledger = None;
    let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| plan.begin(cx).unwrap())
    });

    assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    assert!(matches!(
        emitted(&ledger),
        InteractReq::Unequip { name } if name == "Other"
    ));
}

#[test]
fn npc_near_uses_observed_tiles_and_preserves_unknown() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let id = resolve_npc(cx, "sir_vyvin").unwrap();
        let plan = compile_npc_near(
            test_args(serde_json::json!({"npc":"sir_vyvin","radius":1})),
            cx,
        )
        .unwrap();
        for (position, observed, expected) in [
            (
                Some(WorldTile {
                    x: 2984,
                    z: 3336,
                    level: 2,
                }),
                true,
                Truth::True,
            ),
            (
                Some(WorldTile {
                    x: 2983,
                    z: 3335,
                    level: 2,
                }),
                true,
                Truth::False,
            ),
            (
                Some(WorldTile {
                    x: 2985,
                    z: 3335,
                    level: 1,
                }),
                true,
                Truth::False,
            ),
            (None, true, Truth::False),
            (None, false, Truth::Unknown),
        ] {
            let mut snapshot = ready();
            if !observed {
                snapshot.seed_ingame(1);
            }
            snapshot.seed_local_player(local_player(WorldTile {
                x: 2985,
                z: 3335,
                level: 2,
            }));
            if observed {
                snapshot.seed_npcs(
                    position
                        .into_iter()
                        .map(|tile| api::snapshot::NpcView {
                            index: 42,
                            r#type: Some(id as usize),
                            name: Some("Sir Vyvin".into()),
                            actions: vec![],
                            tile,
                            distance: 0,
                            animation: -1,
                            animation_frame: 0,
                            pose_animation: -1,
                            orientation: 0,
                            target_orientation: 0,
                            overhead_text: None,
                            spot_animation: -1,
                            spot_animation_stamp: -1,
                            health: 1,
                            total_health: 1,
                            face_entity: -1,
                            target: None,
                            moving: false,
                            running: false,
                            in_combat: false,
                            level: 1,
                            size: 1,
                            network: tile,
                            x: 0,
                            z: 0,
                            yaw: 0,
                        })
                        .collect(),
                );
            }
            with_tick(&snapshot, &mut None, 1, |tick| {
                assert_eq!(
                    plan.evaluate(&PredicateContext {
                        cx: &tick.cx,
                        pairs: tick.pairs,
                        quests: cx.quests,
                        progress: &[],
                        required_after: tick.cx.evidence(),
                        chat_since: 0,
                        outcome: None,
                    }),
                    expected
                );
            });
        }
        assert!(compile_npc_near(
            test_args(serde_json::json!({"npc":"sir_vyvin","radius":-1})),
            cx
        )
        .is_err());
    });
}

#[test]
fn network_coords_spatial_predicates_use_both_actor_network_tiles() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|compile| {
        let network = WorldTile {
            x: 2984,
            z: 3336,
            level: 2,
        };
        let rendered = WorldTile {
            x: 2985,
            z: 3335,
            level: 0,
        };
        let npc_id = resolve_npc(compile, "sir_vyvin").unwrap();
        let near = Near {
            tile: network,
            radius: 0,
        };
        let npc_present = NpcPresent {
            id: npc_id,
            radius: Some(0),
        };
        let on_level = OnLevel {
            level: network.level,
        };
        let in_area = InArea {
            boxes: vec![[network.x, network.z, network.x, network.z, network.level]],
        };
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player_with_network(rendered, network));
        snapshot.seed_npcs(vec![api::snapshot::NpcView {
            index: 42,
            r#type: Some(npc_id as usize),
            name: Some("Sir Vyvin".into()),
            actions: vec![],
            tile: rendered,
            distance: 0,
            animation: -1,
            animation_frame: 0,
            pose_animation: -1,
            orientation: 0,
            target_orientation: 0,
            overhead_text: None,
            spot_animation: -1,
            spot_animation_stamp: -1,
            health: 1,
            total_health: 1,
            face_entity: -1,
            target: None,
            moving: false,
            running: false,
            in_combat: false,
            level: 1,
            size: 1,
            network,
            x: 0,
            z: 0,
            yaw: 0,
        }]);
        with_tick(&snapshot, &mut None, 1, |tick| {
            let context = PredicateContext {
                cx: &tick.cx,
                pairs: tick.pairs,
                quests: compile.quests,
                progress: &[],
                required_after: tick.cx.evidence(),
                chat_since: 0,
                outcome: None,
            };
            assert_eq!(near.evaluate(&context), Truth::True);
            assert_eq!(npc_present.evaluate(&context), Truth::True);
            assert_eq!(on_level.evaluate(&context), Truth::True);
            assert_eq!(in_area.evaluate(&context), Truth::True);
        });
    });
}

#[test]
fn resolved_npc_alias_matches_type_and_sends_display_and_observed_index() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let row = cx.selected.npc_by_config("king_bolren").unwrap();
        let mut s = ready();
        s.seed_local_player(local_player(tile(2541, 3170)));
        s.seed_npcs(vec![api::snapshot::NpcView {
            index: 42,
            r#type: Some(row.id as usize),
            name: row.display.clone(),
            actions: vec![Some("Talk-to".into())],
            tile: tile(2542, 3170),
            distance: 1,
            animation: -1,
            animation_frame: 0,
            pose_animation: -1,
            orientation: 0,
            target_orientation: 0,
            overhead_text: None,
            spot_animation: -1,
            spot_animation_stamp: -1,
            health: 1,
            total_health: 1,
            face_entity: -1,
            target: None,
            moving: false,
            running: false,
            in_combat: false,
            level: 1,
            size: 1,
            network: tile(2542, 3170),
            x: 0,
            z: 0,
            yaw: 0,
        }]);
        let present = compile_npc_present(
            test_args::<NpcArg>(serde_json::json!({"npc":"king_bolren"})),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        with_tick(&s, &mut ledger, 1, |t| {
            assert_eq!(
                present.evaluate(&PredicateContext {
                    cx: &t.cx,
                    pairs: t.pairs,
                    quests: cx.quests,
                    progress: &[],
                    required_after: t.cx.evidence(),
                    chat_since: 0,
                    outcome: None,
                }),
                Truth::True
            );
        });
        for plan in [
            compile_talk(
                test_args::<TalkArgs>(serde_json::json!({"npc":"king_bolren"})),
                cx,
            )
            .unwrap(),
            compile_interact(
                test_args::<InteractArgs>(
                    serde_json::json!({"target":{"npc":"king_bolren"},"op":"Talk-to"}),
                ),
                cx,
            )
            .unwrap(),
        ] {
            let mut ledger = None;
            let mut run = with_tick(&s, &mut ledger, 1, |t| {
                with_step(t, |cx| plan.begin(cx).unwrap())
            });
            let _ = with_tick(&s, &mut ledger, 2, |t| with_step(t, |cx| run.poll(cx)));
            assert!(
                matches!(emitted(&ledger), InteractReq::Npc {name, index:Some(42), ..} if name == "King Bolren")
            );
        }
    });
}

#[test]
fn dialogue_approaches_a_distant_npc_before_talking() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let row = cx.selected.npc_by_config("king_bolren").unwrap();
        let npc = |distance| api::snapshot::NpcView {
            index: 42,
            r#type: Some(row.id as usize),
            name: row.display.clone(),
            actions: vec![Some("Talk-to".into())],
            tile: tile(2542, 3170),
            distance,
            animation: -1,
            animation_frame: 0,
            pose_animation: -1,
            orientation: 0,
            target_orientation: 0,
            overhead_text: None,
            spot_animation: -1,
            spot_animation_stamp: -1,
            health: 1,
            total_health: 1,
            face_entity: -1,
            target: None,
            moving: false,
            running: false,
            in_combat: false,
            level: 1,
            size: 1,
            network: tile(2542, 3170),
            x: 0,
            z: 0,
            yaw: 0,
        };
        let mut far = ready();
        far.seed_local_player(local_player(tile(2534, 3170)));
        far.seed_npcs(vec![npc(8)]);
        let plan = compile_talk(
            test_args::<TalkArgs>(serde_json::json!({"npc":"king_bolren"})),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&far, &mut ledger, 1, |t| {
            with_step(t, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&far, &mut ledger, 2, |t| {
            with_step(t, |cx| run.poll(cx))
        })
        .is_pending());
        // No live flood reaches the NPC, so the router assesses the same
        // route first and its length sets the walk's budget.
        match last_route_effect(&ledger) {
            HostEffect::AssessWalk(request) => {
                assert_eq!(request.target, tile(2542, 3170));
                assert_eq!(request.radius, 1);
            }
            _ => panic!("the approach starts with a route assessment"),
        }
        post_assess_receipt(&mut ledger, 2, 12, None);
        assert!(with_tick(&far, &mut ledger, 3, |t| {
            with_step(t, |cx| run.poll(cx))
        })
        .is_pending());
        match last_route_effect(&ledger) {
            HostEffect::Walk(request) => {
                assert_eq!(request.target, tile(2542, 3170));
                assert_eq!(request.radius, 1);
            }
            _ => panic!("talked before approaching the NPC"),
        }

        let mut near = ready();
        near.seed_local_player(local_player(tile(2541, 3170)));
        near.seed_npcs(vec![npc(1)]);
        assert!(with_tick(&near, &mut ledger, 4, |t| {
            with_step(t, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(emitted(&ledger), InteractReq::Npc {name, index:Some(42), ..} if name == "King Bolren")
        );
    });
}
#[test]
fn talk_anchor_approach_uses_area_arrival_within_the_leash() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let anchor = tile(2542, 3170);
        let plan = compile_talk(
            test_args::<TalkArgs>(serde_json::json!({
                "npc": "king_bolren",
                "anchor": {
                    "tile": [2542, 3170, 0],
                    "source": "test fixture"
                },
                "leash": 10
            })),
            cx,
        )
        .unwrap();
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(tile(2528, 3180)));
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |step| plan.begin(step).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        let HostEffect::Walk(request) = &ledger.as_ref().unwrap().outbox[0].effect else {
            panic!("a talk anchor outside the leash needs an approach walk");
        };
        assert_eq!(request.target, anchor);
        assert_eq!(request.radius, 10);
        assert_eq!(
            request.arrival,
            nav_planner::contract::ArrivalKind::Area,
            "the interaction leash must accept any tile in its area"
        );
    });
}

#[test]
fn use_on_chases_a_distant_npc_without_returning_to_the_initial_anchor() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let row = cx.selected.npc_by_config("sheepunsheered").unwrap();
        let npc = |distance| api::snapshot::NpcView {
            index: 42,
            r#type: Some(row.id as usize),
            name: row.display.clone(),
            actions: vec![Some("Shear".into())],
            tile: tile(3200, 3276),
            distance,
            animation: -1,
            animation_frame: 0,
            pose_animation: -1,
            orientation: 0,
            target_orientation: 0,
            overhead_text: None,
            spot_animation: -1,
            spot_animation_stamp: -1,
            health: 1,
            total_health: 1,
            face_entity: -1,
            target: None,
            moving: false,
            running: false,
            in_combat: false,
            level: 1,
            size: 1,
            network: tile(3200, 3276),
            x: 0,
            z: 0,
            yaw: 0,
        };
        let mut far = ready();
        far.seed_local_player(local_player(tile(3200, 3273)));
        far.seed_npcs(vec![npc(4)]);
        let shears = resolve_obj(cx, "shears").unwrap();
        far.seed_inventory(
            vec![ItemView {
                def: def(shears, "Shears"),
                container: ItemContainer::Inventory,
                action_family: ItemActionFamily::Held,
                slot: 7,
                count: 1,
                actions: vec![],
                component_id: 3214,
            }],
            28,
        );
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "shears",
                "target": {"npc": "sheepunsheered"},
                "anchor": {"tile": [3200, 3270, 0], "source": "test"},
                "radius": 4
            })),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&far, &mut ledger, 1, |t| {
            with_step(t, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&far, &mut ledger, 2, |t| {
            with_step(t, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(
                ledger.as_ref().unwrap().outbox.last().unwrap().effect,
                HostEffect::Interaction(InteractReq::UseOn {
                    index: Some(42),
                    x: 3200,
                    z: 3276,
                    ..
                })
            ),
            "a visible reachable sheep in the anchor area must receive UseOn directly without an extra nav walk"
        );
    });
}

#[test]
fn use_on_reports_fresh_server_escape_without_waiting_for_product_timeout() {
    if !api::test_support::game_data_available() {
        return;
    }
    use api::snapshot::ChatLineView;

    for reply_in_ack_frame in [false, true] {
        compile_context_test(|cx| {
            let row = cx.selected.npc_by_config("sheepunsheered").unwrap();
            let mut snapshot = ready();
            snapshot.seed_local_player(local_player(tile(3199, 3276)));
            snapshot.seed_npcs(vec![api::snapshot::NpcView {
                index: 42,
                r#type: Some(row.id as usize),
                name: row.display.clone(),
                actions: vec![Some("Shear".into())],
                tile: tile(3200, 3276),
                distance: 1,
                animation: -1,
                animation_frame: 0,
                pose_animation: -1,
                orientation: 0,
                target_orientation: 0,
                overhead_text: None,
                spot_animation: -1,
                spot_animation_stamp: 0,
                health: 1,
                total_health: 1,
                face_entity: -1,
                target: None,
                moving: false,
                running: false,
                in_combat: false,
                level: 1,
                size: 1,
                network: tile(3200, 3276),
                x: 0,
                z: 0,
                yaw: 0,
            }]);
            let shears = resolve_obj(cx, "shears").unwrap();
            snapshot.seed_inventory(
                vec![ItemView {
                    def: def(shears, "Shears"),
                    container: ItemContainer::Inventory,
                    action_family: ItemActionFamily::Held,
                    slot: 7,
                    count: 1,
                    actions: vec![],
                    component_id: 3214,
                }],
                28,
            );
            let message = |sequence, type_, username| ChatLineView {
                sequence,
                type_,
                username,
                text: "The sheep manages to get away from you!".into(),
            };
            snapshot.seed_chat_lines(vec![message(5, 0, None)]);
            let plan = compile_use_on(
                test_args::<UseOnArgs>(serde_json::json!({
                    "item": "shears",
                    "target": {"npc": "sheepunsheered"},
                    "radius": 8,
                    "product": "wool",
                    "no_product": {"Fact": {"kind": "message", "version": 1, "args": {"any": ["The sheep manages to get away from you!"]}}},
                    "settle_ms": 240_000
                })),
                cx,
            )
        .unwrap();
            let mut ledger = None;
            let mut run = with_tick(&snapshot, &mut ledger, 1, |t| {
                with_step(t, |cx| plan.begin(cx).unwrap())
            });
            assert!(with_tick(&snapshot, &mut ledger, 2, |t| {
                with_step(t, |cx| run.poll(cx))
            })
            .is_pending());
            let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
            // A previous attempt's server line arrives while this click is queued,
            // before the host confirms it was sent. It must not belong to this run.
            snapshot.seed_chat_lines(vec![message(6, 0, None)]);
            ledger.as_mut().unwrap().complete_interaction(
                &authority,
                crate::native::InteractionReceipt {
                    request_id: authority.request_id().get(),
                    evidence: EvidenceStamp {
                        run: authority.run(),
                        tick: 3,
                        sequence: 3,
                    },
                    accepted: true,
                    chat_since: 6,
                },
            );
            if reply_in_ack_frame {
                snapshot.seed_chat_lines(vec![message(8, 0, None)]);
                assert!(matches!(
                with_tick(&snapshot, &mut ledger, 3, |tick| {
                    with_step(tick, |cx| run.poll(cx))
                }),
                Poll::Ready(Err(ActionError::Failed(_)))
            ), "feedback already present when acceptance is polled must not wait for the timeout");
                return;
            }
            assert!(
                with_tick(&snapshot, &mut ledger, 3, |t| {
                    with_step(t, |cx| run.poll(cx))
                })
                .is_pending(),
                "old server feedback must not fail a new attempt"
            );
            snapshot.seed_chat_lines(vec![message(7, 2, Some("other player".into()))]);
            assert!(
                with_tick(&snapshot, &mut ledger, 4, |t| {
                    with_step(t, |cx| run.poll(cx))
                })
                .is_pending(),
                "player chat is not authoritative action feedback"
            );
            snapshot.seed_chat_lines(vec![message(8, 0, None)]);
            assert!(matches!(
                with_tick(&snapshot, &mut ledger, 5, |t| {
                    with_step(t, |cx| run.poll(cx))
                }),
                Poll::Ready(Err(ActionError::Failed(_)))
            ));
        });
    }
}

#[test]
fn use_on_zero_wool_survives_interleaved_escape_rounds_without_step_failure() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let shears = ItemView {
            def: def(resolve_obj(cx, "shears").unwrap(), "Shears"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count: 1,
            actions: vec![],
            component_id: 3214,
        };
        let wool = ItemView {
            def: def(resolve_obj(cx, "wool").unwrap(), "Wool"),
            slot: 1,
            count: 0,
            ..shears.clone()
        };
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(tile(5, 5)));
        snapshot.seed_inventory(vec![shears.clone()], 28);
        // The target is held to isolate round settlement from movement. This
        // drives the same compiled UseOn machine used by the sheep Path.
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "shears", "target": {"item": "shears"},
                "until": {"obj": "wool", "qty": 20}, "settle_ms": 240_000,
                "no_product": {"Fact": {"kind": "message", "version": 1, "args": {
                    "any": ["The sheep manages to get away from you!"]
                }}}
            })),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        let mut tick = 2;
        let mut count = 0;
        for round in 0..27 {
            assert!(with_tick(&snapshot, &mut ledger, tick, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
            tick += 1;
            ledger.as_mut().unwrap().complete_interaction(
                &authority,
                crate::native::InteractionReceipt {
                    request_id: authority.request_id().get(),
                    evidence: EvidenceStamp {
                        run: authority.run(),
                        tick,
                        sequence: tick,
                    },
                    accepted: true,
                    chat_since: snapshot
                        .chat_lines()
                        .first()
                        .map_or(0, |line| line.sequence),
                },
            );
            assert!(with_tick(&snapshot, &mut ledger, tick, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            tick += 1;
            if round % 4 == 0 {
                snapshot.seed_chat_lines(vec![api::snapshot::ChatLineView {
                    sequence: tick as i32,
                    type_: 0,
                    username: None,
                    text: "The sheep manages to get away from you!".into(),
                }]);
            } else {
                count += 1;
                snapshot.seed_inventory(
                    vec![
                        shears.clone(),
                        ItemView {
                            count,
                            ..wool.clone()
                        },
                    ],
                    28,
                );
            }
            let result = with_tick(&snapshot, &mut ledger, tick, |tick| {
                with_step(tick, |cx| run.poll(cx))
            });
            if count == 20 {
                assert!(matches!(result, Poll::Ready(Ok(_))));
            } else {
                assert!(
                    result.is_pending(),
                    "round {round} must stay in the bounded until loop, not park"
                );
            }
            tick += 1;
        }
        assert_eq!(count, 20);
    });
}

#[test]
fn use_on_until_retries_a_silent_round_without_waiting_for_step_timeout() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let shears = ItemView {
            def: def(resolve_obj(cx, "shears").unwrap(), "Shears"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count: 1,
            actions: vec![],
            component_id: 3214,
        };
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(tile(5, 5)));
        snapshot.seed_inventory(vec![shears], 28);
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "shears", "target": {"item": "shears"},
                "until": {"obj": "wool", "qty": 20}, "settle_ms": 240_000
            })),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
        let first_id = authority.request_id();
        ledger.as_mut().unwrap().complete_interaction(
            &authority,
            crate::native::InteractionReceipt {
                request_id: authority.request_id().get(),
                evidence: EvidenceStamp {
                    run: authority.run(),
                    tick: 3,
                    sequence: 3,
                },
                accepted: true,
                chat_since: 0,
            },
        );
        assert!(
            with_tick(&snapshot, &mut ledger, 3, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending(),
            "accepted click without product must wait a bounded round"
        );
        assert!(
            with_tick(&snapshot, &mut ledger, 4, |tick| {
                tick.cx.active_now = Duration::from_secs(12);
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending(),
            "a silent round must retry inside the until loop, not park until settle_ms"
        );
        let last_id = ledger
            .as_ref()
            .unwrap()
            .outbox
            .last()
            .unwrap()
            .authority()
            .request_id();
        assert_ne!(
            last_id, first_id,
            "silent round must queue another UseOn before the 240s step timeout"
        );
        assert!(matches!(emitted(&ledger), InteractReq::UseOn { .. }));
    });
}

#[test]
fn use_on_until_continues_objbox_before_the_next_attempt() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let shears = ItemView {
            def: def(resolve_obj(cx, "shears").unwrap(), "Shears"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count: 1,
            actions: vec![],
            component_id: 3214,
        };
        let wool = ItemView {
            def: def(resolve_obj(cx, "wool").unwrap(), "Wool"),
            slot: 1,
            count: 1,
            ..shears.clone()
        };
        let mut snapshot = ready();
        snapshot.seed_inventory(vec![shears, wool], 28);
        snapshot.seed_chat_modal(2100, vec!["You get some wool.".into()]);
        snapshot.seed_chat_options(vec![], 2105);
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "shears", "target": {"item": "shears"},
                "until": {"obj": "wool", "qty": 20}, "settle_ms": 240_000
            })),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        // The shared driver adopts the objbox and continues it on the same
        // poll (TICK-FIX #14, C-DIALOGUE-ADOPT), not another product round.
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(
                emitted(&ledger),
                InteractReq::ContinueDialog { component_id: None }
            ),
            "objbox from a successful shear must be continued before the next UseOn"
        );
        assert_eq!(ledger.as_ref().unwrap().outbox.len(), 1);
    });
}

#[test]
fn use_on_negative_feedback_is_authored_and_not_a_sheep_special_case() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let mut snapshot = ready();
        snapshot.seed_inventory(
            vec![ItemView {
                def: def(resolve_obj(cx, "shears").unwrap(), "Shears"),
                container: ItemContainer::Inventory,
                action_family: ItemActionFamily::Held,
                slot: 0,
                count: 1,
                actions: vec![],
                component_id: 3214,
            }],
            28,
        );
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "shears", "target": {"item": "shears"}, "product": "wool",
                "no_product": {"Fact": {"kind": "message", "version": 1, "args": {"any": ["Nothing is produced."]}}}
            })),
            cx,
        )
            .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
        ledger.as_mut().unwrap().complete_interaction(
            &authority,
            crate::native::InteractionReceipt {
                request_id: authority.request_id().get(),
                evidence: EvidenceStamp {
                    run: authority.run(),
                    tick: 3,
                    sequence: 3,
                },
                accepted: true,
                chat_since: snapshot
                    .chat_lines()
                    .first()
                    .map_or(0, |line| line.sequence),
            },
        );
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        snapshot.seed_chat_lines(vec![api::snapshot::ChatLineView {
            sequence: 4,
            type_: 0,
            username: None,
            text: "The sheep manages to get away from you!".into(),
        }]);
        assert!(
            with_tick(&snapshot, &mut ledger, 4, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending(),
            "unconfigured sheep feedback cannot settle a generic step"
        );
        snapshot.seed_chat_lines(vec![api::snapshot::ChatLineView {
            sequence: 5,
            type_: 0,
            username: None,
            text: "Nothing is produced.".into(),
        }]);
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 5, |tick| {
                with_step(tick, |cx| run.poll(cx))
            }),
            Poll::Ready(Err(ActionError::Failed(_)))
        ));
    });
}

fn wool_menu_client() -> client::client::Client {
    use client::client::{Client, ClientConfig};
    use client::config::if_type::{ButtonType, ComponentType, IfType, IfTypeMut};
    use client::io::ServerProt;
    let mut client = Client::new(ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: "/tmp/274bot-no-production-cache".into(),
        members: true,
        lowmem: false,
    });
    let cache = Arc::get_mut(&mut client.cache).unwrap();
    cache.objs.resize(1738, client::config::ObjType::default());
    cache.objs[1737] = client::config::ObjType {
        id: 1737,
        name: "Wool".into(),
        ..Default::default()
    };
    client.set_iface(
        2100,
        IfType {
            id: 2100,
            layer_id: 2100,
            r#type: ComponentType::TYPE_LAYER,
            children: Some(vec![2110, 2120]),
            ..Default::default()
        },
    );
    client.set_iface(
        2110,
        IfType {
            id: 2110,
            layer_id: 2100,
            r#type: ComponentType::TYPE_MODEL,
            ..Default::default()
        },
    );
    client.set_iface_mut(
        2110,
        IfTypeMut {
            model1_type: 4,
            model1_id: 1737,
            ..Default::default()
        },
    );
    client.set_iface(
        2120,
        IfType {
            id: 2120,
            layer_id: 2100,
            r#type: ComponentType::TYPE_TEXT,
            button_text: "Make X".into(),
            ..Default::default()
        },
    );
    client.set_iface_mut(
        2120,
        IfTypeMut {
            button_type: ButtonType::BUTTON_OK,
            ..Default::default()
        },
    );
    client.chat_modal_id = 2100;
    client.bump_gens(ServerProt::IF_OPENCHAT);
    client
}

#[test]
fn make_selects_the_input_menu_row_and_settles_on_the_output() {
    if !api::test_support::game_data_available() {
        return;
    }
    use crate::native_production::{MakeMachine, MakeRequest};
    use client::io::ServerProt;
    let mut client = wool_menu_client();

    let mut snapshot = ready();
    snapshot.rebuild_family(&client, api::snapshot::Family::MakeProducts);
    snapshot.seed_inventory(
        vec![ItemView {
            def: def(1737, "Wool"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count: 20,
            actions: vec![],
            component_id: 3214,
        }],
        28,
    );
    let mut ledger = None;
    let handle = with_tick(&snapshot, &mut ledger, 1, |tick| {
        tick.actions
            .begin::<MakeMachine>(
                MakeRequest {
                    product_id: 1759,
                    menu_id: 1737,
                    qty: 20,
                    items_per_process: 1,
                    after_trigger: false,
                    make_x: true,
                },
                &mut tick.cx,
            )
            .unwrap()
    });
    assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
        tick.actions.poll(&handle, &mut tick.cx)
    })
    .is_pending());
    assert!(matches!(
        emitted(&ledger),
        InteractReq::IfButton { component_id: 2120 }
    ));
    let before = ledger.as_ref().unwrap().outbox.len();
    assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
        tick.actions.poll(&handle, &mut tick.cx)
    })
    .is_pending());
    assert_eq!(ledger.as_ref().unwrap().outbox.len(), before);
    client.dialog_input_open = true;
    client.bump_gens(ServerProt::IF_OPENCHAT);
    snapshot.rebuild_family(&client, api::snapshot::Family::Modals);
    assert!(with_tick(&snapshot, &mut ledger, 4, |tick| {
        tick.actions.poll(&handle, &mut tick.cx)
    })
    .is_pending());
    assert!(matches!(
        emitted(&ledger),
        InteractReq::AnswerCount { value: 20 }
    ));
    client.dialog_input_open = false;
    client.bump_gens(ServerProt::IF_OPENCHAT);
    snapshot.rebuild_family(&client, api::snapshot::Family::Modals);
    snapshot.seed_inventory(
        vec![ItemView {
            def: def(1737, "Wool"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count: 20,
            actions: vec![],
            component_id: 3214,
        }],
        28,
    );
    assert!(with_tick(&snapshot, &mut ledger, 5, |tick| {
        tick.actions.poll(&handle, &mut tick.cx)
    })
    .is_pending());
    snapshot.seed_inventory(
        vec![ItemView {
            def: def(1759, "Ball of wool"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count: 20,
            actions: vec![],
            component_id: 3214,
        }],
        28,
    );
    assert!(with_tick(&snapshot, &mut ledger, 6, |tick| {
        tick.actions.poll(&handle, &mut tick.cx)
    })
    .is_pending());
    client.chat_modal_id = -1;
    client.bump_gens(ServerProt::IF_CLOSE);
    snapshot.rebuild_family(&client, api::snapshot::Family::MakeProducts);
    assert!(matches!(
        with_tick(&snapshot, &mut ledger, 7, |tick| {
            tick.actions.poll(&handle, &mut tick.cx)
        }),
        Poll::Ready(Ok(crate::native_production::MakeReceipt { held: 20 }))
    ));
}

fn counted_sheep_progress(evidence: EvidenceStamp, count: u32) -> QuestProgress {
    QuestProgress {
        quest: FactKey::new("sheep"),
        stage: Knowledge::Known(FactKey::new("sheep:1")),
        complete: Truth::False,
        signals: Arc::from([]),
        flags: Arc::from([ProgressFlag {
            flag: FactKey::new("sheep:balls_to_go"),
            truth: Truth::True,
            count: Some(count),
        }]),
        evidence,
        binding: FactKey::new("journal:sheep"),
        role: None,
        rule: Knowledge::Known(FactKey::new("sheep:1")),
    }
}

fn with_sheep_step<R>(
    tick: &mut NativeTick<'_>,
    remaining: u32,
    f: impl FnOnce(&mut StepContext<'_, '_>) -> R,
) -> R {
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = api::quest_facts::QuestCatalog::from_identity(selected.quest_identity()).unwrap();
    let evidence = tick.cx.evidence();
    let progress = [counted_sheep_progress(evidence, remaining)];
    let banks = Arc::new(api::named_banks::NamedBankFacts::empty());
    f(&mut StepContext {
        tick,
        quests: &quests,
        progress: &progress,
        required_after: evidence,
        banks: &banks,
        choices: &crate::quester::choices::QuestChoices::default(),
    })
}

#[test]
fn sheep_partial_hand_in_use_on_stops_at_only_the_missing_raw_count() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let mut document: crate::quester::path::PathDocument =
            serde_json::from_str(crate::quester::compile::SHEEP_JSON).unwrap();
        let shear = document.roles[0].sequences[1]
            .steps
            .iter_mut()
            .find(|step| step.id.0.as_ref() == "shear")
            .unwrap();
        // Keep the released quantity; isolate production from NPC movement.
        shear.args["target"] = serde_json::json!({"item": "shears"});
        shear.args.as_object_mut().unwrap().remove("anchor");
        let path =
            crate::quester::compile::compile_uncached_for_test(&document, cx.selected, cx.quests)
                .unwrap();
        let plan = &path.sequences[1]
            .steps
            .iter()
            .find(|step| step.id.0.as_ref() == "shear")
            .unwrap()
            .plan;
        let item = |id, name, slot, count| ItemView {
            def: def(id, name),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot,
            count,
            actions: vec![],
            component_id: 3214,
        };
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(tile(5, 5)));
        snapshot.seed_inventory(
            vec![
                item(1735, "Shears", 0, 1),
                item(1737, "Wool", 1, 4),
                item(1759, "Ball of wool", 2, 3),
            ],
            28,
        );
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_sheep_step(tick, 8, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_sheep_step(tick, 8, |cx| run.poll(cx))
        })
        .is_pending());
        let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
        ledger.as_mut().unwrap().complete_interaction(
            &authority,
            crate::native::InteractionReceipt {
                request_id: authority.request_id().get(),
                evidence: EvidenceStamp {
                    run: authority.run(),
                    tick: 3,
                    sequence: 3,
                },
                accepted: true,
                chat_since: snapshot
                    .chat_lines()
                    .first()
                    .map_or(0, |line| line.sequence),
            },
        );
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            with_sheep_step(tick, 8, |cx| run.poll(cx))
        })
        .is_pending());
        snapshot.seed_inventory(
            vec![
                item(1735, "Shears", 0, 1),
                item(1737, "Wool", 1, 5),
                item(1759, "Ball of wool", 2, 3),
            ],
            28,
        );
        assert!(
            matches!(
                with_tick(&snapshot, &mut ledger, 4, |tick| {
                    with_sheep_step(tick, 8, |cx| run.poll(cx))
                }),
                Poll::Ready(Ok(_))
            ),
            "12 handed in and 3 held needs only 5 raw wool"
        );
    });
}

#[test]
fn sheep_product_progress_selects_shear_spin_then_hand_in() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let document = serde_json::from_str(crate::quester::compile::SHEEP_JSON).unwrap();
        let path =
            crate::quester::compile::compile_uncached_for_test(&document, cx.selected, cx.quests)
                .unwrap();
        let bank = api::bank_memory::BankMemory::seeded(&[], api::bank_memory::Origin::Session);
        for (id, name, count, expected) in [
            (1737, "Wool", 19, "shear"),
            (1737, "Wool", 20, "spin"),
            (1759, "Ball of wool", 20, "hand-in"),
        ] {
            let mut snapshot = ready();
            snapshot.seed_inventory(
                vec![
                    ItemView {
                        def: def(id, name),
                        container: ItemContainer::Inventory,
                        action_family: ItemActionFamily::Held,
                        slot: 0,
                        count,
                        actions: vec![],
                        component_id: 3214,
                    },
                    ItemView {
                        def: def(1735, "Shears"),
                        container: ItemContainer::Inventory,
                        action_family: ItemActionFamily::Held,
                        slot: 1,
                        count: 1,
                        actions: vec![],
                        component_id: 3214,
                    },
                ],
                28,
            );
            with_tick_bank(&snapshot, Some(&bank), &mut None, 1, |tick| {
                let progress = [counted_sheep_progress(tick.cx.evidence(), 20)];
                let context = PredicateContext {
                    cx: &tick.cx,
                    pairs: tick.pairs,
                    quests: cx.quests,
                    progress: &progress,
                    required_after: tick.cx.evidence(),
                    chat_since: 0,
                    outcome: None,
                };
                let crate::quester::select::SelectionDecision::Selected(selection) =
                    crate::quester::select::select(&path, 1, 0, &context)
                else {
                    panic!("expected a known product-progress step");
                };
                assert_eq!(selection.step.id.0.as_ref(), expected);
            });
        }
    });
}

#[test]
fn wait_observes_until_and_expires_at_the_authored_bound() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let args = serde_json::json!({"until":{"Fact":{"kind":"has_item","version":1,"args":{"obj":"egg"}}},"max_ticks":3});
        let plan = compile_wait(test_args::<WaitArgs>(args), cx).unwrap();
        let mut s = ready();
        let mut ledger = None;
        let mut run = with_tick(&s, &mut ledger, 1, |t| {
            with_step(t, |cx| plan.begin(cx).unwrap())
        });
        for tick in [2, 3] {
            assert!(
                with_tick(&s, &mut ledger, tick, |t| with_step(t, |cx| run.poll(cx))).is_pending()
            );
        }
        assert!(matches!(
            with_tick(&s, &mut ledger, 4, |t| with_step(t, |cx| run.poll(cx))),
            Poll::Ready(Err(_))
        ));
        let mut run = with_tick(&s, &mut ledger, 5, |t| {
            with_step(t, |cx| plan.begin(cx).unwrap())
        });
        s.seed_inventory(
            vec![ItemView {
                def: def(1944, "Egg"),
                container: ItemContainer::Inventory,
                action_family: ItemActionFamily::Held,
                slot: 0,
                count: 1,
                actions: vec![],
                component_id: 3214,
            }],
            28,
        );
        assert!(matches!(
            with_tick(&s, &mut ledger, 6, |t| with_step(t, |cx| run.poll(cx))),
            Poll::Ready(Ok(_))
        ));
        assert!(serde_json::from_value::<WaitArgs>(serde_json::json!({})).is_err());
        let zero_bound =
            test_args::<WaitArgs>(serde_json::json!({"until":{"All":[]},"max_ticks":0}));
        assert!(compile_wait(zero_bound, cx).is_err());
        assert!(serde_json::from_value::<WaitArgs>(
            serde_json::json!({"until":{"All":[]},"max_ticks":"three"})
        )
        .is_err());
    });
}

#[test]
fn wait_message_until_requires_an_event_after_begin() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let plan = compile_wait(test_args::<WaitArgs>(serde_json::json!({"until":{"Fact":{"kind":"message","version":1,"args":{"any":["ready"]}}},"max_ticks":4})),cx).unwrap();
        let mut s = ready();
        s.seed_chat_lines(vec![ChatLineView {
            sequence: 1,
            text: "ready".into(),
            type_: 0,
            username: None,
        }]);
        let mut ledger = None;
        let mut run = with_tick(&s, &mut ledger, 1, |t| {
            with_step(t, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&s, &mut ledger, 2, |t| with_step(t, |cx| run.poll(cx))).is_pending());
        s.seed_chat_lines(vec![ChatLineView {
            sequence: 2,
            text: "ready".into(),
            type_: 0,
            username: None,
        }]);
        assert!(matches!(
            with_tick(&s, &mut ledger, 3, |t| with_step(t, |cx| run.poll(cx))),
            Poll::Ready(Ok(_))
        ));
    });
}

#[test]
fn public_chat_cannot_settle_or_set_message_state() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let message = compile_message(
            test_args::<MessageArg>(serde_json::json!({"any":["grain in the hopper"]})),
            cx,
        )
        .unwrap();
        let state = compile_message_state(
            test_args::<MessageStateArg>(
                serde_json::json!({"set":["grain in the hopper"],"clear":["hopper is empty"]}),
            ),
            cx,
        )
        .unwrap();
        let mut s = ready();
        s.seed_chat_lines(vec![ChatLineView {
            sequence: 10,
            text: "grain in the hopper".into(),
            type_: 2,
            username: Some("mallory".into()),
        }]);
        with_tick(&s, &mut None, 1, |t| {
            let pred = PredicateContext {
                cx: &t.cx,
                pairs: t.pairs,
                quests: cx.quests,
                progress: &[],
                required_after: t.cx.evidence(),
                chat_since: 0,
                outcome: None,
            };
            assert_eq!(message.evaluate(&pred), Truth::False);
            assert_eq!(state.evaluate(&pred), Truth::False);
        });
        assert!(
            compile_message(test_args::<MessageArg>(serde_json::json!({"any":[""]})), cx).is_err()
        );
    });
}

#[test]
fn preloaded_hopper_with_spare_grain_operates_instead_of_refilling() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut s = ready();
    s.seed_inventory(
        vec![
            ItemView {
                def: def(1931, "Pot"),
                container: ItemContainer::Inventory,
                action_family: ItemActionFamily::Held,
                slot: 0,
                count: 1,
                actions: vec![],
                component_id: 3214,
            },
            ItemView {
                def: def(1947, "Grain"),
                container: ItemContainer::Inventory,
                action_family: ItemActionFamily::Held,
                slot: 1,
                count: 1,
                actions: vec![],
                component_id: 3214,
            },
        ],
        28,
    );
    s.seed_chat_lines(vec![ChatLineView {
        sequence: 2,
        text: "There is already grain in the hopper.".into(),
        type_: 0,
        username: None,
    }]);
    let mut controls = loc(2718, "Hopper controls", "Operate");
    controls.tile.level = 2;
    let mut hopper = loc(2714, "Hopper", "Use");
    hopper.tile.level = 2;
    s.seed_local_player(local_player(controls.tile));
    s.seed_locs(vec![controls, hopper]);
    let plan = compile_context_test(|cx| {
        let mut document = crate::quester::compile::decode_cook().unwrap();
        // Isolate hopper recovery from the preceding navigation leg.
        document
            .quest
            .as_mut()
            .unwrap()
            .acquire
            .get_mut("acquire:flour")
            .unwrap()[2]
            .skip_if = PredicateDocument::Fact {
            kind: "has_item".into(),
            version: 1,
            args: serde_json::json!({"obj":"grain"}),
        };
        crate::quester::compile::compile_uncached_for_test(&document, cx.selected, cx.quests)
            .unwrap()
            .sequences[1]
            .steps[2]
            .plan
            .clone()
    });
    let mut ledger = None;
    let mut run = with_tick(&s, &mut ledger, 1, |t| {
        with_step(t, |cx| plan.begin(cx).unwrap())
    });
    for tick in 2..5 {
        let _ = with_tick(&s, &mut ledger, tick, |t| with_step(t, |cx| run.poll(cx)));
    }
    assert!(matches!(emitted(&ledger),InteractReq::Loc {action,..} if action == "Operate"));
}

#[test]
fn loaded_hopper_without_spare_grain_reoperates_without_harvesting() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut s = ready();
    s.seed_inventory(
        vec![ItemView {
            def: def(1931, "Pot"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count: 1,
            actions: vec![],
            component_id: 3214,
        }],
        28,
    );
    s.seed_chat_lines(vec![ChatLineView {
        sequence: 2,
        text: "You put the grain in the hopper.".into(),
        type_: 0,
        username: None,
    }]);
    let mut controls = loc(2718, "Hopper controls", "Operate");
    controls.tile.level = 2;
    s.seed_local_player(local_player(controls.tile));
    s.seed_locs(vec![controls]);
    let plan = compile_context_test(|cx| {
        let document = crate::quester::compile::decode_cook().unwrap();
        let recipe = &document.quest.as_ref().unwrap().acquire["acquire:flour"];
        with_tick(&s, &mut None, 1, |t| {
            let pred = PredicateContext {
                cx: &t.cx,
                pairs: t.pairs,
                quests: cx.quests,
                progress: &[],
                required_after: t.cx.evidence(),
                chat_since: 0,
                outcome: None,
            };
            for index in [1, 2] {
                assert_eq!(
                    compile_predicate(&recipe[index].skip_if, cx)
                        .unwrap()
                        .evaluate(&pred),
                    Truth::True,
                    "{} must not repeat while the hopper is loaded",
                    recipe[index].id.0
                );
            }
        });
        crate::quester::compile::compile_uncached_for_test(&document, cx.selected, cx.quests)
            .unwrap()
            .sequences[1]
            .steps[2]
            .plan
            .clone()
    });
    let mut ledger = None;
    let mut run = with_tick(&s, &mut ledger, 1, |t| {
        with_step(t, |cx| plan.begin(cx).unwrap())
    });
    for tick in 2..5 {
        let _ = with_tick(&s, &mut ledger, tick, |t| with_step(t, |cx| run.poll(cx)));
    }
    assert!(matches!(emitted(&ledger), InteractReq::Loc { action, .. } if action == "Operate"));
}

#[test]
fn real_empty_hopper_message_clears_the_loaded_hint() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let document = crate::quester::compile::decode_cook().unwrap();
        let hopper = &document.quest.as_ref().unwrap().acquire["acquire:flour"][3];
        let PredicateDocument::Any(skips) = &hopper.skip_if else {
            panic!("hopper skip must accept independent observations");
        };
        let loaded = compile_predicate(&skips[1], cx).unwrap();
        let mut s = ready();
        s.seed_chat_lines(vec![
            ChatLineView {
                sequence: 2,
                text: "There is already grain in the hopper.".into(),
                type_: 0,
                username: None,
            },
            ChatLineView {
                sequence: 3,
                text: "You operate the empty hopper. Nothing interesting happens.".into(),
                type_: 0,
                username: None,
            },
        ]);
        with_tick(&s, &mut None, 1, |t| {
            let pred = PredicateContext {
                cx: &t.cx,
                pairs: t.pairs,
                quests: cx.quests,
                progress: &[],
                required_after: t.cx.evidence(),
                chat_since: 0,
                outcome: None,
            };
            assert_eq!(loaded.evaluate(&pred), Truth::False);
        });
    });
}

#[test]
fn progress_predicates_require_known_same_run_evidence() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let stage = compile_predicate(
            &PredicateDocument::Fact {
                kind: "stage_in".into(),
                version: 1,
                args: serde_json::json!({"quest":"cook","any":["cook:1"]}),
            },
            cx,
        )
        .unwrap();
        let flag = compile_predicate(
            &PredicateDocument::Fact {
                kind: "flag".into(),
                version: 1,
                args: serde_json::json!({"quest":"cook","flag":"feather"}),
            },
            cx,
        )
        .unwrap();
        let snapshot = ready();
        let mut ledger = None;
        with_tick(&snapshot, &mut ledger, 1, |t| {
            let unknown = PredicateContext {
                cx: &t.cx,
                pairs: t.pairs,
                quests: cx.quests,
                progress: &[],
                required_after: t.cx.evidence(),
                chat_since: 0,
                outcome: None,
            };
            assert_eq!(stage.evaluate(&unknown), Truth::Unknown);
            assert_eq!(flag.evaluate(&unknown), Truth::Unknown);

            let evidence = t.cx.evidence();
            let progress = [QuestProgress {
                quest: FactKey::new("cook"),
                stage: Knowledge::Known(FactKey::new("cook:1")),
                complete: Truth::False,
                signals: Arc::from(Vec::<api::selected::SignalRange>::new()),
                flags: Arc::from(vec![ProgressFlag {
                    flag: FactKey::new("feather"),
                    truth: Truth::True,
                    count: None,
                }]),
                evidence,
                binding: FactKey::new("journal:cook"),
                role: None,
                rule: Knowledge::Known(FactKey::new("cook:1")),
            }];
            let known = PredicateContext {
                cx: &t.cx,
                pairs: t.pairs,
                quests: cx.quests,
                progress: &progress,
                required_after: EvidenceStamp {
                    tick: evidence.tick + 10,
                    ..evidence
                },
                chat_since: 0,
                outcome: None,
            };
            assert_eq!(stage.evaluate(&known), Truth::True);
            assert_eq!(flag.evaluate(&known), Truth::True);
        });
    });
}

#[test]
fn progress_predicates_validate_references_and_count_requirements() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let fact = |kind: &str, args: serde_json::Value| PredicateDocument::Fact {
            kind: kind.into(),
            version: 1,
            args,
        };
        let error_code = |document: &PredicateDocument| {
            compile_predicate(document, cx)
                .err()
                .expect("predicate must be rejected")
                .code
        };

        assert_eq!(
            error_code(&fact(
                "stage_in",
                serde_json::json!({"quest":"cook","any":[]}),
            ))
            .as_ref(),
            "invalid-args"
        );
        assert_eq!(
            error_code(&fact(
                "stage_in",
                serde_json::json!({"quest":"cook","any":["cook:99"]}),
            ))
            .as_ref(),
            "unresolved-progress-stage"
        );
        assert_eq!(
            error_code(&fact("flag", serde_json::json!({"quest":"cook","flag":""}),)).as_ref(),
            "invalid-args"
        );
        assert_eq!(
            error_code(&fact(
                "flag",
                serde_json::json!({"quest":"cook","flag":"missing"}),
            ))
            .as_ref(),
            "unresolved-progress-flag"
        );
        assert_eq!(
            error_code(&fact(
                "stage_in",
                serde_json::json!({"quest":"imp","any":["imp:1"]}),
            ))
            .as_ref(),
            "foreign-progress-quest"
        );
        assert_eq!(
            error_code(&fact(
                "flag",
                serde_json::json!({"quest":"imp","flag":"feather"}),
            ))
            .as_ref(),
            "foreign-progress-quest"
        );
        assert_eq!(
            error_code(&fact(
                "flag",
                serde_json::json!({"quest":"cook","flag":"feather","count":1}),
            ))
            .as_ref(),
            "unresolved-progress-count"
        );
        assert_eq!(
            error_code(&fact(
                "flag",
                serde_json::json!({"quest":"cook","flag":"feather","at_least":1}),
            ))
            .as_ref(),
            "unresolved-progress-count"
        );
        assert!(compile_predicate(
            &fact(
                "flag",
                serde_json::json!({"quest":"cook","flag":"crystals","count":3}),
            ),
            cx
        )
        .is_ok());
        assert!(compile_predicate(
            &fact(
                "flag",
                serde_json::json!({"quest":"cook","flag":"crystals","at_least":2}),
            ),
            cx
        )
        .is_ok());
    });
}

#[test]
fn progress_predicates_cover_negation_counts_and_unknown_stage() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let fact = |args| PredicateDocument::Fact {
            kind: "flag".into(),
            version: 1,
            args,
        };
        let not_set = compile_predicate(
            &fact(serde_json::json!({"quest":"cook","flag":"feather","is":false})),
            cx,
        )
        .unwrap();
        let exact = compile_predicate(
            &fact(serde_json::json!({"quest":"cook","flag":"crystals","count":3})),
            cx,
        )
        .unwrap();
        let minimum = compile_predicate(
            &fact(serde_json::json!({"quest":"cook","flag":"crystals","at_least":2})),
            cx,
        )
        .unwrap();
        let stage = compile_predicate(
            &PredicateDocument::Fact {
                kind: "stage_in".into(),
                version: 1,
                args: serde_json::json!({"quest":"cook","any":["cook:1"]}),
            },
            cx,
        )
        .unwrap();
        let snapshot = ready();
        let mut ledger = None;
        with_tick(&snapshot, &mut ledger, 1, |t| {
            let evidence = t.cx.evidence();
            let progress = [QuestProgress {
                quest: FactKey::new("cook"),
                stage: Knowledge::Known(FactKey::new("cook:1")),
                complete: Truth::False,
                signals: Arc::from(Vec::<api::selected::SignalRange>::new()),
                flags: Arc::from(vec![
                    ProgressFlag {
                        flag: FactKey::new("feather"),
                        truth: Truth::True,
                        count: None,
                    },
                    ProgressFlag {
                        flag: FactKey::new("crystals"),
                        truth: Truth::True,
                        count: Some(3),
                    },
                ]),
                evidence,
                binding: FactKey::new("journal:cook"),
                role: None,
                rule: Knowledge::Known(FactKey::new("cook:1")),
            }];
            let known = PredicateContext {
                cx: &t.cx,
                pairs: t.pairs,
                quests: cx.quests,
                progress: &progress,
                required_after: evidence,
                chat_since: 0,
                outcome: None,
            };
            assert_eq!(not_set.evaluate(&known), Truth::False);
            assert_eq!(exact.evaluate(&known), Truth::True);
            assert_eq!(minimum.evaluate(&known), Truth::True);
            assert_eq!(stage.evaluate(&known), Truth::True);

            let unknown_stage = [QuestProgress {
                stage: Knowledge::Unknown(api::selected::Gap {
                    code: Arc::from("missing-stage"),
                    sources: Arc::from([]),
                }),
                ..progress[0].clone()
            }];
            let unknown = PredicateContext {
                progress: &unknown_stage,
                ..known
            };
            assert_eq!(stage.evaluate(&unknown), Truth::Unknown);
        });
    });
}

#[test]
fn dialogue_end_requires_game_tick_quiet_not_elapsed_host_time() {
    if !api::test_support::game_data_available() {
        return;
    }
    use super::dialogue::Dialogue;
    let mut snapshot = ready();
    snapshot.seed_chat_modal(4882, vec![]);
    seed_dialogue_combat(&mut snapshot, false);
    let mut ledger = None;
    let handle = with_tick(&snapshot, &mut ledger, 1, |t| {
        t.actions
            .begin::<Dialogue>(
                dialogue::DialogueArgs {
                    target: dialogue::DialogueTarget::Npc {
                        id: 0,
                        name: Arc::from("Aubury"),
                    },
                    options: dialogue::DialogueOptions {
                        prefer: Arc::from([]),
                        choose: None,
                        ..Default::default()
                    },
                },
                &mut t.cx,
            )
            .unwrap()
    });
    snapshot.seed_chat_modal(-1, vec![]);
    with_tick(&snapshot, &mut ledger, 2, |t| {
        assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
    });
    with_tick(&snapshot, &mut ledger, 2, |t| {
        t.cx.active_now = Duration::from_secs(30);
        assert!(
            t.actions.poll(&handle, &mut t.cx).is_pending(),
            "host delay without game progress cannot end a conversation"
        );
    });
    snapshot.seed_chat_modal(4893, vec![]);
    with_tick(&snapshot, &mut ledger, 4, |t| {
        assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
    });
    snapshot.seed_chat_modal(-1, vec![]);
    // The second gap starts when the close is observed at tick 5, then one
    // quiet game tick completes it at tick 6.
    with_tick(&snapshot, &mut ledger, 5, |t| {
        assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
    });
    with_tick(&snapshot, &mut ledger, 6, |t| {
        assert!(matches!(
            t.actions.poll(&handle, &mut t.cx),
            Poll::Ready(Ok(crate::dialogue_outcome::DialogueOutcome::Completed))
        ));
    });
}

#[test]
fn dialogue_closed_bulk_handover_waits_for_inventory_quiet_and_final_page() {
    if !api::test_support::game_data_available() {
        return;
    }
    use super::dialogue::Dialogue;
    let mut snapshot = ready();
    snapshot.seed_chat_modal(4893, vec!["Give 'em here then.".into()]);
    snapshot.seed_chat_options(vec![], 4899);
    let mut wool = ItemView {
        def: def(1759, "Ball of wool"),
        container: ItemContainer::Inventory,
        action_family: ItemActionFamily::Held,
        slot: 0,
        count: 20,
        actions: vec![],
        component_id: 3214,
    };
    snapshot.seed_inventory(vec![wool.clone()], 28);
    let mut ledger = None;
    let handle = with_tick(&snapshot, &mut ledger, 1, |tick| {
        tick.actions
            .begin::<Dialogue>(
                dialogue::DialogueArgs {
                    target: dialogue::DialogueTarget::Npc {
                        id: 0,
                        name: Arc::from("Fred the Farmer"),
                    },
                    options: dialogue::DialogueOptions {
                        prefer: Arc::from([]),
                        choose: None,
                        gap_ticks: Some(4),
                        ..Default::default()
                    },
                },
                &mut tick.cx,
            )
            .unwrap()
    });
    assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
        tick.actions.poll(&handle, &mut tick.cx)
    })
    .is_pending());
    snapshot.seed_chat_modal(-1, vec![]);
    snapshot.seed_chat_options(vec![], -1);
    for tick in 3..=22 {
        wool.count = 23 - tick as i32;
        snapshot.seed_inventory(vec![wool.clone()], 28);
        assert!(
            with_tick(&snapshot, &mut ledger, tick, |tick| {
                tick.actions.poll(&handle, &mut tick.cx)
            })
            .is_pending(),
            "bulk handover is still active at tick {tick}"
        );
    }
    ledger.as_mut().unwrap().outbox.clear();
    snapshot.seed_chat_modal(4893, vec!["I guess I'd better pay you then.".into()]);
    snapshot.seed_chat_options(vec![], 4899);
    assert!(with_tick(&snapshot, &mut ledger, 23, |tick| {
        tick.actions.poll(&handle, &mut tick.cx)
    })
    .is_pending());
    assert!(matches!(
        emitted(&ledger),
        InteractReq::ContinueDialog { component_id: None }
    ));
    snapshot.seed_chat_modal(-1, vec![]);
    snapshot.seed_chat_options(vec![], -1);
    // The second gap starts at tick 24, when the close is observed; its
    // four quiet ticks complete at tick 28.
    for tick in 24..28 {
        assert!(with_tick(&snapshot, &mut ledger, tick, |tick| {
            tick.actions.poll(&handle, &mut tick.cx)
        })
        .is_pending());
    }
    assert!(matches!(
        with_tick(&snapshot, &mut ledger, 28, |tick| {
            tick.actions.poll(&handle, &mut tick.cx)
        }),
        Poll::Ready(Ok(crate::dialogue_outcome::DialogueOutcome::Completed))
    ));
}

#[test]
fn dialogue_unrelated_inventory_churn_cannot_extend_closed_gap_forever() {
    if !api::test_support::game_data_available() {
        return;
    }
    use super::dialogue::Dialogue;
    let mut snapshot = ready();
    let item = ItemView {
        def: def(1759, "Ball of wool"),
        container: ItemContainer::Inventory,
        action_family: ItemActionFamily::Held,
        slot: 0,
        count: 1,
        actions: vec![],
        component_id: 3214,
    };
    snapshot.seed_inventory(vec![item.clone()], 28);
    snapshot.seed_chat_modal(4893, vec![]);
    let mut ledger = None;
    let handle = with_tick(&snapshot, &mut ledger, 1, |tick| {
        tick.actions
            .begin::<Dialogue>(
                dialogue::DialogueArgs {
                    target: dialogue::DialogueTarget::Npc {
                        id: 0,
                        name: Arc::from("Fred the Farmer"),
                    },
                    options: dialogue::DialogueOptions {
                        prefer: Arc::from([]),
                        choose: None,
                        ..Default::default()
                    },
                },
                &mut tick.cx,
            )
            .unwrap()
    });
    snapshot.seed_chat_modal(-1, vec![]);
    assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
        tick.actions.poll(&handle, &mut tick.cx)
    })
    .is_pending());
    // The gap starts at tick 2. Five inventory changes re-arm the one-tick
    // deadline (ticks 3 through 7); further churn cannot extend it, so tick 8
    // is the completion deadline.
    for game_tick in 3..8 {
        snapshot.seed_inventory(
            vec![ItemView {
                slot: (game_tick % 2) as i32,
                ..item.clone()
            }],
            28,
        );
        assert!(with_tick(&snapshot, &mut ledger, game_tick, |tick| {
            tick.actions.poll(&handle, &mut tick.cx)
        })
        .is_pending());
    }
    snapshot.seed_inventory(vec![ItemView { slot: 0, ..item }], 28);
    assert!(matches!(
        with_tick(&snapshot, &mut ledger, 8, |tick| {
            tick.actions.poll(&handle, &mut tick.cx)
        }),
        Poll::Ready(Ok(crate::dialogue_outcome::DialogueOutcome::Completed))
    ));
}

pub(crate) fn seed_dialogue_combat(snapshot: &mut GameSnapshot, in_combat: bool) {
    snapshot.seed_local_player(api::snapshot::LocalPlayerView {
        player: api::snapshot::PlayerView {
            index: 0,
            network: tile(3253, 3401),
            actor: api::snapshot::ActorView {
                name: None,
                actions: vec![],
                tile: tile(3253, 3401),
                distance: 0,
                animation: -1,
                animation_frame: 0,
                pose_animation: -1,
                orientation: 0,
                target_orientation: 0,
                overhead_text: None,
                spot_animation: -1,
                spot_animation_stamp: -1,
                health: 10,
                total_health: 10,
                face_entity: -1,
                target: None,
                moving: false,
                running: false,
                in_combat,
            },
            combat_level: 3,
            skill_level: 0,
            headicons: 0,
            weapon: None,
        },
        energy: 100,
        weight: 0,
        animation_update: None,
    });
}

pub(crate) fn seed_dialogue_attacker(snapshot: &mut GameSnapshot, kind: api::snapshot::ActorKind) {
    seed_dialogue_attacker_playing(snapshot, kind, -1, 1);
}

/// Like `seed_dialogue_attacker`, with the actor playing animation `animation`
/// (-1 for none) at `distance` tiles from the player: an attack plays its
/// attack animation in the cycle of its hit, and an actor that only faces the
/// player plays none.
pub(crate) fn seed_dialogue_attacker_playing(
    snapshot: &mut GameSnapshot,
    kind: api::snapshot::ActorKind,
    animation: i32,
    distance: i32,
) {
    let target = api::snapshot::ActorTargetView {
        kind: api::snapshot::ActorKind::Player,
        index: 0,
    };
    match kind {
        api::snapshot::ActorKind::Npc => snapshot.seed_npcs(vec![api::snapshot::NpcView {
            index: 42,
            r#type: None,
            name: Some("Attacker".into()),
            actions: Vec::new(),
            tile: tile(3253 + distance, 3401),
            distance,
            animation,
            animation_frame: 0,
            pose_animation: -1,
            orientation: 0,
            target_orientation: 0,
            overhead_text: None,
            spot_animation: -1,
            spot_animation_stamp: -1,
            health: 10,
            total_health: 10,
            face_entity: -1,
            target: Some(target),
            moving: false,
            running: false,
            in_combat: true,
            level: 1,
            size: 1,
            network: tile(3254, 3401),
            x: 0,
            z: 0,
            yaw: 0,
        }]),
        api::snapshot::ActorKind::Player => {
            let mut attacker = local_player(tile(3253 + distance, 3401)).player;
            attacker.actor.distance = distance;
            attacker.index = 42;
            attacker.actor.target = Some(target);
            attacker.actor.animation = animation;
            attacker.actor.in_combat = true;
            snapshot.seed_players(vec![attacker]);
        }
    }
}

/// Seed the local hitmark slots with one hit of `kind` (0 block, 1 damage, 2
/// poison) whose expiry stamp is `stamp`. The client cycle is 1000, so a stamp
/// of 1000 or less is an expired mark and a larger stamp is a live one.
pub(crate) fn seed_dialogue_hit(snapshot: &mut GameSnapshot, kind: i32, stamp: i32) {
    let empty = api::snapshot::HitmarkView {
        value: 0,
        kind: 0,
        cycle: 0,
    };
    snapshot.seed_hitmarks(api::snapshot::HitmarksView {
        marks: [
            api::snapshot::HitmarkView {
                value: 0,
                kind,
                cycle: stamp,
            },
            empty,
            empty,
            empty,
        ],
        loop_cycle: 1000,
    });
}

/// One mark that an attack sends to the local player in the cycle that closes
/// its chat (`api::snapshot::AttackMarks`).
#[derive(Debug, Clone, Copy)]
pub(crate) enum DialogueAttackMark {
    /// A hitmark: `kind` 0 block, 1 damage, 2 poison, expiry `stamp`.
    Hit { kind: i32, stamp: i32 },
    /// A local animation instruction with reception `serial`.
    Animation { serial: u32 },
    /// A local spot animation with packet-cycle `stamp`.
    Spot { stamp: i32 },
    /// A projectile aimed at the local player that starts at `start`.
    Projectile { start: i32 },
    /// No projectile is live any more (the earlier one landed).
    NoProjectile,
}

/// Seed one attack mark on the local player. The local player must be seeded
/// first (`seed_dialogue_combat`).
pub(crate) fn seed_dialogue_attack_mark(snapshot: &mut GameSnapshot, mark: DialogueAttackMark) {
    match mark {
        DialogueAttackMark::Hit { kind, stamp } => seed_dialogue_hit(snapshot, kind, stamp),
        DialogueAttackMark::Animation { serial } => {
            let mut player = snapshot
                .local_player()
                .expect("a seeded local player")
                .clone();
            player.animation_update = Some(api::snapshot::AnimationUpdateView {
                serial,
                sequence: 424,
            });
            snapshot.seed_local_player(player);
        }
        DialogueAttackMark::Spot { stamp } => {
            let mut player = snapshot
                .local_player()
                .expect("a seeded local player")
                .clone();
            player.player.actor.spot_animation = 85;
            player.player.actor.spot_animation_stamp = stamp;
            snapshot.seed_local_player(player);
        }
        DialogueAttackMark::Projectile { start } => {
            snapshot.seed_projectiles(vec![api::snapshot::ProjectileView {
                spotanim: 11,
                level: 0,
                src: tile(3254, 3401),
                target: Some(api::snapshot::ActorTargetView {
                    kind: api::snapshot::ActorKind::Player,
                    index: 0,
                }),
                t1: start,
                t2: start + 40,
            }]);
        }
        DialogueAttackMark::NoProjectile => snapshot.seed_projectiles(Vec::new()),
    }
}

#[test]
fn dialogue_self_damage_without_an_attacker_completes_after_the_close_gap() {
    if !api::test_support::game_data_available() {
        return;
    }
    use super::dialogue::Dialogue;

    let mut snapshot = ready();
    // A failed railing repair closes its chat and damage_self raises the
    // health-bar window without supplying an attacker.
    snapshot.seed_chat_modal(
        4882,
        vec![
            "You attempt to replace the missing railing...".into(),
            "but fail and cut yourself trying.".into(),
        ],
    );
    seed_dialogue_combat(&mut snapshot, false);
    let mut ledger = None;
    let handle = with_tick(&snapshot, &mut ledger, 1, |tick| {
        tick.actions
            .begin::<Dialogue>(
                dialogue::DialogueArgs {
                    target: dialogue::DialogueTarget::Npc {
                        id: 0,
                        name: Arc::from("Aubury"),
                    },
                    options: dialogue::DialogueOptions {
                        prefer: Arc::from([]),
                        choose: None,
                        ..Default::default()
                    },
                },
                &mut tick.cx,
            )
            .unwrap()
    });

    snapshot.seed_chat_modal(-1, vec![]);
    seed_dialogue_combat(&mut snapshot, true);
    assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
        tick.actions.poll(&handle, &mut tick.cx)
    })
    .is_pending());
    assert!(matches!(
        with_tick(&snapshot, &mut ledger, 3, |tick| {
            tick.actions.poll(&handle, &mut tick.cx)
        }),
        Poll::Ready(Ok(crate::dialogue_outcome::DialogueOutcome::Completed))
    ));
}

#[test]
fn dialogue_close_with_a_visible_attacker_interrupts() {
    if !api::test_support::game_data_available() {
        return;
    }
    use super::dialogue::Dialogue;
    use crate::native::ActionError;

    for kind in [
        api::snapshot::ActorKind::Npc,
        api::snapshot::ActorKind::Player,
    ] {
        let mut snapshot = ready();
        snapshot.seed_chat_modal(4882, vec![]);
        seed_dialogue_combat(&mut snapshot, false);
        let mut ledger = None;
        let handle = with_tick(&snapshot, &mut ledger, 1, |tick| {
            tick.actions
                .begin::<Dialogue>(
                    dialogue::DialogueArgs {
                        target: dialogue::DialogueTarget::Npc {
                            id: 0,
                            name: Arc::from("Aubury"),
                        },
                        options: dialogue::DialogueOptions {
                            prefer: Arc::from([]),
                            choose: None,
                            ..Default::default()
                        },
                    },
                    &mut tick.cx,
                )
                .unwrap()
        });
        snapshot.seed_chat_modal(-1, vec![]);
        seed_dialogue_combat(&mut snapshot, true);
        seed_dialogue_attacker(&mut snapshot, kind);
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 2, |tick| {
                tick.actions.poll(&handle, &mut tick.cx)
            }),
            Poll::Ready(Err(ActionError::CombatInterrupted))
        ));
    }
}

#[test]
fn dialogue_hostile_close_never_reports_success() {
    if !api::test_support::game_data_available() {
        return;
    }
    use super::dialogue::Dialogue;
    let mut snapshot = ready();
    snapshot.seed_chat_modal(4882, vec![]);
    seed_dialogue_combat(&mut snapshot, false);
    let mut ledger = None;
    let handle = with_tick(&snapshot, &mut ledger, 1, |t| {
        t.actions
            .begin::<Dialogue>(
                dialogue::DialogueArgs {
                    target: dialogue::DialogueTarget::Npc {
                        id: 0,
                        name: Arc::from("Aubury"),
                    },
                    options: dialogue::DialogueOptions {
                        prefer: Arc::from([]),
                        choose: None,
                        ..Default::default()
                    },
                },
                &mut t.cx,
            )
            .unwrap()
    });
    snapshot.seed_chat_modal(-1, vec![]);
    seed_dialogue_combat(&mut snapshot, true);
    seed_dialogue_attacker(&mut snapshot, api::snapshot::ActorKind::Npc);
    let mut result = Poll::Pending;
    for tick in 2..=6 {
        result = with_tick(&snapshot, &mut ledger, tick, |t| {
            t.actions.poll(&handle, &mut t.cx)
        });
        if result.is_ready() {
            break;
        }
    }
    assert!(
        matches!(
            result,
            Poll::Ready(Err(crate::native::ActionError::CombatInterrupted))
        ),
        "a hostile close, including a zero-damage hit, cannot complete dialogue: {result:?}"
    );
}

#[test]
fn dialogue_combat_interruption_covers_open_and_page_acknowledgements() {
    if !api::test_support::game_data_available() {
        return;
    }
    use super::dialogue::Dialogue;
    use crate::native::ActionError;
    for continue_component in [None, Some(4883), Some(-1)] {
        let mut snapshot = ready();
        seed_dialogue_combat(&mut snapshot, false);
        if let Some(component) = continue_component {
            snapshot.seed_chat_modal(4882, vec![]);
            snapshot.seed_chat_options(
                if component == -1 {
                    vec![api::snapshot::ChatOptionView {
                        component_id: 1,
                        text: "I have a package for you.".into(),
                    }]
                } else {
                    vec![]
                },
                component,
            );
        }
        let mut ledger = None;
        let handle = with_tick(&snapshot, &mut ledger, 1, |t| {
            t.actions
                .begin::<Dialogue>(
                    dialogue::DialogueArgs {
                        target: dialogue::DialogueTarget::Npc {
                            id: 0,
                            name: Arc::from("Aubury"),
                        },
                        options: dialogue::DialogueOptions {
                            prefer: Arc::from([]),
                            choose: (continue_component == Some(-1)).then_some(1),
                            ..Default::default()
                        },
                    },
                    &mut t.cx,
                )
                .unwrap()
        });
        with_tick(&snapshot, &mut ledger, 2, |t| {
            assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
        });
        snapshot.seed_chat_modal(-1, vec![]);
        snapshot.seed_chat_options(vec![], -1);
        seed_dialogue_combat(&mut snapshot, true);
        super::tests::seed_dialogue_attacker(&mut snapshot, api::snapshot::ActorKind::Npc);
        with_tick(&snapshot, &mut ledger, 3, |t| {
            assert!(matches!(
                t.actions.poll(&handle, &mut t.cx),
                Poll::Ready(Err(ActionError::CombatInterrupted))
            ));
        });
    }
}

#[test]
fn dialogue_continues_fred_pages_reusing_the_same_root() {
    if !api::test_support::game_data_available() {
        return;
    }
    assert_reused_dialogue_page_is_acknowledged(
        "Fred the Farmer",
        4893,
        4899,
        "My sheep are getting mighty woolly. I'd be much obliged if you could shear them.",
        "Yes, that's it. Bring me 20 balls of wool. And I'm sure I could sort out some sort of payment.",
    );
}

#[test]
fn dialogue_continues_sedridor_pages_reusing_the_same_root() {
    if !api::test_support::game_data_available() {
        return;
    }
    assert_reused_dialogue_page_is_acknowledged(
        "Sedridor",
        4887,
        4892,
        "Welcome adventurer, to the world renowned Wizards' Tower.",
        "Have you delivered the research notes to my friend Aubury yet?",
    );
}

fn assert_reused_dialogue_page_is_acknowledged(
    npc: &str,
    root: i32,
    component: i32,
    first: &str,
    second: &str,
) {
    let mut snapshot = ready();
    snapshot.seed_chat_modal(root, vec![npc.into(), first.into()]);
    snapshot.seed_chat_options(vec![], component);
    let mut ledger = None;
    let handle = with_tick(&snapshot, &mut ledger, 1, |t| {
        t.actions
            .begin::<dialogue::Dialogue>(
                dialogue::DialogueArgs {
                    target: dialogue::DialogueTarget::Npc {
                        id: 0,
                        name: Arc::from(npc),
                    },
                    options: dialogue::DialogueOptions {
                        prefer: Arc::from([]),
                        choose: None,
                        ..Default::default()
                    },
                },
                &mut t.cx,
            )
            .unwrap()
    });
    with_tick(&snapshot, &mut ledger, 2, |t| {
        assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
    });
    assert!(matches!(
        emitted(&ledger),
        InteractReq::ContinueDialog { component_id: None }
    ));
    ledger.as_mut().unwrap().outbox.clear();
    // A fresh snapshot of the old page is not an acknowledgement.
    with_tick(&snapshot, &mut ledger, 3, |t| {
        assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
    });
    assert!(ledger.as_ref().unwrap().outbox.is_empty());
    snapshot.seed_chat_modal(root, vec![npc.into(), second.into()]);
    with_tick(&snapshot, &mut ledger, 4, |t| {
        assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
    });
    // The engine writes the next page in the resume's own cycle
    // (`ResumePauseButtonHandler.ts:7-13`, `chat.rs2:271-321`), so the real
    // page turn is continued on the tick it is observed (TICK-FIX #14).
    assert!(matches!(
        emitted(&ledger),
        InteractReq::ContinueDialog { component_id: None }
    ));
}

#[test]
fn dialogue_open_clock_starts_after_approaching_the_npc() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(tile(3184, 3273)));
    snapshot.seed_chat_modal(-1, vec![]);
    // The player starts five tiles west of Fred.
    snapshot.seed_local_player(local_player(tile(3184, 3273)));
    let npc = api::snapshot::NpcView {
        index: 7,
        r#type: Some(758),
        name: Some("Fred the Farmer".into()),
        actions: vec![Some("Talk-to".into())],
        tile: tile(3189, 3273),
        distance: 5,
        animation: -1,
        animation_frame: 0,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: -1,
        health: 1,
        total_health: 1,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: false,
        level: 0,
        size: 1,
        network: tile(3189, 3273),
        x: 0,
        z: 0,
        yaw: 0,
    };
    snapshot.seed_npcs(vec![npc.clone()]);
    let mut ledger = None;
    let handle = with_tick(&snapshot, &mut ledger, 1, |t| {
        t.actions
            .begin::<dialogue::Dialogue>(
                dialogue::DialogueArgs {
                    target: dialogue::DialogueTarget::Npc {
                        id: 758,
                        name: Arc::from("Fred the Farmer"),
                    },
                    options: dialogue::DialogueOptions {
                        prefer: Arc::from([]),
                        choose: None,
                        ..Default::default()
                    },
                },
                &mut t.cx,
            )
            .unwrap()
    });
    // The walk ends beside Fred.
    snapshot.seed_local_player(local_player(tile(3188, 3273)));
    snapshot.seed_npcs(vec![api::snapshot::NpcView { distance: 1, ..npc }]);
    snapshot.seed_local_player(local_player(tile(3188, 3273)));
    with_tick(&snapshot, &mut ledger, 32, |t| {
        assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
    });
    assert!(matches!(
        emitted(&ledger),
        InteractReq::Npc { index: Some(7), .. }
    ));
    accept_last(&mut ledger, 32, true);
    // The host stamps the receipt with the click's own tick, 32
    // (`script_observe.rs:1649-1657`). The engine reads the click in cycle 33
    // (`World.ts:355` before `:378`). Captain Siad writes this game message in
    // that cycle and resumes after `p_delay(2)`, so the page is written in
    // cycle 36 after `PLAYER_INFO`
    // (`quest_desertrescue/scripts/captain_siad.rs2:2-3`).
    snapshot.seed_chat_lines(vec![api::snapshot::ChatLineView {
        sequence: 1,
        text: "The captain looks up from his work as you address him.".into(),
        type_: 0,
        username: None,
    }]);
    with_tick(&snapshot, &mut ledger, 33, |t| {
        assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
    });
    // The first frame of tick 36 can come before the page packet.
    with_tick(&snapshot, &mut ledger, 36, |t| {
        assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
    });
    snapshot.seed_chat_modal(
        4893,
        vec!["Fred the Farmer".into(), "Well I need some wool...".into()],
    );
    snapshot.seed_chat_options(vec![], 4899);
    with_tick(&snapshot, &mut ledger, 36, |t| {
        assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
    });
    assert!(matches!(
        emitted(&ledger),
        InteractReq::ContinueDialog { component_id: None }
    ));
}

fn fred_npc(distance: i32, at: WorldTile) -> api::snapshot::NpcView {
    api::snapshot::NpcView {
        index: 7,
        r#type: Some(758),
        name: Some("Fred the Farmer".into()),
        actions: vec![Some("Talk-to".into())],
        tile: at,
        distance,
        animation: -1,
        animation_frame: 0,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: -1,
        health: 1,
        total_health: 1,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: false,
        level: 0,
        size: 1,
        network: at,
        x: 0,
        z: 0,
        yaw: 0,
    }
}

fn fred_args() -> dialogue::DialogueArgs {
    dialogue::DialogueArgs {
        target: dialogue::DialogueTarget::Npc {
            id: 758,
            name: Arc::from("Fred the Farmer"),
        },
        options: dialogue::DialogueOptions {
            prefer: Arc::from([]),
            choose: None,
            ..Default::default()
        },
    }
}

/// The bot is already beside the NPC when it clicks at observed tick 32. The
/// host stamps the receipt with the click's tick, 32
/// (`host-play/src/script_observe.rs:1649-1657`). The engine reads the click in
/// cycle 33 and runs the NPC script there; Siad's `mes` is in cycle 33 and
/// `p_delay(2)` resumes at 33 + 1 + 2 = 36
/// (`captain_siad.rs2:2-3`, `PlayerOps.ts:376-379`). `IF_OPENCHAT` follows
/// `PLAYER_INFO` in the cycle-36 output (`World.ts:1110-1123`), so the first
/// poll that sees tick 36 can come before the page. That poll must stay
/// pending, and the page can still arrive in tick 36 or 37.
#[test]
fn dialogue_adjacent_click_first_frame_of_the_page_tick_is_not_a_timeout() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(tile(3188, 3273)));
    snapshot.seed_chat_modal(-1, vec![]);
    snapshot.seed_local_player(local_player(tile(3189, 3272)));
    snapshot.seed_npcs(vec![fred_npc(1, tile(3189, 3273))]);
    let mut ledger = None;
    let handle = with_tick(&snapshot, &mut ledger, 32, |t| {
        let handle = t
            .actions
            .begin::<dialogue::Dialogue>(fred_args(), &mut t.cx)
            .unwrap();
        assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
        handle
    });
    assert!(matches!(
        emitted(&ledger),
        InteractReq::Npc { index: Some(7), .. }
    ));
    accept_last(&mut ledger, 32, true);
    snapshot.seed_chat_lines(vec![api::snapshot::ChatLineView {
        sequence: 1,
        text: "The captain looks up from his work as you address him.".into(),
        type_: 0,
        username: None,
    }]);
    with_tick(&snapshot, &mut ledger, 33, |t| {
        assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
    });
    let first_frame_of_36 = with_tick(&snapshot, &mut ledger, 36, |t| {
        t.actions.poll(&handle, &mut t.cx)
    });
    assert!(
        first_frame_of_36.is_pending(),
        "tick 36 observed before the cycle-36 IF_OPENCHAT: {first_frame_of_36:?}"
    );
    snapshot.seed_chat_modal(
        4893,
        vec!["Fred the Farmer".into(), "Well I need some wool...".into()],
    );
    snapshot.seed_chat_options(vec![], 4899);
    // The page lands one observed tick after the first frame of its own tick.
    with_tick(&snapshot, &mut ledger, 37, |t| {
        assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
    });
    assert!(matches!(
        emitted(&ledger),
        InteractReq::ContinueDialog { component_id: None }
    ));
}

/// With no page, the same click fails at the deadline: the engine's read tick
/// (33) plus the delay and observation ticks (4), not earlier and not later.
#[test]
fn dialogue_adjacent_click_deadline_counts_from_the_engine_read_tick() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(tile(3188, 3273)));
    snapshot.seed_chat_modal(-1, vec![]);
    snapshot.seed_local_player(local_player(tile(3189, 3272)));
    snapshot.seed_npcs(vec![fred_npc(1, tile(3189, 3273))]);
    let mut ledger = None;
    let handle = with_tick(&snapshot, &mut ledger, 32, |t| {
        let handle = t
            .actions
            .begin::<dialogue::Dialogue>(fred_args(), &mut t.cx)
            .unwrap();
        assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
        handle
    });
    accept_last(&mut ledger, 32, true);
    for observed in 33..37 {
        assert!(
            with_tick(&snapshot, &mut ledger, observed, |t| {
                t.actions.poll(&handle, &mut t.cx)
            })
            .is_pending(),
            "tick {observed} is inside the engine-read deadline"
        );
    }
    assert!(matches!(
        with_tick(&snapshot, &mut ledger, 37, |t| t.actions.poll(&handle, &mut t.cx)),
        Poll::Ready(Err(ActionError::Failed(reason)))
            if reason.as_ref() == "expected dialogue did not open"
    ));
}

/// The Talk-to click goes out when the NPC is operable from where the player
/// stands: beside its rectangle, never two tiles off, on a diagonal or under it
/// (`Target::ready`, `reachedEntity`: `GameMap.ts:428-430`). The server would path
/// a player after an earlier click (`Player.ts:1054-1083`), but it gives no
/// distance at which that is safe, so the bot does not choose one.
#[test]
fn dialogue_clicks_only_from_beside_the_npc() {
    if !api::test_support::game_data_available() {
        return;
    }
    let npc = tile(3189, 3273);
    for (player, clicks) in [
        (tile(3191, 3273), false),
        (tile(3190, 3274), false),
        (npc, false),
        (tile(3190, 3273), true),
        (tile(3188, 3273), true),
        (tile(3189, 3274), true),
    ] {
        let mut snapshot = ready();
        snapshot.seed_chat_modal(-1, vec![]);
        snapshot.seed_local_player(local_player(player));
        snapshot.seed_npcs(vec![fred_npc(1, npc)]);
        let mut ledger = None;
        let _handle = with_tick(&snapshot, &mut ledger, 1, |t| {
            let handle = t
                .actions
                .begin::<dialogue::Dialogue>(fred_args(), &mut t.cx)
                .unwrap();
            assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
            handle
        });
        let clicked = ledger.as_ref().unwrap().outbox.iter().any(|entry| {
            matches!(
                entry.effect,
                HostEffect::Interaction(InteractReq::Npc { .. })
            )
        });
        assert_eq!(clicked, clicks, "from {player:?} beside {npc:?}");
    }
}

/// From under the NPC and from its diagonal, a walk to the NPC's tile at radius
/// one has already arrived, but the NPC is not operable there
/// (`reachedEntity`: beside its rectangle only). The dialogue walks to the
/// stand beside it that the reach capability names, at radius 0, so the walk
/// ends where the NPC is ready; on that tile the Talk-to goes out.
#[test]
fn dialogue_walk_ends_beside_the_npc_and_then_clicks() {
    if !api::test_support::game_data_available() {
        return;
    }
    let npc = tile(3189, 3273);
    let world = |player: WorldTile| {
        let mut snapshot = ready();
        snapshot.seed_chat_modal(-1, vec![]);
        snapshot.seed_local_player(local_player(player));
        snapshot.seed_npcs(vec![fred_npc(1, npc)]);
        snapshot.seed_scene(api::snapshot::SceneView {
            available: true,
            base_x: npc.x - 5,
            base_z: npc.z - 5,
            level: 0,
            width: 11,
            height: 11,
            collision_flags: vec![0; 121],
        });
        let reach = scene_reach(&snapshot);
        (snapshot, reach)
    };
    let clicked = |ledger: &Option<Box<ledger::Ledger>>| {
        ledger.as_ref().unwrap().outbox.iter().any(|entry| {
            matches!(
                entry.effect,
                HostEffect::Interaction(InteractReq::Npc { .. })
            )
        })
    };
    for start in [npc, tile(3190, 3274)] {
        let (snapshot, reach) = world(start);
        let mut ledger = None;
        let handle = with_tick_reach(&snapshot, &reach, &mut ledger, 1, |t| {
            let handle = t
                .actions
                .begin::<dialogue::Dialogue>(fred_args(), &mut t.cx)
                .unwrap();
            assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
            handle
        });
        assert!(!clicked(&ledger), "no Talk-to from {start:?}");
        let HostEffect::Walk(request) = last_route_effect(&ledger) else {
            panic!("from {start:?} the dialogue walks first");
        };
        assert_eq!(request.radius, 0, "from {start:?}: an exact stand");
        let stand = request.target;
        assert_ne!(stand, start, "from {start:?} the walk is not already over");
        let (snapshot, reach) = world(stand);
        let poll = with_tick_reach(&snapshot, &reach, &mut ledger, 2, |t| {
            assert!(
                crate::reach_rules::Target::npc(&fred_npc(1, npc)).ready(
                    t.cx.snapshot(),
                    crate::reach_rules::Serve::Stand { reachable: true }
                ),
                "the walk from {start:?} ends on {stand:?}, where the NPC is operable"
            );
            t.actions.poll(&handle, &mut t.cx)
        });
        assert!(poll.is_pending());
        assert!(clicked(&ledger), "the Talk-to goes out from {stand:?}");
    }
}

/// The NPC is two tiles away across a wall, so the live flood cannot reach it
/// and gives no route length. The router's route (a door detour of 12 ticks)
/// sets the walk budget, not the straight-line distance of 2. A route that
/// ends short while the NPC stands still gets three fresh plans before the
/// last route failure becomes terminal.
#[test]
fn dialogue_door_detour_approach_budget_is_the_routers_route_length() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(tile(5, 5)));
    snapshot.seed_npcs(vec![fred_npc(2, tile(7, 5))]);
    let reach = wall_door_reach_view();
    let mut ledger = None;
    let handle = with_tick_reach(&snapshot, &reach, &mut ledger, 1, |t| {
        let handle = t
            .actions
            .begin::<dialogue::Dialogue>(fred_args(), &mut t.cx)
            .unwrap();
        assert!(t.actions.poll(&handle, &mut t.cx).is_pending());
        handle
    });
    assert!(matches!(
        last_route_effect(&ledger),
        HostEffect::AssessWalk(request) if request.target == tile(7, 5) && request.radius == 0
    ));
    post_assess_receipt(&mut ledger, 1, 12, None);
    let poll_at = |ledger: &mut Option<Box<ledger::Ledger>>, tick| {
        with_tick_reach(&snapshot, &reach, ledger, tick, |t| {
            t.actions.poll(&handle, &mut t.cx)
        })
    };
    assert!(poll_at(&mut ledger, 2).is_pending());
    assert!(matches!(
        last_route_effect(&ledger),
        HostEffect::Walk(request) if request.target == tile(7, 5) && request.radius == 0
    ));
    // The first walk starts at tick 2. Its 12 route ticks plus 2 slack ticks
    // keep it active through tick 15.
    for observed in [5, 9, 15] {
        let result = poll_at(&mut ledger, observed);
        assert!(
            result.is_pending(),
            "the first door detour is still walking at tick {observed}: {result:?}"
        );
    }
    assert!(poll_at(&mut ledger, 16).is_pending());
    assert!(poll_at(&mut ledger, 17).is_pending());
    assert!(matches!(
        last_route_effect(&ledger),
        HostEffect::AssessWalk(request) if request.target == tile(7, 5)
    ));
    post_assess_receipt(&mut ledger, 17, 12, None);
    assert!(poll_at(&mut ledger, 18).is_pending());
    assert!(matches!(last_route_effect(&ledger), HostEffect::Walk(_)));
    // The second detour has the same route-based budget.
    for observed in [21, 25, 31] {
        let result = poll_at(&mut ledger, observed);
        assert!(
            result.is_pending(),
            "the second door detour is still walking at tick {observed}: {result:?}"
        );
    }
    assert!(poll_at(&mut ledger, 32).is_pending());
    assert!(poll_at(&mut ledger, 33).is_pending());
    assert!(matches!(
        last_route_effect(&ledger),
        HostEffect::AssessWalk(request) if request.target == tile(7, 5)
    ));
    post_assess_receipt(&mut ledger, 33, 12, None);
    assert!(poll_at(&mut ledger, 34).is_pending());
    assert!(matches!(last_route_effect(&ledger), HostEffect::Walk(_)));
    assert!(poll_at(&mut ledger, 47).is_pending());
    assert!(matches!(
        poll_at(&mut ledger, 48),
        Poll::Ready(Err(ActionError::Failed(reason)))
            if reason.as_ref()
                == "dialogue approach failed: the walk did not reach the NPC by observed tick 48"
    ));
}

#[test]
fn sheep_partial_hand_in_spins_only_the_remaining_unheld_balls() {
    if !api::test_support::game_data_available() {
        return;
    }
    assert_sheep_partial_spin(true);
}

#[test]
fn sheep_spinning_exhausted_inputs_fail_below_the_held_target() {
    if !api::test_support::game_data_available() {
        return;
    }
    assert_sheep_partial_spin(false);
}

fn assert_sheep_partial_spin(finish_target: bool) {
    use client::io::ServerProt;
    compile_context_test(|cx| {
        let document: crate::quester::path::PathDocument =
            serde_json::from_str(crate::quester::compile::SHEEP_JSON).unwrap();
        let here = WorldTile {
            x: 2981,
            z: 3314,
            level: 0,
        };
        let path =
            crate::quester::compile::compile_uncached_for_test(&document, cx.selected, cx.quests)
                .unwrap();
        let step = path.sequences[1]
            .steps
            .iter()
            .find(|step| step.id.0.as_ref() == "spin")
            .unwrap();
        let mut client = wool_menu_client();
        let mut snapshot = ready();
        seed_dialogue_combat(&mut snapshot, false);
        let mut player = snapshot.local_player().unwrap().clone();
        player.player.network = here;
        player.player.actor.tile = here;
        snapshot.seed_local_player(player);
        snapshot.seed_locs(vec![LocView {
            tile: WorldTile {
                x: 2981,
                z: 3314,
                level: 0,
            },
            distance: 0,
            ..loc(2644, "Spinning wheel", "Spin")
        }]);
        snapshot.rebuild_family(&client, api::snapshot::Family::MakeProducts);
        let ball = ItemView {
            def: def(1759, "Ball of wool"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count: 6,
            actions: vec![],
            component_id: 3214,
        };
        let raw = ItemView {
            def: def(1737, "Wool"),
            slot: 1,
            ..ball.clone()
        };
        snapshot.seed_inventory(vec![ball.clone(), raw], 28);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_sheep_step(tick, 12, |cx| step.plan.begin(cx).unwrap())
        });
        for game_tick in 2..=4 {
            if game_tick == 4 {
                accept_last(&mut ledger, game_tick, true);
            }
            let result = with_tick(&snapshot, &mut ledger, game_tick, |tick| {
                with_sheep_step(tick, 12, |cx| run.poll(cx))
            });
            if game_tick == 3 {
                assert!(
                    matches!(
                        emitted(&ledger),
                        InteractReq::Loc {
                            x,
                            z,
                            id: Some(target),
                            action,
                            ..
                        } if (*x, *z) == (here.x, here.z)
                            && *target == 2644
                            && action == "Spin"
                    ),
                    "the approach anchor must not replace the selected loc's actual tile"
                );
            }
            assert!(
                result.is_pending(),
                "tick {game_tick}: {:?}",
                result.map(|result| result.map(|_| ()))
            );
        }
        assert!(matches!(
            emitted(&ledger),
            InteractReq::IfButton { component_id: 2120 }
        ));
        client.dialog_input_open = true;
        client.bump_gens(ServerProt::IF_OPENCHAT);
        snapshot.rebuild_family(&client, api::snapshot::Family::Modals);
        assert!(with_tick(&snapshot, &mut ledger, 5, |tick| {
            with_sheep_step(tick, 12, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(emitted(&ledger), InteractReq::AnswerCount { value: 6 }),
            "12 still due with 6 held needs exactly 6 spun, not another 20"
        );
        client.dialog_input_open = false;
        client.chat_modal_id = -1;
        client.bump_gens(ServerProt::IF_CLOSE);
        snapshot.rebuild_family(&client, api::snapshot::Family::Modals);
        snapshot.rebuild_family(&client, api::snapshot::Family::MakeProducts);
        for game_tick in 6..=7 {
            assert!(
                with_tick(&snapshot, &mut ledger, game_tick, |tick| {
                    with_sheep_step(tick, 12, |cx| run.poll(cx))
                })
                .is_pending(),
                "existing 6 balls are not the desired held output 12"
            );
        }
        snapshot.seed_inventory(
            vec![ItemView {
                count: 11,
                ..ball.clone()
            }],
            28,
        );
        assert!(
            with_tick(&snapshot, &mut ledger, 8, |tick| {
                with_sheep_step(tick, 12, |cx| run.poll(cx))
            })
            .is_pending(),
            "partial output must not complete the held target"
        );
        let settle = |cx: &mut StepContext<'_, '_>, outcome: Option<&StepOutcome>| {
            step.settle.evaluate(&PredicateContext {
                cx: &cx.tick.cx,
                pairs: cx.tick.pairs,
                quests: cx.quests,
                progress: cx.progress,
                required_after: cx.required_after,
                chat_since: 0,
                outcome,
            })
        };
        assert_eq!(
            with_tick(&snapshot, &mut ledger, 8, |tick| {
                with_sheep_step(tick, 12, |cx| settle(cx, None))
            }),
            Truth::False,
            "11 held balls cannot settle the journal's remaining 12"
        );
        if !finish_target {
            // No raw wool remains. Keep the full five-tick Make-X progress
            // window before we report a failed held target. See
            // `content/scripts/skill_crafting/scripts/spinning/spinning.rs2:87-110`.
            for _ in 0..100 {
                assert!(with_tick(&snapshot, &mut ledger, 8, |tick| {
                    with_sheep_step(tick, 12, |cx| run.poll(cx))
                })
                .is_pending());
            }
            for game_tick in 9..=12 {
                assert!(with_tick(&snapshot, &mut ledger, game_tick, |tick| {
                    with_sheep_step(tick, 12, |cx| run.poll(cx))
                })
                .is_pending());
            }
            assert!(matches!(
                with_tick(&snapshot, &mut ledger, 13, |tick| {
                    with_sheep_step(tick, 12, |cx| run.poll(cx))
                }),
                Poll::Ready(Err(ActionError::Failed(reason)))
                    if reason.as_ref() == "production did not reach the held target"
            ));
            return;
        }
        snapshot.seed_inventory(vec![ItemView { count: 12, ..ball }], 28);
        let Poll::Ready(Ok(outcome)) = with_tick(&snapshot, &mut ledger, 9, |tick| {
            with_sheep_step(tick, 12, |cx| run.poll(cx))
        }) else {
            panic!("the complete held target must finish production");
        };
        assert_eq!(
            with_tick(&snapshot, &mut ledger, 9, |tick| {
                with_sheep_step(tick, 12, |cx| settle(cx, Some(&outcome)))
            }),
            Truth::True
        );
    });
}

#[test]
fn dialogue_nearby_blocked_npc_keeps_approaching_until_clipping_allows_talk() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let row = cx.selected.npc_by_config("fred_the_farmer").unwrap();
        let npc_tile = tile(3186, 3273);
        let mut snapshot = ready();
        seed_dialogue_combat(&mut snapshot, false);
        let mut player = snapshot.local_player().unwrap().clone();
        player.player.actor.tile = tile(3188, 3273);
        player.player.network = tile(3188, 3273);
        snapshot.seed_local_player(player);
        snapshot.seed_npcs(vec![api::snapshot::NpcView {
            index: 42,
            r#type: Some(row.id as usize),
            name: row.display.clone(),
            actions: vec![Some("Talk-to".into())],
            tile: npc_tile,
            distance: 2,
            animation: -1,
            animation_frame: 0,
            pose_animation: -1,
            orientation: 0,
            target_orientation: 0,
            overhead_text: None,
            spot_animation: -1,
            spot_animation_stamp: 0,
            health: 1,
            total_health: 1,
            face_entity: -1,
            target: None,
            moving: false,
            running: false,
            in_combat: false,
            level: 1,
            size: 1,
            network: npc_tile,
            x: 0,
            z: 0,
            yaw: 0,
        }]);
        // The posted flood covers both actors; the closed barrier leaves the
        // NPC without a wall-valid adjacent dequeue rank.
        let mut exact_rank = vec![u16::MAX; 9];
        exact_rank[7] = 0;
        let blocked = api::query::ReachQueryView {
            available: true,
            base_x: 3186,
            base_z: 3272,
            level: 0,
            width: 3,
            height: 3,
            walkable: vec![0x1ff],
            reachable: vec![1 << 7],
            reachable_adj: vec![1 << 7],
            adjacent_rank: exact_rank.clone(),
            exact_rank,
            step: vec![0; 9],
            canlight: vec![],
        };
        let plan = compile_talk(
            test_args::<TalkArgs>(serde_json::json!({"npc":"fred_the_farmer"})),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick_reach(&snapshot, &blocked, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(
            with_tick_reach(&snapshot, &blocked, &mut ledger, 2, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending()
        );
        // The router assesses the route to the NPC's side first, because the
        // flood cannot reach it.
        match last_route_effect(&ledger) {
            HostEffect::AssessWalk(request) => {
                assert_eq!(request.target, npc_tile);
                assert_eq!(
                    request.radius, 0,
                    "route to the NPC's side, not an adjacent tile across the barrier"
                );
            }
            _ => panic!("geometric proximity cannot bypass closed clipping"),
        }
        post_assess_receipt(&mut ledger, 2, 9, None);
        assert!(
            with_tick_reach(&snapshot, &blocked, &mut ledger, 3, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending()
        );
        match last_route_effect(&ledger) {
            HostEffect::Walk(request) => {
                assert_eq!(request.target, npc_tile);
                assert_eq!(request.radius, 0);
            }
            _ => panic!("geometric proximity cannot bypass closed clipping"),
        }
        assert!(
            with_tick_reach(&snapshot, &blocked, &mut ledger, 4, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending()
        );
        assert!(
            ledger.as_ref().unwrap().outbox.iter().all(|action| {
                !matches!(
                    action.effect,
                    HostEffect::Interaction(InteractReq::Npc { .. })
                )
            }),
            "do not cancel the door approach and talk while clipping remains blocked"
        );
        // The barrier opens and the walk brings the player beside the NPC: the
        // flood now starts on the tile east of it and the NPC is operable from
        // there.
        let mut player = snapshot.local_player().unwrap().clone();
        player.player.actor.tile = tile(3187, 3273);
        player.player.network = tile(3187, 3273);
        snapshot.seed_local_player(player);
        let mut opened = blocked;
        opened.reachable[0] = (1 << 4) | (1 << 1);
        opened.reachable_adj[0] = (1 << 4) | (1 << 1);
        opened.exact_rank = vec![u16::MAX; 9];
        opened.exact_rank[4] = 0;
        opened.exact_rank[1] = 1;
        opened.adjacent_rank = opened.exact_rank.clone();
        opened.adjacent_rank[1] = 0;
        assert!(with_tick_reach(&snapshot, &opened, &mut ledger, 5, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(
                emitted(&ledger),
                InteractReq::Npc {
                    index: Some(42),
                    ..
                }
            ),
            "resume the same conversation once the observed barrier is traversable"
        );
    });
}

#[test]
fn walk_protection_warning_is_status_not_a_terminal_or_rewalk() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(tile(3100, 3200)));
    let mut ledger = None;
    let plan = WalkPlan {
        tile: tile(3200, 3200),
        radius: 1,
        options: crate::native::WalkOptions::default(),
        cross: Arc::<[Arc<str>]>::from(Vec::new()),
        protect: true,
        dialogue_prefer: None,
    };
    let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| plan.begin(cx).unwrap())
    });
    let (authority, request_id) = {
        let action = &ledger.as_ref().unwrap().outbox[0];
        (action.authority(), action.request_id.get())
    };
    ledger
        .as_mut()
        .unwrap()
        .walk_events
        .push(crate::native::WalkEvent {
            request_id,
            evidence: EvidenceStamp {
                run: authority.run(),
                tick: 2,
                sequence: 2,
            },
            kind: crate::native::WalkEventKind::Unprotectable {
                protect: crate::combat::GuardProtect::Missiles,
            },
            detail: Arc::from("Prayer 40 needed for Protect from Missiles"),
        });
    for tick in 2..5 {
        assert!(with_tick(&snapshot, &mut ledger, tick, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        let (label, detail) = run
            .waiting_for()
            .expect("warning surfaces through runner status");
        assert_eq!(label, "Walk protection");
        assert_eq!(
            detail.as_ref(),
            "Prayer 40 needed for Protect from Missiles"
        );
        assert!(
            authority.live(),
            "a warning must leave the walk's request live"
        );
        assert_eq!(
            ledger.as_ref().unwrap().outbox.len(),
            1,
            "keep the same walk"
        );
        assert!(
            ledger.as_ref().unwrap().walk_events.is_empty(),
            "consume the event once"
        );
    }
    snapshot.seed_local_player(local_player(tile(3200, 3200)));
    assert!(
        matches!(
            with_tick(&snapshot, &mut ledger, 5, |tick| with_step(tick, |cx| run
                .poll(cx))),
            Poll::Ready(Ok(_))
        ),
        "the warned walk can still arrive successfully"
    );
}

#[test]
fn talk_walk_user_input_blocks_before_dialogue_interaction() {
    if !api::test_support::game_data_available() {
        return;
    }
    let snapshot = ready();
    let mut ledger = None;
    let mut run = TalkRun {
        target: dialogue::DialogueTarget::Npc {
            id: 42,
            name: Arc::from("test npc"),
        },
        tile: Some(tile(3200, 3200)),
        leash: 1,
        options: dialogue::DialogueOptions {
            prefer: Arc::from([]),
            choose: None,
            ..Default::default()
        },
        expect_combat: None,
        walk: None,
        walk_retry: crate::native::WalkRetryState::default(),
        dialogue: None,
        started: false,
        open_page: false,
    };
    assert!(with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    post_user_input_walk_receipt(&mut ledger, 2);
    assert_manual_movement(with_tick(&snapshot, &mut ledger, 2, |tick| {
        with_step(tick, |cx| run.poll(cx))
    }));
    assert!(ledger
        .as_ref()
        .unwrap()
        .outbox
        .iter()
        .all(|action| { matches!(&action.effect, HostEffect::Walk(_)) }));
}

#[test]
fn refused_talk_approach_blocks_without_requeueing_the_walk() {
    if !api::test_support::game_data_available() {
        return;
    }
    for end in [WalkEnd::Failed, WalkEnd::Blocked, WalkEnd::Refused] {
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(WorldTile {
            x: 2632,
            z: 3222,
            level: 0,
        }));
        let mut ledger = None;
        let mut run = TalkRun {
            target: dialogue::DialogueTarget::Npc {
                id: 42,
                name: Arc::from("test npc"),
            },
            tile: Some(WorldTile {
                x: 3103,
                z: 3163,
                level: 2,
            }),
            leash: 6,
            options: dialogue::DialogueOptions {
                prefer: Arc::from([]),
                choose: None,
                ..Default::default()
            },
            expect_combat: None,
            walk: None,
            walk_retry: crate::native::WalkRetryState::default(),
            dialogue: None,
            started: false,
            open_page: false,
        };
        assert!(with_tick(&snapshot, &mut ledger, 40, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        let request_id = post_user_input_walk_receipt(&mut ledger, 66);
        let receipt = ledger.as_mut().unwrap().walk.as_mut().unwrap();
        receipt.end = end.clone();
        if matches!(&end, WalkEnd::Failed) {
            receipt.refusal = Some(crate::native::WalkRefusal::Unsurvivable);
        }
        let result = with_tick(&snapshot, &mut ledger, 66, |tick| {
            with_step(tick, |cx| run.poll(cx))
        });
        assert!(
            matches!(result, Poll::Ready(Err(ActionError::Blocked(_)))),
            "the owner must see the refused {end:?} approach, not another pending walk"
        );
        let requests: Vec<_> = ledger
            .as_ref()
            .unwrap()
            .outbox
            .iter()
            .map(|action| action.request_id.get())
            .collect();
        assert_eq!(requests, vec![request_id], "no second walk or dialogue");
    }
}

#[test]
fn talk_pre_dialogue_approach_retries_a_retryable_route_failure() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(tile(3100, 3100)));
    let mut ledger = None;
    let mut run = TalkRun {
        target: dialogue::DialogueTarget::Npc {
            id: 42,
            name: Arc::from("test npc"),
        },
        tile: Some(tile(3200, 3200)),
        leash: 1,
        options: dialogue::DialogueOptions {
            prefer: Arc::from([]),
            choose: None,
            ..Default::default()
        },
        expect_combat: None,
        walk: None,
        walk_retry: crate::native::WalkRetryState::default(),
        dialogue: None,
        started: false,
        open_page: false,
    };
    assert!(with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    let (first_request, _) = latest_walk_request(&ledger);

    post_walk_receipt(
        &mut ledger,
        2,
        WalkEnd::NoPath,
        Some("first talk route failed"),
    );
    assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    assert!(!run.started);
    assert!(run.dialogue.is_none());
    assert_eq!(walk_request_count(&ledger), 1);
    assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    assert_eq!(
        walk_request_count(&ledger),
        1,
        "the retry must wait for the next tick"
    );

    assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    let (retry_request, retry_tick) = latest_walk_request(&ledger);
    assert_ne!(retry_request, first_request);
    assert_eq!(retry_tick, 3);
    assert!(!run.started);
    assert!(run.dialogue.is_none());
    assert_eq!(walk_request_count(&ledger), 1);
}

#[test]
fn use_on_walk_user_input_blocks_before_interaction() {
    if !api::test_support::game_data_available() {
        return;
    }
    let snapshot = ready();
    let mut ledger = None;
    let mut run = UseOnRun {
        item: Arc::from("test item"),
        item_id: 1,
        target_id: 2,
        npc_ids: None,
        product: None,
        until: None,
        until_progress: None,
        no_product: None,
        kind: Arc::from("loc"),
        target_name: Some(Arc::from("test target")),
        tile: Some(tile(3200, 3200)),
        radius: 1,
        deadline: None,
        settle_duration: Duration::from_secs(20),
        walk: None,
        walk_retry: crate::native::WalkRetryState::default(),
        wall_fallback_tile: None,
        wall_fallback_pending: None,
        interaction: None,
        accepted: false,
        round_before: None,
        round_deadline: None,
        chat_since: 0,
        target_tile: None,
        anchored_stand_arrived: false,
        default_dialogue: true,
        dialogue_options: None,
        cast: None,
        dialogue: None,
        dialogue_started: None,
        dialogue_completed: false,
        accepted_tick: None,
        scene_activity_observed: false,
        scene_in_range_at_dispatch: false,
        scene_in_range_at_acceptance: false,
        avoid: reach::Avoid::default(),
        chase: None,
        chase_rewalks: CHASE_REWALKS,
        anchor_walk: false,
        retargets_left: reach::RETARGET_LIMIT,
        dispatched: None,
        approach: Default::default(),
        approach_dispatched: false,
    };
    assert!(with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| run.poll(cx))
    })
    .is_pending());
    run.deadline = Some(Duration::ZERO);
    post_user_input_walk_receipt(&mut ledger, 2);
    assert_manual_movement(with_tick(&snapshot, &mut ledger, 2, |tick| {
        with_step(tick, |cx| run.poll(cx))
    }));
    assert!(ledger
        .as_ref()
        .unwrap()
        .outbox
        .iter()
        .all(|action| { matches!(&action.effect, HostEffect::Walk(_)) }));
}
#[test]
fn path_walk_permissions_decode_as_tri_state_options() {
    let inherited = super::parse_walk_plan(test_args::<WalkArgs>(serde_json::json!({
        "tile": [3224, 3200, 0],
        "source": "walk opt-in test",
        "radius": 1,
    })))
    .unwrap();
    assert_eq!(inherited.options, crate::native::WalkOptions::default());

    let explicit = super::parse_walk_plan(test_args::<WalkArgs>(serde_json::json!({
        "tile": [3224, 3200, 0],
        "source": "walk opt-in test",
        "radius": 1,
        "allow_teleports": true,
        "allow_wilderness": false,
        "allow_prereq_dialogue": false,
        "allow_quest_start": true,
    })))
    .unwrap();
    assert_eq!(
        explicit.options,
        crate::native::WalkOptions {
            allow_teleports: crate::native::WalkBit::Allow,
            allow_wilderness: crate::native::WalkBit::Forbid,
            allow_danger_zones: crate::native::WalkBit::Inherit,
            allow_prereq_dialogue: crate::native::WalkBit::Forbid,
            allow_quest_start: crate::native::WalkBit::Allow,
        }
    );
}

#[test]
fn path_walk_radius_omitted_is_one_and_explicit_zero_is_the_exact_tile() {
    let radius = |radius: Option<u16>| {
        let mut args = serde_json::json!({
            "tile": [3224, 3200, 0],
            "source": "walk radius test",
        });
        if let Some(radius) = radius {
            args["radius"] = serde_json::json!(radius);
        }
        super::parse_walk_plan(test_args::<WalkArgs>(args))
            .unwrap()
            .radius
    };
    assert_eq!(radius(None), 1);
    assert_eq!(radius(Some(0)), 0);
    assert_eq!(radius(Some(1)), 1);
    assert_eq!(radius(Some(3)), 3);
}

#[test]
fn path_walk_dialogue_prefer_accepts_only_preference_fragments() {
    let parse = |dialogue: serde_json::Value| {
        let args = serde_json::json!({
            "tile": [3224, 3200, 0],
            "source": "crossing dialogue preference test",
            "dialogue": dialogue,
        });
        super::parse_walk_plan(test_args::<WalkArgs>(args))
    };
    let plan = parse(serde_json::json!({"prefer": ["Saradomin"]})).unwrap();
    assert_eq!(
        plan.dialogue_prefer
            .as_deref()
            .map(|fragments| fragments.iter().map(AsRef::as_ref).collect::<Vec<_>>()),
        Some(vec!["Saradomin"]),
    );
    assert!(parse(serde_json::json!({"prefer": [" "]})).is_err());
    assert!(parse(serde_json::json!({"choose": 1})).is_err());
    assert!(parse(serde_json::json!({"strict": true})).is_err());
}
#[test]
fn path_walk_crossing_and_protection_are_independent() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        for protect in [false, true] {
            let mut args = serde_json::json!({
                "tile": [3224, 3200, 0],
                "source": "walk opt-in test",
                "radius": 1,
            });
            if protect {
                args["guard"] = serde_json::json!("protect");
            } else {
                args["cross"] = serde_json::json!(["death-plateau-throwers"]);
            }
            let plan = super::compile_walk(&args, cx).unwrap();
            let mut snapshot = ready();
            snapshot.seed_local_player(local_player(tile(3100, 3200)));
            let mut ledger = None;
            let _run = with_tick(&snapshot, &mut ledger, 1, |tick| {
                with_step(tick, |cx| plan.begin(cx).unwrap())
            });
            let HostEffect::Walk(request) = &ledger.as_ref().unwrap().outbox[0].effect else {
                panic!("the compiled Path must emit a real native walk");
            };
            assert_eq!(request.protect, protect);
            if protect {
                assert!(request.cross.is_empty());
            } else {
                assert_eq!(request.cross.len(), 1);
                assert_eq!(&*request.cross[0], "death-plateau-throwers");
            }
        }
    });
}

#[test]
fn talk_expected_combat_only_hands_off_to_the_authored_opponent() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|compile| {
        let expected = compile
            .selected
            .npc_by_config("desertminingcaptain")
            .unwrap();
        for (target_kind, target_index, opponent_type, attacking_local, succeeds) in [
            (
                api::snapshot::ActorKind::Npc,
                42,
                Some(expected.id as usize),
                true,
                true,
            ),
            // The player's target (43) left the scene, as the form that just
            // died does, and the expected opponent attacks: it hands over.
            (
                api::snapshot::ActorKind::Npc,
                43,
                Some(expected.id as usize),
                true,
                true,
            ),
            (
                api::snapshot::ActorKind::Player,
                42,
                Some(expected.id as usize),
                true,
                false,
            ),
            (api::snapshot::ActorKind::Npc, 42, Some(0), true, false),
            (api::snapshot::ActorKind::Npc, 42, None, true, false),
            (
                api::snapshot::ActorKind::Npc,
                42,
                Some(expected.id as usize),
                false,
                false,
            ),
        ] {
            let plan = compile_talk(
                test_args::<TalkArgs>(serde_json::json!({
                    "npc":"desertminingcaptain",
                    "expect_combat":{"npc":"desertminingcaptain"}
                })),
                compile,
            )
            .unwrap();
            let mut snapshot = ready();
            snapshot.seed_chat_modal(4882, vec!["It's a funny captain...".into()]);
            let mut player = local_player(tile(3270, 3029));
            snapshot.seed_local_player(player.clone());
            let mut ledger = None;
            let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
                with_step(tick, |cx| plan.begin(cx).unwrap())
            });
            assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            snapshot.seed_chat_modal(-1, vec![]);
            player.player.actor.in_combat = true;
            player.player.actor.target = Some(api::snapshot::ActorTargetView {
                kind: target_kind,
                index: target_index,
            });
            snapshot.seed_local_player(player);
            snapshot.seed_npcs(vec![api::snapshot::NpcView {
                index: 42,
                r#type: opponent_type,
                name: expected.display.clone(),
                actions: vec![],
                tile: tile(3271, 3029),
                distance: 1,
                animation: -1,
                animation_frame: 0,
                pose_animation: -1,
                orientation: 0,
                target_orientation: 0,
                overhead_text: None,
                spot_animation: -1,
                spot_animation_stamp: 0,
                health: 40,
                total_health: 40,
                face_entity: -1,
                target: attacking_local.then_some(api::snapshot::ActorTargetView {
                    kind: api::snapshot::ActorKind::Player,
                    index: 0,
                }),
                moving: false,
                running: false,
                in_combat: false,
                level: 40,
                size: 1,
                network: tile(3271, 3029),
                x: 0,
                z: 0,
                yaw: 0,
            }]);
            let result = with_tick(&snapshot, &mut ledger, 3, |tick| {
                with_step(tick, |cx| run.poll(cx))
            });
            if succeeds {
                let Poll::Ready(Ok(outcome)) = result else {
                    panic!("expected authored captain combat handoff");
                };
                assert!(matches!(
                    outcome.receipt.as_ref().unwrap().as_any().downcast_ref::<TalkReceipt>(),
                    Some(TalkReceipt::HandedToCombat { npc_type })
                        if *npc_type == expected.id
                ));
            } else {
                assert!(matches!(
                    result,
                    Poll::Ready(Err(ActionError::CombatInterrupted))
                ));
            }
        }
    });
}

#[test]
fn talk_expected_combat_rejects_unknown_npc_config() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let result = compile_talk(
            test_args::<TalkArgs>(
                serde_json::json!({"npc":"desertminingcaptain","expect_combat":{"npc":"missing"}}),
            ),
            cx,
        );
        assert!(
            matches!(result, Err(CompileError { code, .. }) if code.as_ref() == "unresolved-npc")
        );
    });
}

#[path = "cast_tests.rs"]
mod cast_tests;
/// One NPC row for the expected-combat tests: `index`, config `r#type`, and
/// whether it targets the local player (index 0).
fn expected_combat_npc(
    index: usize,
    r#type: Option<usize>,
    attacking_local: bool,
) -> api::snapshot::NpcView {
    expected_combat_npc_at(index, r#type, attacking_local, 1, -1)
}

/// `expected_combat_npc` at `distance` tiles from the player, playing
/// `animation` (-1: none).
fn expected_combat_npc_at(
    index: usize,
    r#type: Option<usize>,
    attacking_local: bool,
    distance: i32,
    animation: i32,
) -> api::snapshot::NpcView {
    api::snapshot::NpcView {
        index,
        r#type,
        name: None,
        actions: vec![],
        tile: tile(3270 + distance, 3029),
        distance,
        animation,
        animation_frame: 0,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: 0,
        health: 40,
        total_health: 40,
        face_entity: -1,
        target: attacking_local.then_some(api::snapshot::ActorTargetView {
            kind: api::snapshot::ActorKind::Player,
            index: 0,
        }),
        moving: false,
        running: false,
        in_combat: false,
        level: 40,
        size: 1,
        network: tile(3270 + distance, 3029),
        x: 0,
        z: 0,
        yaw: 0,
    }
}

/// What the talk step does when the chat closes in an expected-combat case.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Handoff {
    /// The step hands over to the combat step (`HandedToCombat`).
    HandsOver,
    /// The dialogue stops with `CombatInterrupted`.
    Interrupted,
    /// Nothing attacks: the dialogue goes on.
    NotInterrupted,
}

/// The player's target, the NPC rows in the scene, the expected outcome and
/// why.
type HandoffCase = (
    Option<usize>,
    Vec<api::snapshot::NpcView>,
    Handoff,
    &'static str,
);

#[test]
fn talk_expected_combat_matches_the_opponent_that_attacks_before_the_player_retaliates() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|compile| {
        let expected = compile
            .selected
            .npc_by_config("desertminingcaptain")
            .unwrap();
        let other = compile.selected.npc_by_config("rowdymineguard").unwrap();
        let (expected_type, other_type) = (expected.id as usize, other.id as usize);
        // The player's target, the NPC rows in the scene, and whether the
        // handoff to the expected opponent succeeds. The chat closes
        // in the cycle that the opponent attacks: the player's target is the
        // dead form (gone from the scene, or still there), the talk partner, or
        // nothing yet.
        let cases: [HandoffCase; 11] = [
            (
                None,
                vec![expected_combat_npc(42, Some(expected_type), true)],
                Handoff::HandsOver,
                "no target yet",
            ),
            (
                Some(7),
                vec![expected_combat_npc(42, Some(expected_type), true)],
                Handoff::HandsOver,
                "the dead form is gone from the scene",
            ),
            (
                Some(7),
                vec![
                    expected_combat_npc(7, Some(other_type), false),
                    expected_combat_npc(42, Some(expected_type), true),
                ],
                Handoff::HandsOver,
                "the dead form is still shown and no longer attacks",
            ),
            (
                Some(7),
                vec![
                    expected_combat_npc(7, Some(other_type), true),
                    expected_combat_npc(42, Some(expected_type), true),
                ],
                Handoff::HandsOver,
                "the player still faces the talk partner, which faces it back, and the expected guard attacks",
            ),
            (
                Some(42),
                vec![expected_combat_npc(42, Some(expected_type), false)],
                Handoff::Interrupted,
                "the expected NPC does not target the player",
            ),
            (
                Some(42),
                vec![expected_combat_npc(42, Some(other_type), true)],
                Handoff::Interrupted,
                "an NPC of another type attacks",
            ),
            (
                Some(42),
                vec![],
                Handoff::NotInterrupted,
                "the player's target left the scene and nothing attacks: its face entity is stale",
            ),
            // Two NPCs of the expected type face the player. The handoff
            // names the attack, not the facing: a same-type bystander that
            // only faces the player from afar is not the opponent.
            (
                Some(43),
                vec![
                    expected_combat_npc_at(42, Some(expected_type), true, 3, -1),
                    expected_combat_npc_at(43, Some(expected_type), true, 3, 390),
                ],
                Handoff::HandsOver,
                "two guards face the player and the one that the player faces animates",
            ),
            (
                None,
                vec![
                    expected_combat_npc_at(42, Some(expected_type), true, 3, -1),
                    expected_combat_npc_at(43, Some(expected_type), true, 3, 390),
                ],
                Handoff::HandsOver,
                "two guards face the player and the other one animates",
            ),
            (
                Some(42),
                vec![
                    expected_combat_npc_at(42, Some(expected_type), true, 3, -1),
                    expected_combat_npc_at(7, Some(other_type), true, 3, 390),
                ],
                Handoff::Interrupted,
                "a bystander of the expected type faces the player and a different NPC attacks",
            ),
            (
                None,
                vec![
                    expected_combat_npc_at(42, Some(expected_type), true, 3, -1),
                    expected_combat_npc_at(7, Some(other_type), true, 1, -1),
                ],
                Handoff::Interrupted,
                "a bystander of the expected type faces the player from afar and another type stands beside it",
            ),
        ];
        for (target_index, npcs, expectation, why) in cases {
            let plan = compile_talk(
                test_args::<TalkArgs>(serde_json::json!({
                    "npc":"desertminingcaptain",
                    "expect_combat":{"npc":"desertminingcaptain"}
                })),
                compile,
            )
            .unwrap();
            let mut snapshot = ready();
            snapshot.seed_chat_modal(4882, vec!["The skeleton collapses.".into()]);
            let mut player = local_player(tile(3270, 3029));
            snapshot.seed_local_player(player.clone());
            let mut ledger = None;
            let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
                with_step(tick, |cx| plan.begin(cx).unwrap())
            });
            assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            snapshot.seed_chat_modal(-1, vec![]);
            player.player.actor.in_combat = true;
            player.player.actor.target = target_index.map(|index| api::snapshot::ActorTargetView {
                kind: api::snapshot::ActorKind::Npc,
                index,
            });
            snapshot.seed_local_player(player);
            snapshot.seed_npcs(npcs);
            let result = with_tick(&snapshot, &mut ledger, 3, |tick| {
                with_step(tick, |cx| run.poll(cx))
            });
            if expectation == Handoff::NotInterrupted {
                // A face entity that names an actor that is gone from the
                // scene is no attacker: the chat is closed by content.
                assert!(
                    result.is_pending(),
                    "{why}: the dialogue is not interrupted"
                );
            } else if expectation == Handoff::HandsOver {
                let Poll::Ready(Ok(outcome)) = result else {
                    panic!("{why}: expected the combat handoff");
                };
                assert!(
                    matches!(
                        outcome.receipt.as_ref().unwrap().as_any().downcast_ref::<TalkReceipt>(),
                        Some(TalkReceipt::HandedToCombat { npc_type })
                            if *npc_type == expected.id
                    ),
                    "{why}"
                );
            } else {
                assert!(
                    matches!(result, Poll::Ready(Err(ActionError::CombatInterrupted))),
                    "{why}: expected a combat interruption"
                );
            }
        }
    });
}

#[path = "chooser_tests.rs"]
mod chooser_tests;
#[path = "extension_tests.rs"]
mod extension_tests;
#[path = "network_coords_tests.rs"]
mod network_coords_tests;
fn with_loadout_context<R>(f: impl FnOnce(&CompileContext<'_>) -> R) -> R {
    compile_context_test(|base| {
        let row = api::loadout::Loadout::new("cook/disguise")
            .with_slot("torso", "Desert shirt")
            .with_slot("feet", "Desert boots");
        let loadouts =
            crate::quester::loadouts::LoadoutOverlay::new(Arc::from([]), Arc::from([row]));
        f(&CompileContext {
            loadouts: &loadouts,
            ..*base
        })
    })
}

pub(crate) fn loadout_test_item(alias: &str, container: ItemContainer, slot: i32) -> ItemView {
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let item = selected.item_by_alias(alias).unwrap();
    ItemView {
        def: def(item.id, item.name.as_deref().unwrap()),
        container,
        action_family: if container == ItemContainer::Equipment {
            ItemActionFamily::Component
        } else {
            ItemActionFamily::Held
        },
        slot,
        count: 1,
        actions: vec![],
        component_id: 0,
    }
}

pub(crate) fn loadout_predicate_truth(plan: &dyn PredicatePlan, snapshot: &GameSnapshot) -> Truth {
    let mut ledger = None;
    with_tick(snapshot, &mut ledger, 1, |tick| {
        plan.evaluate(&PredicateContext {
            cx: &tick.cx,
            quests: &api::quest_facts::QuestCatalog::empty(),
            progress: &[],
            required_after: tick.cx.evidence(),
            chat_since: 0,
            outcome: None,
            pairs: None,
        })
    })
}

#[test]
fn loadout_waits_for_inventory_observation_before_bank_plan() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|base| {
        let row = api::loadout::Loadout::new("cook/carry").with_carry("Lobster", 1);
        let loadouts =
            crate::quester::loadouts::LoadoutOverlay::new(Arc::from([]), Arc::from([row]));
        let cx = CompileContext {
            loadouts: &loadouts,
            ..*base
        };
        let plan = s2::compile_loadout(
            test_args::<s2::LoadoutArgs>(serde_json::json!({"loadout":"carry","at":"nearest"})),
            &cx,
        )
        .unwrap();
        let lobster_id = resolve_obj(&cx, "lobster").unwrap();
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(
            with_tick(&snapshot, &mut ledger, 2, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending(),
            "Loadout must wait until inventory and equipment are posted"
        );
        assert!(
            ledger
                .as_ref()
                .is_none_or(|ledger| ledger.outbox.is_empty()),
            "Loadout must not select a bank from unposted observations"
        );
        snapshot.seed_inventory(
            vec![ItemView {
                def: def(lobster_id, "Lobster"),
                container: ItemContainer::Inventory,
                action_family: ItemActionFamily::Held,
                slot: 0,
                count: 1,
                actions: vec![],
                component_id: 3214,
            }],
            28,
        );
        assert!(
            with_tick(&snapshot, &mut ledger, 3, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending(),
            "inventory alone must not stand in for an unposted equipment observation"
        );
        assert!(ledger
            .as_ref()
            .is_none_or(|ledger| ledger.outbox.is_empty()));
        snapshot.seed_equipment(vec![]);
        let ready_plan = s2::compile_loadout_ready(
            test_args::<s2::LoadoutArgs>(serde_json::json!({"loadout":"carry"})),
            &cx,
        )
        .unwrap();
        assert_eq!(
            loadout_predicate_truth(ready_plan.as_ref(), &snapshot),
            Truth::True,
            "fixture carries the complete loadout"
        );
        let result = with_tick(&snapshot, &mut ledger, 4, |tick| {
            with_step(tick, |cx| run.poll(cx))
        });
        assert!(
            matches!(result, Poll::Ready(Ok(_))),
            "Loadout must settle from fresh observations without a bank request"
        );
        assert!(
            ledger
                .as_ref()
                .is_none_or(|ledger| ledger.outbox.is_empty()),
            "the observed held carry must not be withdrawn again"
        );
    });
}

#[test]
fn exclusive_loadout_removes_extra_then_equips_held_item_without_banking() {
    if !api::test_support::game_data_available() {
        return;
    }
    with_loadout_context(|cx| {
        let args = serde_json::json!({"loadout":"disguise","exclusive":true});
        let plan = s2::compile_loadout(test_args::<s2::LoadoutArgs>(args.clone()), cx).unwrap();
        let ready_plan = s2::compile_loadout_ready(test_args::<s2::LoadoutArgs>(args), cx).unwrap();
        let shirt = loadout_test_item("desert_shirt", ItemContainer::Equipment, 4);
        let boots = loadout_test_item("desert_boots", ItemContainer::Inventory, 0);
        let helmet = loadout_test_item("rune_full_helm", ItemContainer::Equipment, 0);
        let mut snapshot = ready();
        snapshot.seed_equipment(vec![shirt.clone(), helmet.clone()]);
        snapshot.seed_inventory(vec![boots.clone()], 28);
        assert_eq!(
            loadout_predicate_truth(ready_plan.as_ref(), &snapshot),
            Truth::False
        );
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |step| plan.begin(step).unwrap())
        });
        for tick in 2..=3 {
            assert!(with_tick(&snapshot, &mut ledger, tick, |tick| {
                with_step(tick, |step| run.poll(step))
            })
            .is_pending());
        }
        assert!(
            matches!(emitted(&ledger), InteractReq::Unequip { name } if name == "Rune full helm")
        );

        let mut held_helmet = helmet;
        held_helmet.container = ItemContainer::Inventory;
        held_helmet.slot = 1;
        snapshot.seed_equipment(vec![shirt.clone()]);
        snapshot.seed_inventory(vec![boots.clone(), held_helmet.clone()], 28);
        for tick in 4..=5 {
            assert!(with_tick(&snapshot, &mut ledger, tick, |tick| {
                with_step(tick, |step| run.poll(step))
            })
            .is_pending());
        }
        assert!(
            matches!(emitted(&ledger), InteractReq::Wear { name, .. } if name == "Desert boots")
        );
        let mut worn_boots = boots;
        worn_boots.container = ItemContainer::Equipment;
        worn_boots.slot = 10;
        snapshot.seed_equipment(vec![shirt, worn_boots]);
        snapshot.seed_inventory(vec![held_helmet], 28);
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 6, |tick| {
                with_step(tick, |step| run.poll(step))
            }),
            Poll::Ready(Ok(_))
        ));
        assert_eq!(
            loadout_predicate_truth(ready_plan.as_ref(), &snapshot),
            Truth::True
        );
        // Admitting Wear revokes the prior Unequip owner's outbox.
        assert_eq!(ledger.as_ref().unwrap().outbox.len(), 1);
        assert!(ledger.as_ref().unwrap().outbox.iter().all(|action| {
            matches!(
                &action.effect,
                HostEffect::Interaction(InteractReq::Wear { .. } | InteractReq::Unequip { .. })
            )
        }));
    });
}

#[test]
fn exclusive_loadout_resumes_partial_outfit_without_stripping_correct_items() {
    if !api::test_support::game_data_available() {
        return;
    }
    with_loadout_context(|cx| {
        let plan = s2::compile_loadout(
            test_args::<s2::LoadoutArgs>(
                serde_json::json!({"loadout":"disguise","exclusive":true}),
            ),
            cx,
        )
        .unwrap();
        let shirt = loadout_test_item("desert_shirt", ItemContainer::Equipment, 4);
        let mut boots = loadout_test_item("desert_boots", ItemContainer::Inventory, 0);
        let mut snapshot = ready();
        snapshot.seed_equipment(vec![shirt.clone()]);
        snapshot.seed_inventory(vec![boots.clone()], 28);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |step| plan.begin(step).unwrap())
        });
        for tick in 2..=3 {
            assert!(with_tick(&snapshot, &mut ledger, tick, |tick| {
                with_step(tick, |step| run.poll(step))
            })
            .is_pending());
        }
        assert!(
            matches!(emitted(&ledger), InteractReq::Wear { name, .. } if name == "Desert boots")
        );
        boots.container = ItemContainer::Equipment;
        boots.slot = 10;
        snapshot.seed_equipment(vec![shirt, boots]);
        snapshot.seed_inventory(vec![], 28);
        assert!(matches!(
            with_tick(&snapshot, &mut ledger, 4, |tick| {
                with_step(tick, |step| run.poll(step))
            }),
            Poll::Ready(Ok(_))
        ));
        assert_eq!(ledger.as_ref().unwrap().outbox.len(), 1);
    });
}

#[test]
fn exclusive_loadout_blocks_before_removal_when_inventory_is_full() {
    if !api::test_support::game_data_available() {
        return;
    }
    with_loadout_context(|cx| {
        let plan = s2::compile_loadout(
            test_args::<s2::LoadoutArgs>(
                serde_json::json!({"loadout":"disguise","exclusive":true}),
            ),
            cx,
        )
        .unwrap();
        let mut snapshot = ready();
        snapshot.seed_equipment(vec![
            loadout_test_item("desert_shirt", ItemContainer::Equipment, 4),
            loadout_test_item("desert_boots", ItemContainer::Equipment, 10),
            loadout_test_item("rune_full_helm", ItemContainer::Equipment, 0),
        ]);
        snapshot.seed_inventory(
            (0..28)
                .map(|slot| loadout_test_item("lobster", ItemContainer::Inventory, slot))
                .collect(),
            28,
        );
        let mut ledger = None;
        let result = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |step| plan.begin(step).unwrap().poll(step))
        });
        assert!(
            matches!(result, Poll::Ready(Err(ActionError::Blocked(reason)))
            if reason.as_ref() == "exclusive loadout: inventory space required to remove worn items")
        );
        assert!(ledger
            .as_ref()
            .is_none_or(|ledger| ledger.outbox.is_empty()));
    });
}

#[test]
fn exclusive_loadout_can_remove_ammo_into_a_held_stack_with_full_inventory() {
    if !api::test_support::game_data_available() {
        return;
    }
    with_loadout_context(|cx| {
        let plan = s2::compile_loadout(
            test_args::<s2::LoadoutArgs>(
                serde_json::json!({"loadout":"disguise","exclusive":true}),
            ),
            cx,
        )
        .unwrap();
        let mut arrows = loadout_test_item("bronze_arrow", ItemContainer::Equipment, 13);
        arrows.def.stackable = true;
        arrows.count = 20;
        let mut held_arrows = arrows.clone();
        held_arrows.container = ItemContainer::Inventory;
        held_arrows.slot = 27;
        let mut inventory = (0..27)
            .map(|slot| loadout_test_item("lobster", ItemContainer::Inventory, slot))
            .collect::<Vec<_>>();
        inventory.push(held_arrows);
        let mut snapshot = ready();
        snapshot.seed_inventory(inventory, 28);
        snapshot.seed_equipment(vec![
            loadout_test_item("desert_shirt", ItemContainer::Equipment, 4),
            loadout_test_item("desert_boots", ItemContainer::Equipment, 10),
            arrows,
        ]);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |step| plan.begin(step).unwrap())
        });
        for tick in 2..=3 {
            assert!(with_tick(&snapshot, &mut ledger, tick, |tick| {
                with_step(tick, |step| run.poll(step))
            })
            .is_pending());
        }
        assert!(
            matches!(emitted(&ledger), InteractReq::Unequip { name } if name == "Bronze arrow")
        );
    });
}

#[test]
fn equipment_only_requires_exact_observed_set_and_preserves_unknown() {
    if !api::test_support::game_data_available() {
        return;
    }
    with_loadout_context(|cx| {
        let predicate = compile_predicate(
            &PredicateDocument::Fact {
                kind: "equipment_only".into(),
                version: 1,
                args: serde_json::json!({"objs":["desert_shirt","desert_boots"]}),
            },
            cx,
        )
        .unwrap();
        let mut snapshot = ready();
        assert_eq!(
            loadout_predicate_truth(predicate.as_ref(), &snapshot),
            Truth::Unknown
        );
        let shirt = loadout_test_item("desert_shirt", ItemContainer::Equipment, 4);
        let boots = loadout_test_item("desert_boots", ItemContainer::Equipment, 10);
        let helmet = loadout_test_item("rune_full_helm", ItemContainer::Equipment, 0);
        for (worn, expected) in [
            (vec![], Truth::False),
            (vec![shirt.clone()], Truth::False),
            (vec![shirt.clone(), boots.clone(), helmet], Truth::False),
            (vec![shirt, boots], Truth::True),
        ] {
            snapshot.seed_equipment(worn);
            assert_eq!(
                loadout_predicate_truth(predicate.as_ref(), &snapshot),
                expected
            );
        }
        let empty = s2::compile_equipment_only(
            test_args::<s2::EquipmentOnlyArgs>(serde_json::json!({"objs":[]})),
            cx,
        )
        .unwrap();
        assert_eq!(
            loadout_predicate_truth(empty.as_ref(), &snapshot),
            Truth::False
        );
        snapshot.seed_equipment(vec![]);
        assert_eq!(
            loadout_predicate_truth(empty.as_ref(), &snapshot),
            Truth::True
        );
    });
}

/// desertrescue's `stow-extras` skips on `pack_only` with its keep list: true
/// once a `deposit_all` with that list (plus the Path's protected items)
/// would move nothing, false while any other row is held, Unknown unobserved.
#[test]
fn pack_only_allows_listed_and_protected_rows_and_preserves_unknown() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|base| {
        let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
        let protected = [selected.item_by_alias("bronze_axe").unwrap().id];
        let cx = CompileContext {
            keep_ids: &protected,
            ..*base
        };
        let predicate = compile_predicate(
            &PredicateDocument::Fact {
                kind: "pack_only".into(),
                version: 1,
                args: serde_json::json!({"objs":["coins","shantay_pass","desert_shirt"]}),
            },
            &cx,
        )
        .unwrap();
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        assert_eq!(
            loadout_predicate_truth(predicate.as_ref(), &snapshot),
            Truth::Unknown
        );
        let row = |alias, slot| loadout_test_item(alias, ItemContainer::Inventory, slot);
        let mut emptied_helm = row("rune_full_helm", 1);
        emptied_helm.count = 0;
        for (pack, expected) in [
            (vec![], Truth::True),
            (vec![row("coins", 0)], Truth::True),
            (vec![row("coins", 0), row("bronze_axe", 1)], Truth::True),
            (
                vec![row("coins", 0), row("rune_full_helm", 1)],
                Truth::False,
            ),
            (vec![emptied_helm, row("desert_shirt", 2)], Truth::True),
        ] {
            snapshot.seed_inventory(pack, 28);
            assert_eq!(
                loadout_predicate_truth(predicate.as_ref(), &snapshot),
                expected
            );
        }
    });
}

/// The CI6 desertrescue park: after the stage-0 buys and `desert-kit`, the
/// pack held only kept rows, yet `stow-extras` (`deposit_all`, empty settle)
/// was reselected every boundary until the watchdog parked it. Its bundled
/// skip must now prove that pack clean, admit every kept row, and still run
/// for anything else.
#[test]
fn desertrescue_stow_extras_skips_the_observed_clean_pack() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let document: crate::quester::path::PathDocument =
            serde_json::from_str(crate::quester::compile::DESERT_RESCUE_JSON).unwrap();
        let stow = document
            .roles
            .iter()
            .flat_map(|role| &role.sequences)
            .flat_map(|sequence| &sequence.steps)
            .find(|step| step.id.0.as_ref() == "stow-extras")
            .unwrap();
        let PredicateDocument::Any(items) = &stow.skip_if else {
            panic!("stow-extras skip_if is an Any");
        };
        let clean = items
            .iter()
            .find(
                |item| matches!(item, PredicateDocument::Fact { kind, .. } if kind == "pack_only"),
            )
            .expect("stow-extras skips once the pack holds only its keep list");
        let predicate = compile_predicate(clean, cx).unwrap();
        let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
        let row = |id: i32, slot: i32| ItemView {
            def: def(id, "row"),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot,
            count: 1,
            actions: vec![],
            component_id: 3214,
        };
        // `EV/.../03-end-fail.json`: coins, passes, waterskins, bars,
        // feathers, hammer, rune scimitar and lobsters.
        let observed = [995, 1854, 1823, 2349, 314, 2347, 1333, 379];
        let mut snapshot = ready();
        snapshot.seed_inventory(
            observed
                .iter()
                .enumerate()
                .map(|(slot, id)| row(*id, slot as i32))
                .collect(),
            28,
        );
        assert_eq!(
            loadout_predicate_truth(predicate.as_ref(), &snapshot),
            Truth::True
        );
        for alias in stow.args["keep"].as_array().unwrap() {
            let id = selected.item_by_alias(alias.as_str().unwrap()).unwrap().id;
            snapshot.seed_inventory(vec![row(id, 0)], 28);
            assert_eq!(
                loadout_predicate_truth(predicate.as_ref(), &snapshot),
                Truth::True,
                "kept row {alias} must not rerun the sweep"
            );
        }
        let helm = selected.item_by_alias("rune_full_helm").unwrap().id;
        snapshot.seed_inventory(vec![row(995, 0), row(helm, 1)], 28);
        assert_eq!(
            loadout_predicate_truth(predicate.as_ref(), &snapshot),
            Truth::False
        );
    });
}

/// The Desert Rescue cell-escape rocks are `aploc2` approach triggers
/// (`quest_desertrescue.rs2:231-247`) whose whole neighbourhood is blocked
/// ground (`maps/m51_47.jm2`, flag f1 on x3272-3281 z3037-3041). An approach
/// anchor made the Quester demand a radius-one walk that no route can meet
/// (NoPath, C0 live cell). Each rock now pins its exact loc tile and carries no
/// anchor, so the step sends the operation and the server walks the player.
#[test]
fn desertrescue_climb_rocks_pin_their_tile_and_dispatch_without_a_walk() {
    if !api::test_support::game_data_available() {
        return;
    }
    let rocks = [
        (
            "climb-cell-rock-1",
            "ttcellclimbrock1",
            "Climb-to",
            tile(3280, 3038),
            tile(3282, 3035),
        ),
        (
            "climb-cell-rock-2",
            "ttcellclimbrock2",
            "Climb-to",
            tile(3278, 3039),
            tile(3279, 3038),
        ),
        (
            "climb-cell-rock-3",
            "ttcellclimbrock3",
            "Climb-to",
            tile(3276, 3040),
            tile(3277, 3039),
        ),
        (
            "climb-cell-rock-4",
            "ttcellclimbrock4",
            "Climb down",
            tile(3274, 3039),
            tile(3275, 3040),
        ),
    ];
    compile_context_test(|cx| {
        let document: crate::quester::path::PathDocument =
            serde_json::from_str(crate::quester::compile::DESERT_RESCUE_JSON).unwrap();
        for (id, config, op, rock_tile, player_tile) in rocks {
            let step = document
                .roles
                .iter()
                .flat_map(|role| &role.sequences)
                .flat_map(|sequence| &sequence.steps)
                .find(|step| step.id.0.as_ref() == id)
                .unwrap_or_else(|| panic!("{id} is in the Desert Rescue Path"));
            assert_eq!(step.args["target"]["loc"], config, "{id}");
            assert_eq!(
                step.args["target"]["tile"],
                serde_json::json!([rock_tile.x, rock_tile.z, rock_tile.level]),
                "{id} pins the exact rock tile"
            );
            assert!(
                step.args["target"]["source"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty()),
                "{id} states the source of its pin"
            );
            assert!(
                step.args.get("anchor").is_none(),
                "{id} has no approach anchor: the server's aploc handler walks"
            );

            // The rock stands inside blocked ground, as in the real map, and the
            // player stands on a blocked tile beside it.
            let mut rock = loc(resolve_loc(cx, config).unwrap(), "Rock", op);
            rock.tile = rock_tile;
            rock.shape = 10;
            rock.block_walk = true;
            rock.distance = (player_tile.x - rock_tile.x)
                .abs()
                .max((player_tile.z - rock_tile.z).abs());
            let scene = api::snapshot::SceneView {
                available: true,
                base_x: rock_tile.x - 5,
                base_z: rock_tile.z - 5,
                level: rock_tile.level,
                width: 11,
                height: 11,
                collision_flags: vec![client::dash3d::CollisionFlag::SQ_BLOCKED; 121],
            };
            let mut snapshot = ready();
            snapshot.seed_local_player(local_player(player_tile));
            snapshot.seed_scene(scene);
            snapshot.seed_locs(vec![rock]);

            let plan = compile_interact(test_args::<InteractArgs>(step.args.clone()), cx).unwrap();
            let mut ledger = None;
            let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
                with_step(tick, |step| plan.begin(step).unwrap())
            });
            for tick in 2..=4 {
                let _ = with_tick(&snapshot, &mut ledger, tick, |tick| {
                    with_step(tick, |step| run.poll(step))
                });
            }
            assert_eq!(
                walk_request_count(&ledger),
                0,
                "{id} must not request a radius-one walk"
            );
            assert!(
                matches!(
                    emitted(&ledger),
                    InteractReq::Loc { x, z, level, action, .. }
                        if (*x, *z, *level) == (rock_tile.x, rock_tile.z, rock_tile.level)
                            && action == op
                ),
                "{id} sends its operation to the pinned rock"
            );
        }
    });
}

#[test]
fn exclusive_loadout_rejects_strip_and_lower_tier_in_step_and_predicate() {
    if !api::test_support::game_data_available() {
        return;
    }
    with_loadout_context(|cx| {
        for conflict in ["strip", "allow_lower_tier"] {
            let mut args = serde_json::json!({"loadout":"disguise","exclusive":true});
            args[conflict] = true.into();
            assert_eq!(
                s2::compile_loadout(test_args::<s2::LoadoutArgs>(args.clone()), cx)
                    .err()
                    .unwrap()
                    .code
                    .as_ref(),
                "exclusive-loadout-requires-exact-items"
            );
            assert_eq!(
                s2::compile_loadout_ready(test_args::<s2::LoadoutArgs>(args), cx)
                    .err()
                    .unwrap()
                    .code
                    .as_ref(),
                "exclusive-loadout-requires-exact-items"
            );
        }
    });
}

#[test]
fn anchored_use_on_loc_reaches_the_loc_from_the_anchor_radius_edge() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let origin = tile(3167, 3308);
        let from = tile(origin.x - 4, origin.z);
        let (mut snapshot, mut target, _) = use_on_footprint_fixture(cx, from);
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "grain", "target": {"loc": "hopper_lumbridge"},
                "anchor": {"tile": [3166, 3308, 0], "source": "unit fixture"},
                "radius": 3
            })),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(
                ledger.as_ref().and_then(|ledger| ledger.outbox.first()).map(|entry| &entry.effect),
                Some(HostEffect::Walk(request))
                    if request.target == origin && request.loc_id == Some(target.id)
                        && request.radius == 1
            ),
            "arrival at the authored radius edge must still approach the actual loc"
        );

        snapshot.seed_local_player(local_player(tile(origin.x + 3, origin.z)));
        target.distance = 3;
        let mut decoy = target.clone();
        decoy.tile.x += 4;
        decoy.distance = 1;
        snapshot.seed_locs(vec![decoy, target.clone()]);
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(
                emitted(&ledger),
                InteractReq::UseOn { x, z, target_item_id: Some(id), .. }
                    if (*x, *z, *id) == (origin.x, origin.z, target.id)
            ),
            "the anchor-selected loc stays pinned after approaching outside the anchor radius"
        );
    });
}

#[test]
fn anchored_use_on_wall_walk_uses_network_side_then_falls_back_once() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let wall_tile = tile(3167, 3308);
        let network = tile(wall_tile.x + 3, wall_tile.z);
        let rendered = tile(wall_tile.x - 3, wall_tile.z);
        let (mut snapshot, mut wall, _) = use_on_footprint_fixture(cx, network);
        wall.layer = LocLayer::Wall;
        wall.shape = 0;
        wall.angle = 2;
        wall.distance = 3;
        snapshot.seed_local_player(local_player_with_network(rendered, network));
        snapshot.seed_locs(vec![wall]);
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "grain",
                "target": {"loc": "hopper_lumbridge"},
                "anchor": {
                    "tile": [3166, 3308, 0],
                    "source": "network tile fixture"
                },
                "radius": 6
            })),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |step| plan.begin(step).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(matches!(
            ledger.as_ref().unwrap().outbox.last().map(|entry| &entry.effect),
            Some(HostEffect::Walk(request))
                if request.target == tile(wall_tile.x + 1, wall_tile.z)
                    && request.radius == 0
                    && request.loc_id.is_none()
        ));
        let initial_request_id = ledger
            .as_ref()
            .unwrap()
            .outbox
            .last()
            .unwrap()
            .request_id
            .get();
        assert_eq!(
            post_user_input_walk_receipt(&mut ledger, 3),
            initial_request_id
        );
        {
            let receipt = ledger.as_mut().unwrap().walk.as_mut().unwrap();
            receipt.end = WalkEnd::NoPath;
            receipt.detail = Some(Arc::from("unrelated host route detail"));
        }
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            for _ in 0..31 {
                assert!(tick.cx.budget.transition());
            }
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(
            !ledger.as_ref().unwrap().outbox.iter().any(|entry| {
                matches!(&entry.effect, HostEffect::Walk(request)
                    if request.target == wall_tile && request.radius == 0)
            }),
            "the retry remains pending after the route receipt uses the last transition"
        );
        assert!(with_tick(&snapshot, &mut ledger, 4, |tick| {
            for _ in 0..32 {
                assert!(tick.cx.budget.transition());
            }
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(
            !ledger.as_ref().unwrap().outbox.iter().any(|entry| {
                matches!(&entry.effect, HostEffect::Walk(request)
                    if request.target == wall_tile && request.radius == 0)
            }),
            "a budget-exhausted retry start remains queued"
        );
        assert!(with_tick(&snapshot, &mut ledger, 5, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(matches!(
            ledger.as_ref().unwrap().outbox.last().map(|entry| &entry.effect),
            Some(HostEffect::Walk(request))
                if request.target == wall_tile
                    && request.radius == 0
                    && request.loc_id.is_none()
        ));
        let fallback_request_id = ledger
            .as_ref()
            .unwrap()
            .outbox
            .last()
            .unwrap()
            .request_id
            .get();
        assert_ne!(fallback_request_id, initial_request_id);

        assert_eq!(
            post_user_input_walk_receipt(&mut ledger, 6),
            fallback_request_id
        );
        {
            let receipt = ledger.as_mut().unwrap().walk.as_mut().unwrap();
            receipt.end = WalkEnd::NoPath;
            receipt.detail = Some(Arc::from("fallback route has no path"));
        }
        assert!(with_tick(&snapshot, &mut ledger, 6, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(with_tick(&snapshot, &mut ledger, 7, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(matches!(
            ledger.as_ref().unwrap().outbox.last().map(|entry| &entry.effect),
            Some(HostEffect::Walk(request))
                if request.target == wall_tile && request.radius == 0
        ));
        let final_request_id = ledger
            .as_ref()
            .unwrap()
            .outbox
            .last()
            .unwrap()
            .request_id
            .get();
        assert_ne!(final_request_id, fallback_request_id);
        assert_eq!(
            post_user_input_walk_receipt(&mut ledger, 8),
            final_request_id
        );
        {
            let receipt = ledger.as_mut().unwrap().walk.as_mut().unwrap();
            receipt.end = WalkEnd::NoPath;
            receipt.detail = Some(Arc::from("final fallback route failure"));
        }
        let result = with_tick(&snapshot, &mut ledger, 8, |tick| {
            with_step(tick, |step| run.poll(step))
        });
        assert!(matches!(
            result,
            Poll::Ready(Err(ActionError::Blocked(reason)))
                if reason.as_ref() == "final fallback route failure"
        ));
        assert!(!ledger
            .as_ref()
            .unwrap()
            .outbox
            .iter()
            .any(|entry| matches!(&entry.effect, HostEffect::Interaction(_))));
    });
}

#[test]
fn anchored_interact_wall_walk_preserves_no_path_detail_at_deadline_after_one_fallback() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let wall_tile = tile(3167, 3308);
        let network = tile(wall_tile.x + 3, wall_tile.z);
        let rendered = tile(wall_tile.x - 3, wall_tile.z);
        let (mut snapshot, mut wall, _) = use_on_footprint_fixture(cx, network);
        wall.id = resolve_loc(cx, "death_harold_door").unwrap();
        wall.actions = vec![Some("Open".into())];
        wall.layer = LocLayer::Wall;
        wall.shape = 0;
        wall.angle = 2;
        wall.distance = 3;
        snapshot.seed_local_player(local_player_with_network(rendered, network));
        snapshot.seed_locs(vec![wall]);
        let plan = compile_interact(
            test_args::<InteractArgs>(serde_json::json!({
                "target": {"loc": "death_harold_door"},
                "op": "Open",
                "anchor": {"tile": [3166, 3308, 0], "source": "network tile fixture"},
                "radius": 6
            })),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |step| plan.begin(step).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(matches!(
            ledger.as_ref().unwrap().outbox.last().map(|entry| &entry.effect),
            Some(HostEffect::Walk(request))
                if request.target == tile(wall_tile.x + 1, wall_tile.z)
                    && request.radius == 0
                    && request.loc_id.is_none()
        ));
        let initial_request_id = ledger
            .as_ref()
            .unwrap()
            .outbox
            .last()
            .unwrap()
            .request_id
            .get();

        assert_eq!(
            post_user_input_walk_receipt(&mut ledger, 3),
            initial_request_id
        );
        {
            let receipt = ledger.as_mut().unwrap().walk.as_mut().unwrap();
            receipt.end = WalkEnd::NoPath;
            receipt.detail = Some(Arc::from("unrelated host route detail"));
        }
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            for _ in 0..31 {
                assert!(tick.cx.budget.transition());
            }
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(
            !ledger.as_ref().unwrap().outbox.iter().any(|entry| {
                matches!(&entry.effect, HostEffect::Walk(request)
                    if request.target == wall_tile && request.radius == 0)
            }),
            "the retry remains pending after the route receipt uses the last transition"
        );
        assert!(with_tick(&snapshot, &mut ledger, 4, |tick| {
            for _ in 0..32 {
                assert!(tick.cx.budget.transition());
            }
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(
            !ledger.as_ref().unwrap().outbox.iter().any(|entry| {
                matches!(&entry.effect, HostEffect::Walk(request)
                    if request.target == wall_tile && request.radius == 0)
            }),
            "a budget-exhausted retry start remains queued"
        );
        assert!(with_tick(&snapshot, &mut ledger, 5, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(matches!(
            ledger.as_ref().unwrap().outbox.last().map(|entry| &entry.effect),
            Some(HostEffect::Walk(request))
                if request.target == wall_tile
                    && request.radius == 0
                    && request.loc_id.is_none()
        ));
        let fallback_request_id = ledger
            .as_ref()
            .unwrap()
            .outbox
            .last()
            .unwrap()
            .request_id
            .get();
        assert_ne!(fallback_request_id, initial_request_id);

        assert_eq!(
            post_user_input_walk_receipt(&mut ledger, 6),
            fallback_request_id
        );
        {
            let receipt = ledger.as_mut().unwrap().walk.as_mut().unwrap();
            receipt.end = WalkEnd::NoPath;
            receipt.detail = Some(Arc::from("fallback route has no path"));
        }
        assert!(with_tick(&snapshot, &mut ledger, 6, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(with_tick(&snapshot, &mut ledger, 7, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(matches!(
            ledger.as_ref().unwrap().outbox.last().map(|entry| &entry.effect),
            Some(HostEffect::Walk(request))
                if request.target == wall_tile && request.radius == 0
        ));
        let final_request_id = ledger
            .as_ref()
            .unwrap()
            .outbox
            .last()
            .unwrap()
            .request_id
            .get();
        assert_ne!(final_request_id, fallback_request_id);
        assert_eq!(
            post_user_input_walk_receipt(&mut ledger, 8),
            final_request_id
        );
        {
            let receipt = ledger.as_mut().unwrap().walk.as_mut().unwrap();
            receipt.end = WalkEnd::NoPath;
            receipt.detail = Some(Arc::from("final fallback route failure"));
        }
        let result = with_tick(&snapshot, &mut ledger, 8, |tick| {
            with_step(tick, |step| run.poll(step))
        });
        assert!(matches!(
            result,
            Poll::Ready(Err(ActionError::Blocked(reason)))
                if reason.as_ref() == "final fallback route failure"
        ));
        assert!(!ledger
            .as_ref()
            .unwrap()
            .outbox
            .iter()
            .any(|entry| matches!(&entry.effect, HostEffect::Interaction(_))));
    });
}

fn approach_retry_interact_plan(cx: &CompileContext<'_>) -> Arc<dyn StepPlan> {
    compile_interact(
        test_args::<InteractArgs>(serde_json::json!({
            "target": {"loc": "spinningwheel"},
            "op": "Spin",
            "anchor": {"tile": [3167, 3308, 0], "source": "approach retry fixture"},
            "radius": 8
        })),
        cx,
    )
    .unwrap()
}

fn approach_retry_interact_snapshot(cx: &CompileContext<'_>) -> GameSnapshot {
    let (mut snapshot, mut target, _) = use_on_footprint_fixture(cx, tile(3164, 3308));
    target.id = resolve_loc(cx, "spinningwheel").unwrap();
    target.name = Some("Spinning wheel".into());
    target.actions = vec![Some("Spin".into())];
    snapshot.seed_locs(vec![target]);
    snapshot
}

fn approach_retry_buy_plan(cx: &CompileContext<'_>) -> Arc<dyn StepPlan> {
    s2::compile_buy(
        test_args::<s2::BuyArgs>(serde_json::json!({
            "shop": {
                "npc": "generalshopkeeper1",
                "anchor": {"tile": [3200, 3200, 0], "source": "approach retry fixture"}
            },
            "obj": "rope",
            "qty": 1
        })),
        cx,
    )
    .unwrap()
}

fn approach_retry_buy_snapshot(start: WorldTile) -> GameSnapshot {
    let anchor = tile(3200, 3200);
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let keeper = data.npc_by_config("generalshopkeeper1").unwrap();
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player_with_network(anchor, start));
    snapshot.seed_npcs(vec![api::snapshot::NpcView {
        index: 7,
        r#type: Some(usize::try_from(keeper.id).unwrap()),
        name: Some("Shopkeeper".into()),
        actions: vec![Some("Trade".into())],
        tile: anchor,
        distance: 2,
        animation: -1,
        animation_frame: 0,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: -1,
        health: 0,
        total_health: 0,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: false,
        level: 0,
        size: 1,
        network: anchor,
        x: anchor.x,
        z: anchor.z,
        yaw: 0,
    }]);
    snapshot
}

#[test]
fn buy_full_pack_refusal_closes_the_shop_and_blocks_without_another_purchase() {
    if !api::test_support::game_data_available() {
        return;
    }
    use api::snapshot::{ChatLineView, Family};
    use client::client::{Client, ClientConfig};
    use client::config::if_type::{ComponentType, IfType, IfTypeMut};
    use client::io::ServerProt;

    compile_context_test(|cx| {
        let plan = approach_retry_buy_plan(cx);
        let rope = cx.selected.item_by_alias("rope").unwrap().id;
        let coins = cx.selected.item_by_alias("coins").unwrap().id;
        let logs = cx.selected.item_by_alias("logs").unwrap().id;
        let mut snapshot = approach_retry_buy_snapshot(tile(3200, 3200));
        let inventory = (0..28)
            .map(|slot| {
                let mut item = def(if slot == 0 { coins } else { logs }, "Held supply");
                item.stackable = slot == 0;
                ItemView {
                    def: item,
                    container: ItemContainer::Inventory,
                    action_family: ItemActionFamily::Held,
                    slot,
                    count: if slot == 0 { 1000 } else { 1 },
                    actions: vec![],
                    component_id: 3823,
                }
            })
            .collect();
        snapshot.seed_inventory(inventory, 28);
        let mut client = Client::new(ClientConfig {
            host: "127.0.0.1".into(),
            port: 0,
            cache_dir: String::new(),
            members: true,
            lowmem: false,
        });
        let cache = Arc::get_mut(&mut client.cache).unwrap();
        cache
            .objs
            .resize(rope as usize + 1, client::config::ObjType::default());
        cache.objs[rope as usize] = client::config::ObjType {
            id: rope,
            name: "Rope".into(),
            ..Default::default()
        };
        for (id, root, kind) in [
            (3824, 3824, ComponentType::TYPE_LAYER),
            (3900, 3824, ComponentType::TYPE_INV),
            (3822, 3822, ComponentType::TYPE_LAYER),
            (3823, 3822, ComponentType::TYPE_INV),
        ] {
            client.set_iface(
                id,
                IfType {
                    id: i32::try_from(id).unwrap(),
                    layer_id: root,
                    r#type: kind,
                    iop: [
                        Some("Value".into()),
                        Some("Buy 1".into()),
                        Some("Buy 5".into()),
                        Some("Buy 10".into()),
                        None,
                    ],
                    ..Default::default()
                },
            );
        }
        client.set_iface_mut(
            3900,
            IfTypeMut {
                link_obj_type: Some(vec![rope + 1]),
                link_obj_number: Some(vec![10]),
                ..Default::default()
            },
        );
        client.ingame = true;
        client.scene_state = 2;
        client.main_modal_id = -1;
        client.side_modal_id = -1;
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |native| {
            with_step(native, |cx| plan.begin(cx))
        })
        .unwrap();
        for tick in 1..=6 {
            if tick == 2 {
                client.main_modal_id = 3824;
                client.side_modal_id = 3822;
                client.bump_gens(ServerProt::IF_OPENMAIN);
            } else if tick == 6 {
                client.apply_if_close();
                client.bump_gens(ServerProt::IF_CLOSE);
            }
            snapshot.rebuild_family(&client, Family::Shop);
            snapshot.rebuild_family(&client, Family::Modals);
            if tick >= 3 {
                snapshot.seed_chat_lines(vec![ChatLineView {
                    sequence: 1,
                    type_: 0,
                    username: None,
                    text: "You don't have enough inventory space.".into(),
                }]);
            }
            let result = with_tick(&snapshot, &mut ledger, tick, |native| {
                with_step(native, |cx| run.poll(cx))
            });
            let work = host_takes_queued_work(&mut ledger);
            if tick == 6 {
                assert!(matches!(
                    &result,
                    Poll::Ready(Err(ActionError::Blocked(reason)))
                        if reason.as_ref() == "shop purchase refused: not enough inventory space"
                ));
            } else {
                assert!(
                    result.is_pending(),
                    "purchase ended before the counted close"
                );
            }
            match tick {
                1 => assert!(matches!(work.as_slice(),
                    [(_, HostEffect::Interaction(InteractReq::Npc { action, .. }))]
                        if action == "Trade")),
                2 => assert!(matches!(
                    work.as_slice(),
                    [(
                        _,
                        HostEffect::Interaction(InteractReq::ShopButton { chunk: 1, .. })
                    )]
                )),
                5 => assert!(matches!(
                    work.as_slice(),
                    [(_, HostEffect::Interaction(InteractReq::CloseModal))]
                )),
                _ => assert!(work.is_empty(), "a refused purchase must not retry"),
            }
            for (authority, _) in work {
                host_accepts(&mut ledger, &authority, tick);
            }
        }
    });
}

fn latest_retry_walk_target(ledger: &Option<Box<ledger::Ledger>>) -> WorldTile {
    let entry = ledger
        .as_ref()
        .unwrap()
        .outbox
        .iter()
        .rev()
        .find(|entry| matches!(&entry.effect, HostEffect::Walk(_)))
        .unwrap();
    let HostEffect::Walk(request) = &entry.effect else {
        unreachable!();
    };
    request.target
}

#[test]
fn interact_retries_a_failed_approach_and_dispatches_after_arrival() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let plan = approach_retry_interact_plan(cx);
        let mut snapshot = approach_retry_interact_snapshot(cx);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |step| plan.begin(step).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        let (first_request, _) = latest_walk_request(&ledger);
        let target = latest_retry_walk_target(&ledger);

        assert_eq!(
            post_walk_receipt(
                &mut ledger,
                3,
                WalkEnd::NoPath,
                Some("first approach failed")
            ),
            first_request
        );
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert_eq!(walk_request_count(&ledger), 1);

        snapshot.seed_local_player(local_player(tile(3160, 3308)));
        assert!(with_tick(&snapshot, &mut ledger, 4, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        let (second_request, planned_after) = latest_walk_request(&ledger);
        assert_ne!(second_request, first_request);
        assert_eq!(planned_after, 4, "the new plan uses the observed tick");
        assert_eq!(latest_retry_walk_target(&ledger), target);

        let stand = tile(target.x + 3, target.z);
        snapshot.seed_local_player(local_player(stand));
        assert_eq!(
            post_walk_receipt(&mut ledger, 5, WalkEnd::Arrived, None),
            second_request
        );
        assert!(with_tick(&snapshot, &mut ledger, 5, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(matches!(
            emitted(&ledger),
            InteractReq::Loc { id: Some(id), action, .. }
                if *id == resolve_loc(cx, "spinningwheel").unwrap() && action == "Spin"
        ));
    });
}

#[test]
fn buy_retries_a_failed_approach_and_starts_at_the_shop() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let plan = approach_retry_buy_plan(cx);
        let anchor = tile(3200, 3200);
        let mut snapshot = approach_retry_buy_snapshot(tile(3191, 3200));
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |step| plan.begin(step).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        let (first_request, _) = latest_walk_request(&ledger);
        assert_eq!(latest_retry_walk_target(&ledger), anchor);

        assert_eq!(
            post_walk_receipt(
                &mut ledger,
                3,
                WalkEnd::NoPath,
                Some("first shop route failed")
            ),
            first_request
        );
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert_eq!(walk_request_count(&ledger), 1);

        snapshot.seed_local_player(local_player_with_network(anchor, tile(3192, 3200)));
        assert!(with_tick(&snapshot, &mut ledger, 4, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        let (second_request, planned_after) = latest_walk_request(&ledger);
        assert_ne!(second_request, first_request);
        assert_eq!(planned_after, 4, "the new plan uses the observed tick");
        assert_eq!(latest_retry_walk_target(&ledger), anchor);

        snapshot.seed_local_player(local_player(anchor));
        assert_eq!(
            post_walk_receipt(&mut ledger, 5, WalkEnd::Arrived, None),
            second_request
        );
        assert!(with_tick(&snapshot, &mut ledger, 5, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(matches!(
            emitted(&ledger),
            InteractReq::Npc { action, .. } if action == "Trade"
        ));
    });
}

#[test]
fn approach_retries_park_with_the_last_detail_after_three_attempts() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let scenarios = [
            (
                approach_retry_interact_plan(cx),
                approach_retry_interact_snapshot(cx),
                "interact",
            ),
            (
                approach_retry_buy_plan(cx),
                approach_retry_buy_snapshot(tile(3191, 3200)),
                "buy",
            ),
        ];
        for (plan, snapshot, family) in scenarios {
            let mut ledger = None;
            let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
                with_step(tick, |step| plan.begin(step).unwrap())
            });
            assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
                with_step(tick, |step| run.poll(step))
            })
            .is_pending());
            let mut active_request = latest_walk_request(&ledger).0;
            let mut requests = vec![active_request];

            for attempt in 1u8..=3 {
                let failure_tick = u64::from(attempt) * 2 + 1;
                let detail = format!("{family} route failure {attempt}");
                assert_eq!(
                    post_walk_receipt(&mut ledger, failure_tick, WalkEnd::NoPath, Some(&detail),),
                    active_request
                );
                let result = with_tick(&snapshot, &mut ledger, failure_tick, |tick| {
                    with_step(tick, |step| run.poll(step))
                });
                if attempt < 3 {
                    assert!(result.is_pending(), "attempt {attempt} must retry");
                    assert_eq!(latest_walk_request(&ledger).0, active_request);
                    assert!(with_tick(&snapshot, &mut ledger, failure_tick + 1, |tick| {
                        with_step(tick, |step| run.poll(step))
                    })
                    .is_pending());
                    let (retry_request, planned_after) = latest_walk_request(&ledger);
                    assert_ne!(retry_request, active_request);
                    assert_eq!(planned_after, failure_tick + 1);
                    active_request = retry_request;
                    requests.push(retry_request);
                } else {
                    assert!(
                        matches!(result, Poll::Ready(Err(ActionError::Blocked(reason))) if reason.as_ref() == detail),
                        "the exhausted {family} retry must preserve its last detail"
                    );
                }
            }
            assert_eq!(
                requests.len(),
                3,
                "{family} should use its complete retry budget"
            );
        }
    });
}

#[test]
fn approach_danger_refusals_park_without_a_retry() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let scenarios = [
            (
                approach_retry_interact_plan(cx),
                approach_retry_interact_snapshot(cx),
                "interact",
            ),
            (
                approach_retry_buy_plan(cx),
                approach_retry_buy_snapshot(tile(3191, 3200)),
                "buy",
            ),
        ];
        for (plan, snapshot, family) in scenarios {
            let mut ledger = None;
            let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
                with_step(tick, |step| plan.begin(step).unwrap())
            });
            assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
                with_step(tick, |step| run.poll(step))
            })
            .is_pending());
            let detail = format!("{family} route refused by danger policy");
            post_walk_receipt_with(
                &mut ledger,
                3,
                WalkEnd::NoPath,
                Some(&detail),
                Some(crate::native::WalkRefusal::Unsurvivable),
                None,
            );
            assert!(
                matches!(
                    with_tick(&snapshot, &mut ledger, 3, |tick| {
                        with_step(tick, |step| run.poll(step))
                    }),
                    Poll::Ready(Err(ActionError::Blocked(reason))) if reason.as_ref() == detail
                ),
                "the {family} danger refusal must remain terminal"
            );
            assert_eq!(walk_request_count(&ledger), 1);
        }
    });
}

fn anchored_interact_wall_fixture(
    cx: &CompileContext<'_>,
) -> (GameSnapshot, Arc<dyn StepPlan>, WorldTile) {
    let wall_tile = tile(3167, 3308);
    let network = tile(wall_tile.x + 3, wall_tile.z);
    let rendered = tile(wall_tile.x - 3, wall_tile.z);
    let (mut snapshot, mut wall, _) = use_on_footprint_fixture(cx, network);
    wall.id = resolve_loc(cx, "death_harold_door").unwrap();
    wall.actions = vec![Some("Open".into())];
    wall.layer = LocLayer::Wall;
    wall.shape = 0;
    wall.angle = 2;
    wall.distance = 3;
    snapshot.seed_local_player(local_player_with_network(rendered, network));
    snapshot.seed_locs(vec![wall]);
    let plan = compile_interact(
        test_args::<InteractArgs>(serde_json::json!({
            "target": {"loc": "death_harold_door"},
            "op": "Open",
            "anchor": {"tile": [3166, 3308, 0], "source": "network tile fixture"},
            "radius": 6
        })),
        cx,
    )
    .unwrap();
    (snapshot, plan, wall_tile)
}

#[test]
fn anchored_interact_wall_retries_typed_incomplete_route() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let (snapshot, plan, wall_tile) = anchored_interact_wall_fixture(cx);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |step| plan.begin(step).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        let first_request_id = ledger
            .as_ref()
            .unwrap()
            .outbox
            .last()
            .expect("the first walk request is queued")
            .request_id
            .get();

        post_user_input_walk_receipt(&mut ledger, 3);
        {
            let receipt = ledger.as_mut().unwrap().walk.as_mut().unwrap();
            receipt.end = WalkEnd::Refused;
            receipt.refusal = Some(crate::native::WalkRefusal::SearchIncomplete {
                nodes_settled: Some(524_288),
            });
            receipt.detail = Some(Arc::from(
                "search_result=BudgetExhausted nodes_settled=524288",
            ));
        }
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(with_tick(&snapshot, &mut ledger, 4, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(with_tick(&snapshot, &mut ledger, 5, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        assert!(matches!(
            ledger.as_ref().unwrap().outbox.last().map(|entry| &entry.effect),
            Some(HostEffect::Walk(request))
                if request.target == wall_tile && request.radius == 0
        ));
        let fallback_request_id = ledger
            .as_ref()
            .unwrap()
            .outbox
            .last()
            .expect("the fallback walk request is queued")
            .request_id
            .get();
        assert_ne!(
            fallback_request_id, first_request_id,
            "the incomplete first walk starts a new bounded fallback walk",
        );
        assert!(!ledger
            .as_ref()
            .unwrap()
            .outbox
            .iter()
            .any(|entry| matches!(&entry.effect, HostEffect::Interaction(_))));
    });
}

#[test]
fn incomplete_approach_refusals_require_a_wall_fallback_without_blocked_zones() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let (wall_snapshot, wall_plan, _) = anchored_interact_wall_fixture(cx);
        let blocked: Arc<[nav_planner::contract::ZoneKey]> =
            Arc::from([nav_planner::contract::ZoneKey::Zone(0)]);
        let scenarios = [
            (wall_plan, wall_snapshot, Some(blocked), "blocked wall"),
            (
                approach_retry_interact_plan(cx),
                approach_retry_interact_snapshot(cx),
                None,
                "no wall fallback",
            ),
        ];
        for (plan, snapshot, blocked, label) in scenarios {
            let mut ledger = None;
            let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
                with_step(tick, |step| plan.begin(step).unwrap())
            });
            assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
                with_step(tick, |step| run.poll(step))
            })
            .is_pending());
            let detail = format!("{label} incomplete route");
            post_walk_receipt_with(
                &mut ledger,
                3,
                WalkEnd::Refused,
                Some(&detail),
                Some(crate::native::WalkRefusal::SearchIncomplete {
                    nodes_settled: Some(524_288),
                }),
                blocked,
            );
            assert!(
                matches!(
                    with_tick(&snapshot, &mut ledger, 3, |tick| {
                        with_step(tick, |step| run.poll(step))
                    }),
                    Poll::Ready(Err(ActionError::Blocked(reason))) if reason.as_ref() == detail
                ),
                "{label} must not retry"
            );
            assert_eq!(walk_request_count(&ledger), 1, "{label}");
        }
    });
}

#[test]
fn incomplete_wall_approach_exhausts_three_attempts_with_the_last_detail() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let (snapshot, plan, wall_tile) = anchored_interact_wall_fixture(cx);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |step| plan.begin(step).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        let mut active_request = latest_walk_request(&ledger).0;
        // The ledger retires consumed requests; count each observed submission.
        let mut submitted_requests = 1;
        for attempt in 1u8..=3 {
            let failure_tick = u64::from(attempt) * 2 + 1;
            let detail = format!("incomplete wall route {attempt}");
            assert_eq!(
                post_walk_receipt_with(
                    &mut ledger,
                    failure_tick,
                    WalkEnd::Refused,
                    Some(&detail),
                    Some(crate::native::WalkRefusal::SearchIncomplete {
                        nodes_settled: Some(524_288),
                    }),
                    None,
                ),
                active_request
            );
            let result = with_tick(&snapshot, &mut ledger, failure_tick, |tick| {
                with_step(tick, |step| run.poll(step))
            });
            if attempt < 3 {
                assert!(result.is_pending());
                assert_eq!(latest_walk_request(&ledger).0, active_request);
                assert!(with_tick(&snapshot, &mut ledger, failure_tick, |tick| {
                    with_step(tick, |step| run.poll(step))
                })
                .is_pending());
                assert_eq!(latest_walk_request(&ledger).0, active_request);
                assert!(with_tick(&snapshot, &mut ledger, failure_tick + 1, |tick| {
                    with_step(tick, |step| run.poll(step))
                })
                .is_pending());
                let (next_request, planned_after) = latest_walk_request(&ledger);
                assert_ne!(next_request, active_request);
                assert_eq!(planned_after, failure_tick + 1);
                assert_eq!(latest_retry_walk_target(&ledger), wall_tile);
                active_request = next_request;
                submitted_requests += 1;
            } else {
                assert!(
                    matches!(result, Poll::Ready(Err(ActionError::Blocked(reason))) if reason.as_ref() == detail)
                );
            }
        }
        assert_eq!(submitted_requests, 3);
        assert_eq!(latest_walk_request(&ledger).0, active_request);
        assert!(!ledger
            .as_ref()
            .unwrap()
            .outbox
            .iter()
            .any(|entry| matches!(&entry.effect, HostEffect::Interaction(_))));
    });
}

#[test]
fn anchored_use_on_loc_starts_the_settle_window_after_its_initial_stand_approach() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let origin = tile(3167, 3308);
        let (mut snapshot, mut target, _) =
            use_on_footprint_fixture(cx, tile(origin.x - 7, origin.z));
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "grain", "target": {"loc": "hopper_lumbridge"},
                "anchor": {"tile": [3166, 3308, 0], "source": "unit fixture"},
                "radius": 3
            })),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(
                ledger.as_ref().and_then(|ledger| ledger.outbox.first()).map(|entry| &entry.effect),
                Some(HostEffect::Walk(request))
                    if request.target == origin && request.loc_id == Some(target.id)
            ),
            "a visible anchored loc is approached directly, not via the anchor radius"
        );
        assert!(
            with_tick(&snapshot, &mut ledger, 3, |tick| {
                tick.cx.active_now = Duration::from_secs(30);
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending(),
            "the initial stand approach must not spend the use-on settle window"
        );

        snapshot.seed_local_player(local_player(tile(origin.x + 3, origin.z)));
        target.distance = 3;
        snapshot.seed_locs(vec![target.clone()]);
        assert!(with_tick(&snapshot, &mut ledger, 4, |tick| {
            tick.cx.active_now = Duration::from_secs(31);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(
                emitted(&ledger),
                InteractReq::UseOn { x, z, target_item_id: Some(id), .. }
                    if (*x, *z, *id) == (origin.x, origin.z, target.id)
            ),
            "arrival after more than twenty seconds still dispatches the selected loc use"
        );
        assert!(
            matches!(
                with_tick(&snapshot, &mut ledger, 5, |tick| {
                    tick.cx.active_now = Duration::from_secs(52);
                    with_step(tick, |cx| run.poll(cx))
                }),
                Poll::Ready(Err(ActionError::Failed(message))) if message.as_ref() == "use_on timeout"
            ),
            "the actual use-on settle window remains bounded after arrival"
        );
    });
}

#[test]
fn anchored_use_on_retries_share_the_first_stand_arrival_settle_window() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let origin = tile(3167, 3308);
        let (mut snapshot, mut target, _) =
            use_on_footprint_fixture(cx, tile(origin.x - 7, origin.z));
        let plan = compile_use_on(
            test_args::<UseOnArgs>(serde_json::json!({
                "item": "grain", "target": {"loc": "hopper_lumbridge"},
                "anchor": {"tile": [3166, 3308, 0], "source": "unit fixture"},
                "radius": 3, "until": {"obj": "wool", "qty": 1},
                "settle_ms": 20_000
            })),
            cx,
        )
        .unwrap();
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            tick.cx.active_now = Duration::from_secs(30);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());

        snapshot.seed_local_player(local_player(tile(origin.x + 3, origin.z)));
        target.distance = 1;
        snapshot.seed_locs(vec![target.clone()]);
        post_user_input_walk_receipt(&mut ledger, 4);
        ledger.as_mut().unwrap().walk.as_mut().unwrap().end = WalkEnd::Arrived;
        assert!(with_tick(&snapshot, &mut ledger, 4, |tick| {
            tick.cx.active_now = Duration::from_secs(31);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(matches!(emitted(&ledger), InteractReq::UseOn { .. }));

        accept_last(&mut ledger, 5, true);
        assert!(with_tick(&snapshot, &mut ledger, 5, |tick| {
            tick.cx.active_now = Duration::from_secs(31);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());

        // Let the silent round expire from away from the stand so its retry
        // must walk back before issuing the next use_on.
        snapshot.seed_local_player(local_player(tile(origin.x + 5, origin.z)));
        target.distance = 5;
        snapshot.seed_locs(vec![target.clone()]);
        assert!(with_tick(&snapshot, &mut ledger, 6, |tick| {
            tick.cx.active_now = Duration::from_secs(39);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(matches!(
            ledger.as_ref().and_then(|ledger| ledger.outbox.last()).map(|entry| &entry.effect),
            Some(HostEffect::Walk(request))
                if request.target == origin && request.loc_id == Some(target.id)
        ));

        snapshot.seed_local_player(local_player(tile(origin.x + 3, origin.z)));
        target.distance = 1;
        snapshot.seed_locs(vec![target]);
        post_user_input_walk_receipt(&mut ledger, 7);
        ledger.as_mut().unwrap().walk.as_mut().unwrap().end = WalkEnd::Arrived;
        assert!(with_tick(&snapshot, &mut ledger, 7, |tick| {
            tick.cx.active_now = Duration::from_secs(45);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(matches!(emitted(&ledger), InteractReq::UseOn { .. }));

        accept_last(&mut ledger, 8, true);
        assert!(with_tick(&snapshot, &mut ledger, 8, |tick| {
            tick.cx.active_now = Duration::from_secs(46);
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(
                with_tick(&snapshot, &mut ledger, 9, |tick| {
                    tick.cx.active_now = Duration::from_secs(51);
                    with_step(tick, |cx| run.poll(cx))
                }),
                Poll::Ready(Err(ActionError::Failed(message)))
                    if message.as_ref() == "use_on timeout"
            ),
            "repeated anchored attempts must not extend the settle deadline past the first stand arrival"
        );
    });
}

/// "This specific loc" is an explicit `target.tile` (the cog ladder's
/// contract): same-id locs nearer the player never replace it, before or
/// after the stand approach. Without a tile the target is fungible.
#[test]
fn exact_target_tile_interact_loc_ignores_nearer_same_id_decoys() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let origin = tile(3167, 3308);
        let (mut snapshot, target, _) = use_on_footprint_fixture(cx, tile(3163, 3308));
        let mut decoy = target.clone();
        decoy.tile.x = 3162;
        decoy.distance = 1;
        snapshot.seed_locs(vec![decoy.clone(), target.clone()]);
        let plan = InteractPlan {
            kind: reach::ReachKind::Loc {
                id: Some(target.id),
                name: None,
            },
            op: Arc::from("Use"),
            modal_root: None,
            tile: Some(tile(3166, 3308)),
            radius: 3,
            wait_if_missing: false,
            settle_ms: None,
            ambiguous: false,
            default_dialogue: false,
            dialogue_options: None,
            until: None,
            target_tile: Some(origin),
            reachable_only: false,
            approach: Default::default(),
            wait_until: None,
        };
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(
                ledger.as_ref().unwrap().outbox.first().map(|entry| &entry.effect),
                Some(HostEffect::Walk(request))
                    if request.target == origin && request.loc_id == Some(target.id)
            ),
            "a same-id loc near the player must not bypass the exact loc and its stand"
        );
        snapshot.seed_local_player(local_player(tile(3170, 3308)));
        decoy.tile.x = 3171;
        snapshot.seed_locs(vec![decoy, target]);
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(matches!(
            emitted(&ledger),
            InteractReq::Loc {
                x: 3167,
                z: 3308,
                ..
            }
        ));
    });
}

#[test]
fn members_world_predicate_reads_the_bound_profile_fact_not_the_account_flag() {
    if !api::test_support::game_data_available() {
        return;
    }
    let fact = PredicateDocument::Fact {
        kind: "members_world".into(),
        version: 1,
        args: serde_json::json!({}),
    };
    compile_context_test(|cx| {
        let plain = compile_predicate(&fact, cx).unwrap();
        let negated =
            compile_predicate(&PredicateDocument::Not(Box::new(fact.clone())), cx).unwrap();
        // The account flag the server sent at login is true in every case:
        // a members account on a free-to-play world must still read False.
        let mut snapshot = ready();
        snapshot.seed_world(api::snapshot::WorldStateView {
            map_base_x: 3200,
            map_base_z: 3200,
            members: true,
            ..Default::default()
        });
        for (world, expected) in [
            (Truth::True, Truth::True),
            (Truth::False, Truth::False),
            (Truth::Unknown, Truth::Unknown),
        ] {
            with_tick_world(&snapshot, world, &mut None, 1, |t| {
                let context = PredicateContext {
                    cx: &t.cx,
                    pairs: t.pairs,
                    quests: cx.quests,
                    progress: &[],
                    required_after: t.cx.evidence(),
                    chat_since: 0,
                    outcome: None,
                };
                assert_eq!(plain.evaluate(&context), expected, "{world:?}");
                assert_eq!(negated.evaluate(&context), !expected, "not {world:?}");
            });
        }
        // A view with no host fact attached (no bound profile) is Unknown.
        with_tick(&snapshot, &mut None, 1, |t| {
            let context = PredicateContext {
                cx: &t.cx,
                pairs: t.pairs,
                quests: cx.quests,
                progress: &[],
                required_after: t.cx.evidence(),
                chat_since: 0,
                outcome: None,
            };
            assert_eq!(plain.evaluate(&context), Truth::Unknown);
        });
    });
}

#[test]
fn members_world_rejects_arguments() {
    if !api::test_support::game_data_available() {
        return;
    }
    let document = PredicateDocument::Fact {
        kind: "members_world".into(),
        version: 1,
        args: serde_json::json!({"members": true}),
    };
    compile_context_test(|cx| {
        assert_eq!(
            compile_predicate(&document, cx)
                .err()
                .unwrap()
                .code
                .as_ref(),
            "invalid-args"
        );
    });
}

// Exercise the compiled fixture through its host action boundary.
#[test]
fn unattackable_fixture_walk_preserves_the_content_target_and_radius() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = api::quest_facts::QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let document: crate::quester::path::PathDocument = serde_json::from_slice(include_bytes!(
        "../../../paths/289/fixtures/combat_unattackable.json"
    ))
    .unwrap();
    let path = compile_with_tree_crossing(&document, &data, &quests).unwrap();
    let step = &path.sequences[0].steps[0];
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(tile(3110, 3346)));
    let mut ledger = None;
    let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
        with_step(tick, |cx| {
            crate::quester::compile::StepPlan::begin(step.plan.as_ref(), cx).unwrap()
        })
    });

    assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
        with_step(tick, |cx| {
            crate::quester::compile::StepRun::poll(run.as_mut(), cx)
        })
    })
    .is_pending());
    let HostEffect::Walk(request) = &ledger.as_ref().unwrap().outbox[0].effect else {
        panic!("M4's pre-combat step must submit a walk");
    };
    assert_eq!(request.target, tile(3108, 3346));
    assert_eq!(request.radius, 1);
}

#[test]
fn unseen_anchored_loc_prewalk_uses_area_arrival() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let anchor = tile(2642, 3441);
        let plan = compile_interact(
            test_args::<InteractArgs>(serde_json::json!({
                "target": {"loc": "fishinggateclosedr"},
                "op": "Open",
                "anchor": {
                    "tile": [2642, 3441, 0],
                    "source": "content/maps/m41_53.jm2:5083"
                },
                "radius": 4
            })),
            cx,
        )
        .unwrap();
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(tile(2820, 3487)));
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |step| plan.begin(step).unwrap())
        });

        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        let HostEffect::Walk(request) = &ledger.as_ref().unwrap().outbox[0].effect else {
            panic!("the unseen loc needs an anchor prewalk");
        };
        assert_eq!(request.target, anchor);
        assert_eq!(request.radius, 4);
        assert_eq!(request.loc_id, None);
        assert_eq!(
            request.arrival,
            nav_planner::contract::ArrivalKind::Area,
            "the prewalk must reach any standable tile in the loc's anchor area"
        );
    });
}

#[test]
fn unseen_anchored_npc_prewalk_keeps_reach_arrival() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let anchor = tile(3209, 3215);
        let plan = compile_interact(
            test_args::<InteractArgs>(serde_json::json!({
                "target": {"npc": "cook"},
                "op": "Talk-to",
                "anchor": {
                    "tile": [3209, 3215, 0],
                    "source": "Existing bundled Cook's Assistant anchor; U2 NPC prewalk regression"
                },
                "radius": 4
            })),
            cx,
        )
        .unwrap();
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(tile(2820, 3487)));
        snapshot.seed_npcs(Vec::new());
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |step| plan.begin(step).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |step| run.poll(step))
        })
        .is_pending());
        let HostEffect::Walk(request) = &ledger.as_ref().unwrap().outbox[0].effect else {
            panic!("the unseen NPC needs an anchor prewalk");
        };
        assert_eq!(request.target, anchor);
        assert_eq!(request.radius, 4);
        assert_eq!(request.loc_id, None);
        assert_eq!(request.arrival, nav_planner::contract::ArrivalKind::Reach);
    });
}

/// Tenzing's door (`death_sherpa_door`, shape 0 angle 2): a straight wall on
/// the east edge of its own tile. The anchored pre-walk goes to the doorstep
/// east of it at radius 0, not to the door tile across the wall, then opens
/// the door from there.
#[test]
fn anchored_interact_wall_door_on_the_east_edge_walks_to_the_doorstep() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|_| {
        let door_tile = tile(2822, 3555);
        let doorstep = tile(2823, 3555);
        let mut door = loc(3745, "Door", "Open");
        door.tile = door_tile;
        door.layer = LocLayer::Wall;
        door.shape = 0;
        door.angle = 2;
        door.distance = 8;
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player_with_network(
            tile(2820, 3555),
            tile(2830, 3555),
        ));
        snapshot.seed_locs(vec![door.clone()]);
        let plan = InteractPlan {
            kind: reach::ReachKind::Loc {
                id: Some(door.id),
                name: None,
            },
            op: Arc::from("Open"),
            modal_root: None,
            tile: Some(door_tile),
            radius: 2,
            wait_if_missing: false,
            settle_ms: None,
            ambiguous: false,
            default_dialogue: false,
            dialogue_options: None,
            until: None,
            target_tile: None,
            reachable_only: false,
            approach: Default::default(),
            wait_until: None,
        };
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| plan.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(
                ledger.as_ref().unwrap().outbox.first().map(|entry| &entry.effect),
                Some(HostEffect::Walk(request))
                    if request.target == doorstep && request.radius == 0
                        && request.loc_id.is_none()
            ),
            "a straight-wall door is approached on its facing side, not its own tile"
        );

        snapshot.seed_local_player(local_player(doorstep));
        door.distance = 1;
        snapshot.seed_locs(vec![door]);
        assert!(with_tick(&snapshot, &mut ledger, 3, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(matches!(
            emitted(&ledger),
            InteractReq::Loc { x: 2822, z: 3555, action, .. }
                if action.eq_ignore_ascii_case("open")
        ));
    });
}

/// The Priest in Peril crypt gate (`pip_underground_door1`, shape 0 angle 3,
/// the south edge of 3405,9895) is crossed both ways. Returning from the
/// monuments (south) walks to the facing tile 3405,9894; entering from the
/// north keeps the gate tile, which is on the player's side.
#[test]
fn anchored_interact_wall_gate_approaches_from_the_players_side() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|_| {
        let gate_tile = WorldTile {
            x: 3405,
            z: 9895,
            level: 0,
        };
        for (from, target, radius) in [
            (tile(3428, 9891), tile(3405, 9894), 0),
            (tile(3405, 9899), gate_tile, 0),
            (tile(3403, 9895), gate_tile, 0),
        ] {
            let mut gate = loc(3444, "Gate", "Open");
            gate.tile = gate_tile;
            gate.layer = LocLayer::Wall;
            gate.shape = 0;
            gate.angle = 3;
            gate.distance = 4;
            let mut snapshot = ready();
            snapshot.seed_local_player(local_player(from));
            snapshot.seed_locs(vec![gate.clone()]);
            let plan = InteractPlan {
                kind: reach::ReachKind::Loc {
                    id: Some(gate.id),
                    name: None,
                },
                op: Arc::from("Open"),
                modal_root: None,
                tile: Some(gate_tile),
                radius: 2,
                wait_if_missing: false,
                settle_ms: None,
                ambiguous: false,
                default_dialogue: false,
                dialogue_options: None,
                until: None,
                target_tile: None,
                reachable_only: false,
                approach: Default::default(),
                wait_until: None,
            };
            let mut ledger = None;
            let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
                with_step(tick, |cx| plan.begin(cx).unwrap())
            });
            assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
            assert!(
                matches!(
                    ledger.as_ref().unwrap().outbox.first().map(|entry| &entry.effect),
                    Some(HostEffect::Walk(request))
                        if request.target == target && request.radius == radius
                            && request.loc_id.is_none()
                ),
                "from {from:?} the gate is approached at {target:?} r{radius}"
            );
        }
    });
}

/// DIAG-STEP-LATENCY regression 3, Priest in Peril's temple door
/// (`priestperiltempledoorl`, shape 0 angle 2: the east edge of 3408,3489).
/// `crypt-exit-temple-door` leaves from inside (anchor 3409,3489) with the
/// player at 3415,3488. The pre-walk must stop at the inside facing tile:
/// walking to the door tile made nav's door transport cross out, the
/// authored Open from the door tile sent the player back in, and the acquire
/// settle timed out. From there exactly one Open is sent. `cell-enter-temple`
/// (anchor 3407,3489, outside) keeps the door tile, which is outside.
#[test]
fn temple_door_exit_prewalks_to_the_inside_stand_and_opens_once() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|_| {
        let door_tile = tile(3408, 3489);
        let inside = tile(3409, 3489);
        let mut door = loc(3489, "Large door", "Open");
        door.tile = door_tile;
        door.layer = LocLayer::Wall;
        door.shape = 0;
        door.angle = 2;
        door.distance = 7;
        let door_id = door.id;
        let plan = |anchor: WorldTile, radius| InteractPlan {
            kind: reach::ReachKind::Loc {
                id: Some(door_id),
                name: None,
            },
            op: Arc::from("Open"),
            modal_root: None,
            tile: Some(anchor),
            radius,
            wait_if_missing: false,
            settle_ms: None,
            ambiguous: false,
            default_dialogue: false,
            dialogue_options: None,
            until: None,
            target_tile: None,
            reachable_only: false,
            approach: Default::default(),
            wait_until: None,
        };
        let opens = |ledger: &Option<Box<ledger::Ledger>>| {
            ledger
                .as_ref()
                .unwrap()
                .outbox
                .iter()
                .filter(|entry| {
                    matches!(
                        &entry.effect,
                        HostEffect::Interaction(InteractReq::Loc { action, .. })
                            if action.eq_ignore_ascii_case("open")
                    )
                })
                .count()
        };

        let exit = plan(inside, 1);
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(tile(3415, 3488)));
        snapshot.seed_locs(vec![door.clone()]);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| exit.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(
                ledger.as_ref().unwrap().outbox.first().map(|entry| &entry.effect),
                Some(HostEffect::Walk(request))
                    if request.target == inside && request.radius == 0
                        && request.loc_id.is_none()
            ),
            "the exit pre-walk stops inside instead of routing through the door"
        );
        snapshot.seed_local_player(local_player(inside));
        door.distance = 1;
        snapshot.seed_locs(vec![door.clone()]);
        for tick in 3..6 {
            assert!(with_tick(&snapshot, &mut ledger, tick, |tick| {
                with_step(tick, |cx| run.poll(cx))
            })
            .is_pending());
        }
        assert_eq!(opens(&ledger), 1, "one authored Open from the inside stand");
        assert!(matches!(
            emitted(&ledger),
            InteractReq::Loc {
                x: 3408,
                z: 3489,
                ..
            }
        ));

        let enter = plan(tile(3407, 3489), 2);
        let mut snapshot = ready();
        snapshot.seed_local_player(local_player(tile(3400, 3490)));
        door.distance = 8;
        snapshot.seed_locs(vec![door]);
        let mut ledger = None;
        let mut run = with_tick(&snapshot, &mut ledger, 1, |tick| {
            with_step(tick, |cx| enter.begin(cx).unwrap())
        });
        assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
            with_step(tick, |cx| run.poll(cx))
        })
        .is_pending());
        assert!(
            matches!(
                ledger.as_ref().unwrap().outbox.first().map(|entry| &entry.effect),
                Some(HostEffect::Walk(request))
                    if request.target == door_tile && request.radius == 0
                        && request.loc_id.is_none()
            ),
            "the outside entry stands on the door tile, the one tile of the straight wall the engine operates from across the wall"
        );
    });
}

/// The side is the half-plane across the wall edge for each angle: strictly
/// on the facing side walks to the facing tile at r0; the loc's own side and
/// the wall line of a straight wall walk onto the wall tile at r0, the engine's
/// other operating tile (`ReachStrategy.reachWall`), because a tile beside it on
/// that side is refused. Diagonal and corner walls (shapes 1-3, 9) keep the loc
/// tile at r1. A footprint loc keeps its own arrival rule.
#[test]
fn loc_walk_request_picks_the_wall_side_by_half_plane_for_every_angle() {
    let origin = tile(10, 10);
    let wall = |shape: i32, angle: i32| {
        let mut wall = loc(1530, "Door", "Open");
        wall.tile = origin;
        wall.layer = LocLayer::Wall;
        wall.shape = shape;
        wall.angle = angle;
        wall
    };
    let stamp = EvidenceStamp {
        run: RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        tick: 1,
        sequence: 1,
    };
    let walk = |wall: &LocView, here: Option<WorldTile>| {
        let request = crate::reach_rules::loc_walk_request(wall, here, stamp);
        (request.target, request.radius, request.loc_id)
    };
    let fallback_tile = |wall: &LocView, here: Option<WorldTile>| {
        let request = crate::reach_rules::loc_walk_request(wall, here, stamp);
        crate::reach_rules::loc_wall_fallback_tile(wall, &request)
    };
    // angle, facing tile, far facing-side tile, far loc-side tile, wall-line tile
    for (angle, facing, far_facing, far_own, along) in [
        (0, tile(9, 10), tile(4, 13), tile(16, 7), tile(10, 15)),
        (1, tile(10, 11), tile(7, 16), tile(13, 4), tile(15, 10)),
        (2, tile(11, 10), tile(16, 7), tile(4, 13), tile(10, 5)),
        (3, tile(10, 9), tile(13, 4), tile(7, 16), tile(5, 10)),
    ] {
        let door = wall(0, angle);
        for here in [Some(facing), Some(far_facing), None] {
            assert_eq!(
                walk(&door, here),
                (facing, 0, None),
                "angle {angle} from {here:?}"
            );
            assert_eq!(
                fallback_tile(&door, here),
                Some(origin),
                "angle {angle} from {here:?} can retry from the wall tile"
            );
        }
        for here in [far_own, along, origin] {
            assert_eq!(
                walk(&door, Some(here)),
                (origin, 0, None),
                "angle {angle} from {here:?}"
            );
            assert_eq!(
                fallback_tile(&door, Some(here)),
                None,
                "angle {angle} from {here:?} is not a facing-side request"
            );
        }
    }
    for shape in [1, 2, 3, 9] {
        assert_eq!(
            walk(&wall(shape, 2), Some(tile(16, 10))),
            (origin, 1, None),
            "shape {shape} has no single facing side"
        );
        let non_straight = wall(shape, 2);
        assert_eq!(
            fallback_tile(&non_straight, Some(tile(16, 10))),
            None,
            "shape {shape} has no facing-side fallback"
        );
    }
    let mut footprint = wall(10, 0);
    footprint.layer = LocLayer::Ground;
    footprint.width = 2;
    footprint.length = 2;
    footprint.footprint_width = 2;
    footprint.footprint_length = 2;
    assert_eq!(
        walk(&footprint, Some(tile(16, 10))),
        (origin, 1, Some(footprint.id))
    );
    assert_eq!(
        fallback_tile(&footprint, Some(tile(16, 10))),
        None,
        "footprints do not use the wall fallback"
    );
}

#[test]
fn loc_wall_fallback_accepts_typed_incomplete_search_not_text() {
    assert!(crate::reach_rules::loc_wall_route_failed(
        &mapped_walk_receipt(WalkEnd::NoPath, None,)
    ));
    assert!(crate::reach_rules::loc_wall_route_failed(
        &mapped_walk_receipt(
            WalkEnd::NoPath,
            Some(Arc::from("a changed host diagnostic")),
        )
    ));

    let detail = Arc::from("search_result=BudgetExhausted nodes_settled=unavailable");
    let mut incomplete = mapped_walk_receipt(WalkEnd::Refused, Some(Arc::clone(&detail)));
    incomplete.refusal = Some(crate::native::WalkRefusal::SearchIncomplete {
        nodes_settled: None,
    });
    assert!(crate::reach_rules::loc_wall_route_failed(&incomplete));
    assert!(
        !crate::reach_rules::loc_wall_route_failed(&mapped_walk_receipt(
            WalkEnd::Refused,
            Some(detail),
        )),
        "diagnostic text alone cannot trigger the bounded wall retry",
    );

    for end in [
        WalkEnd::RouteEnded,
        WalkEnd::Blocked,
        WalkEnd::Failed,
        WalkEnd::Arrived,
    ] {
        assert!(!crate::reach_rules::loc_wall_route_failed(
            &mapped_walk_receipt(end, Some(Arc::from("native walk route failed: no path")),)
        ));
    }
}

/// Runs one acquisition the way the runner does (begin, then poll on the
/// same tick) inside the slot's own frame context, so the slot's per-tick
/// observation applies.
struct AcquisitionScript {
    plan: Arc<dyn StepPlan>,
    run: Option<Box<dyn StepRun>>,
}

impl crate::native::Script for AcquisitionScript {
    fn tick(
        &mut self,
        t: &mut NativeTick<'_>,
    ) -> Result<crate::native::ScriptFlow, crate::native::ScriptFailure> {
        with_step(t, |cx| {
            let run = match self.run.as_mut() {
                Some(run) => run,
                None => self.run.insert(self.plan.begin(cx).unwrap()),
            };
            assert!(run.poll(cx).is_pending(), "the acquisition stays open");
        });
        Ok(crate::native::ScriptFlow::Continue)
    }
}

fn test_script_slot(script: Box<dyn crate::native::Script>) -> crate::slot::SlotScript {
    let mut slot = crate::slot::SlotScript::new();
    slot.bind_incarnation(91);
    slot.start_test_script(
        script,
        Some(api::game_data::for_revision(ClientRevision::R289).unwrap()),
    )
    .unwrap();
    slot
}

/// The shipped Cook `acquire:flour` recipe from `walk-mill-base` on.
fn mill_descent_slot() -> crate::slot::SlotScript {
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = api::quest_facts::QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let document = crate::quester::compile::decode_cook().unwrap();
    let path =
        crate::quester::compile::compile_uncached_for_test(&document, &data, &quests).unwrap();
    let recipe = &path.provisioning.recipes["acquire:flour"];
    let from = recipe
        .steps
        .iter()
        .position(|step| step.id.0.as_ref() == "walk-mill-base")
        .unwrap();
    assert_eq!(recipe.steps[from + 1].id.0.as_ref(), "empty-bin");
    test_script_slot(Box::new(AcquisitionScript {
        plan: Arc::new(AcquirePlan {
            recipe: Arc::from("acquire:flour"),
            steps: Arc::from(&recipe.steps[from..from + 2]),
            ..AcquirePlan::default()
        }),
        run: None,
    }))
}

/// A frame with the player at `here` and the flour bin showing loc `bin`
/// (1781 `millbase`, 1782 `millbase_flour`; `all.loc` 10033-10047).
fn mill_frame(here: WorldTile, bin: i32) -> GameSnapshot {
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(here));
    snapshot.seed_locs(vec![LocView {
        tile: WorldTile {
            x: 3166,
            z: 3307,
            level: 0,
        },
        distance: 1,
        width: 2,
        length: 2,
        footprint_width: 2,
        footprint_length: 2,
        ..loc(bin, "Flour bin", "Empty")
    }]);
    snapshot
}

fn slot_tick(slot: &mut crate::slot::SlotScript, snapshot: &GameSnapshot, tick: u64) {
    slot.on_game_tick(&mut crate::ScriptCtx {
        driver: &mut crate::ctx::test_support::NullDriver::default(),
        tick,
        here: None,
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: Some(snapshot),
        obj_names: None,
        compiled: crate::CompiledTick::default(),
    });
}

/// The walk the slot queued this tick, as the host takes it.
fn take_slot_walk(slot: &mut crate::slot::SlotScript) -> crate::native::HostAuthority {
    let action = slot.take_native_action().expect("the walk is queued");
    assert!(matches!(action.effect, HostEffect::Walk(_)));
    assert!(slot.take_native_action().is_none());
    action.authority()
}

/// Answer the walk as the host does when the player arrives.
fn arrive_slot_walk(
    slot: &mut crate::slot::SlotScript,
    authority: &crate::native::HostAuthority,
    tick: u64,
) {
    slot.complete_native_walk(
        authority,
        crate::native::WalkReceipt {
            goal: None,
            request_id: authority.request_id().get(),
            evidence: EvidenceStamp {
                run: authority.run(),
                tick,
                sequence: tick,
            },
            end: WalkEnd::Arrived,
            blocked: None,
            detail: None,
            refusal: None,
            assessment: None,
            escape: None,
            prereq_allow: None,
        },
    );
}

/// The native receipt can arrive before the next owner tick retires inactive
/// routes. It must free the armed release slot immediately.
#[cfg(feature = "test-hooks")]
#[test]
fn native_walk_receipt_frees_its_seat_release_before_next_tick() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = mill_descent_slot();
    let ladder = WorldTile {
        x: 3165,
        z: 3307,
        level: 1,
    };
    slot_tick(&mut slot, &mill_frame(ladder, 1781), 10);
    let walk = take_slot_walk(&mut slot);
    assert_eq!(slot.seat_probe().unwrap().reserved_releases, 1);
    arrive_slot_walk(&mut slot, &walk, 11);
    assert_eq!(
        slot.seat_probe().unwrap().reserved_releases,
        0,
        "native receipt frees the seat slot without another owner tick"
    );
    slot.stop();
}

/// A native receipt that arrives during a guardian hold keeps its release
/// slot reserved until the hold ends, then frees it on resume.
#[cfg(feature = "test-hooks")]
#[test]
fn native_walk_receipt_during_guardian_hold_frees_its_slot_after_resume() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = mill_descent_slot();
    let ladder = WorldTile {
        x: 3165,
        z: 3307,
        level: 1,
    };
    slot_tick(&mut slot, &mill_frame(ladder, 1781), 10);
    let walk = take_slot_walk(&mut slot);
    assert_eq!(slot.seat_probe().unwrap().reserved_releases, 1);
    slot.seat_guardian_hold(true);
    arrive_slot_walk(&mut slot, &walk, 11);
    assert_eq!(
        slot.seat_probe().unwrap().reserved_releases,
        1,
        "the guardian hold defers the native walk terminal"
    );
    slot.seat_guardian_hold(false);
    assert_eq!(
        slot.seat_probe().unwrap().reserved_releases,
        0,
        "resume applies the deferred native walk terminal"
    );
    slot.stop();
}

/// The loc ids of every loc op the slot queued this tick.
fn slot_loc_ops(slot: &mut crate::slot::SlotScript) -> Vec<Option<i32>> {
    std::iter::from_fn(|| slot.take_native_action())
        .filter_map(|action| match action.effect {
            HostEffect::Interaction(InteractReq::Loc { id, .. }) => Some(id),
            _ => None,
        })
        .collect()
}

/// Cook live replays (REVIEW-TICK-FIX-ACTIONS F1): `walk-mill-base` arrives
/// down the ladder and the same-tick handoff emptied loc 1781, the bin as
/// the client still showed it, although the hopper had already changed it to
/// 1782 (`windmills.rs2:117-124`); the server rejects the absent id
/// (`OpLocHandler.ts:30-35`) and the retry came 28 ticks later. The new
/// level's loc changes follow the PLAYER_INFO that moved the player, so the
/// bin is chosen on the next tick, from its current id.
#[test]
fn level_change_arrival_hands_over_to_the_bin_on_the_next_tick() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = mill_descent_slot();
    let ladder = WorldTile {
        x: 3165,
        z: 3307,
        level: 1,
    };
    slot_tick(&mut slot, &mill_frame(ladder, 1781), 10);
    let walk = take_slot_walk(&mut slot);
    arrive_slot_walk(&mut slot, &walk, 11);
    let below = WorldTile { level: 0, ..ladder };
    slot_tick(&mut slot, &mill_frame(below, 1781), 11);
    assert_eq!(
        slot_loc_ops(&mut slot),
        Vec::<Option<i32>>::new(),
        "the arrival tick's frame can still show the old bin"
    );
    slot_tick(&mut slot, &mill_frame(below, 1782), 12);
    assert_eq!(slot_loc_ops(&mut slot), vec![Some(1782)]);
}

/// The guard is the scene entry, not every arrival: a walk on one level
/// still hands over on its arrival tick.
#[test]
fn same_level_arrival_hands_over_to_the_bin_on_its_arrival_tick() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = mill_descent_slot();
    slot_tick(&mut slot, &mill_frame(tile(3173, 3306), 1782), 10);
    let walk = take_slot_walk(&mut slot);
    for (tick, x) in [(11, 3171), (12, 3169)] {
        slot_tick(&mut slot, &mill_frame(tile(x, 3306), 1782), tick);
        assert_eq!(slot_loc_ops(&mut slot), Vec::<Option<i32>>::new());
    }
    arrive_slot_walk(&mut slot, &walk, 13);
    slot_tick(&mut slot, &mill_frame(tile(3167, 3306), 1782), 13);
    assert_eq!(slot_loc_ops(&mut slot), vec![Some(1782)]);
}

/// Begins one walk to the bin's tile and reports the tick its arrival is
/// read, as any owner (a step, an interact's approach, a reach's door
/// recovery) reads it before its next click.
struct WalkArrivalScript {
    began: bool,
    walk: Option<ActionHandle<Walk>>,
    arrived: std::sync::mpsc::Sender<u64>,
}

impl crate::native::Script for WalkArrivalScript {
    fn tick(
        &mut self,
        t: &mut NativeTick<'_>,
    ) -> Result<crate::native::ScriptFlow, crate::native::ScriptFailure> {
        if !self.began {
            self.began = true;
            let request = reach::walk_request(tile(3166, 3306), 2, None, t.cx.evidence());
            self.walk = Some(t.actions.begin::<Walk>(request, &mut t.cx).unwrap());
        } else if let Some(walk) = &self.walk {
            if let Poll::Ready(receipt) = t.actions.poll(walk, &mut t.cx) {
                assert_eq!(receipt.unwrap().end, WalkEnd::Arrived);
                self.arrived.send(t.cx.evidence().tick).unwrap();
                self.walk = None;
            }
        }
        Ok(crate::native::ScriptFlow::Continue)
    }
}

/// Inside one step the same holds: a walk that arrives down the ladder is
/// read on the next tick, so whatever the owner clicks next is chosen from
/// current locs. A walk on one level is read on its arrival tick.
#[test]
fn walk_arrival_in_a_new_scene_is_read_on_the_next_tick() {
    if !api::test_support::game_data_available() {
        return;
    }
    let ladder = WorldTile {
        x: 3165,
        z: 3307,
        level: 1,
    };
    let below = WorldTile { level: 0, ..ladder };
    for (from, read_at) in [(ladder, 12), (tile(3173, 3306), 11)] {
        let (arrived, reads) = std::sync::mpsc::channel();
        let mut slot = test_script_slot(Box::new(WalkArrivalScript {
            began: false,
            walk: None,
            arrived,
        }));
        slot_tick(&mut slot, &mill_frame(from, 1781), 10);
        let walk = take_slot_walk(&mut slot);
        arrive_slot_walk(&mut slot, &walk, 11);
        slot_tick(&mut slot, &mill_frame(below, 1781), 11);
        slot_tick(&mut slot, &mill_frame(below, 1782), 12);
        assert_eq!(
            reads.try_iter().collect::<Vec<_>>(),
            vec![read_at],
            "walk from {from:?}"
        );
    }
}

#[path = "timed_ground_tests.rs"]
mod timed_ground_tests;

#[path = "hold_resume_tests.rs"]
mod hold_resume_tests;
