use super::*;

use crate::native::{
    ledger, HostAuthority, HostEffect, NativeOutput, NativeTick, RetainedMemory, ScriptStatus,
    WalkEnd,
};

use api::obj_names::ItemDefView;

use api::quest_progress::EvidenceStamp;

use api::selected::{ClientRevision, RunKey, Truth};

use api::snapshot::{GameSnapshot, LocLayer, LocView, SnapshotView};

use std::time::Instant;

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

pub(crate) fn scene_reach(snapshot: &GameSnapshot) -> api::query::ReachQueryView {
    let scene = snapshot.scene();
    let here = snapshot.local_player().map(|player| player.player.network);
    let flood = api::query::SceneQuery::new(scene, here).flood_reach();
    api::query::pack_reach_query(scene, flood.as_ref())
}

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
