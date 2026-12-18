use super::super::{route_inspect, ScriptWalkArm};
use super::*;
use api::host_log;
use api::hostlog::{Category, Level};
use api::snapshot::{GameSnapshot, WorldTile};
use client_adapter::config::Cache;
use nav_planner::router::FindOptions;
use nav_planner::zones::ZoneExempt;
use std::sync::Arc;

/// The held-item request a `Held` dispatch names: the item's name and action,
/// the slot it names and the id it must match exactly.
pub(super) struct HeldArgs<'a> {
    pub(super) name: &'a str,
    pub(super) action: &'a str,
    pub(super) slot: Option<i32>,
    pub(super) target_item_id: Option<i32>,
}

/// One inventory-button click: the row's id, slot and component, the operation
/// and the bank generation it was posted under.
pub(super) struct InvButtonArgs {
    pub(super) id: i32,
    pub(super) slot: i32,
    pub(super) component: i32,
    pub(super) operation: i32,
    pub(super) bank_generation: u64,
}

/// One puzzle move: the board row's id, slot and component and the puzzle
/// session generation it was posted under.
pub(super) struct PuzzleMoveArgs {
    pub(super) id: i32,
    pub(super) slot: i32,
    pub(super) component: i32,
    pub(super) generation: u64,
}

/// The options and danger decision of a walk or route inspection: its
/// teleport, wilderness, bank-fetch and danger-zone flags and its named
/// `crossZones`. The danger-zone flag is the wire's blanket request (a
/// non-empty `opts.zones`); the decision it reaches is the same
/// [`DangerLevel::decide`](crate::DangerLevel::decide) as every other walk's.
fn compat_options(
    context: &InteractContext<'_>,
    (allow_teleports, allow_wilderness, allow_bank_fetch, allow_danger_zones): (
        bool,
        bool,
        bool,
        bool,
    ),
    cross: &[String],
) -> (FindOptions, crate::walk_permissions::DangerDecision) {
    super::super::walk_permissions::compiled_options(
        context.navs,
        context.name,
        FindOptions {
            allow_teleports,
            allow_wilderness,
            allow_bank_fetch,
            zones: if allow_danger_zones {
                ZoneExempt::all()
            } else {
                ZoneExempt::NONE
            },
            ..FindOptions::default()
        },
        super::super::walk_permissions::named_crossings(context.world.as_deref(), cross),
    )
}

pub(super) fn dispatch_walk_request(
    context: &InteractContext<'_>,
    owner_slot: Option<&mut script::SlotScript>,
    args: WalkRequestArgs,
) -> bool {
    let InteractContext {
        snapshot,
        here,
        navs,
        world,
        state,
        bank,
        name,
        ..
    } = *context;
    let (opts, danger) = compat_options(
        context,
        (
            args.allow_teleports,
            args.allow_wilderness,
            args.allow_bank_fetch,
            args.allow_danger_zones,
        ),
        &args.cross,
    );
    let key = (
        args.dest,
        args.radius,
        opts.allow_teleports,
        opts.allow_wilderness,
        opts.allow_bank_fetch,
    );
    let exclusions = route_exclusions(args.avoid, args.cross);
    if already_following(navs, name, args.request_id, key, &exclusions) {
        return false;
    }
    if navs
        .lock()
        .expect("navs mutex poisoned")
        .get(name)
        .is_some_and(|bot| bot.compat_walk_request_id().is_some())
    {
        retire_logical_walk(
            owner_slot,
            navs,
            name,
            None,
            script::native::WalkEnd::Cancelled,
        );
    }
    let prereq_allow = (args.request_id != 0).then(|| {
        super::super::walk_permissions::compiled_prereq_allow(
            navs,
            name,
            args.allow_prereq_dialogue,
            args.allow_quest_start,
        )
    });
    let arm = ScriptWalkArm {
        here,
        world: world.clone(),
        navs: Arc::clone(navs),
        name: name.to_string(),
        state: state.cloned(),
        bank: super::super::slot_bank_memory::planner_rows(bank),
    };
    let queued = if args.exact {
        arm.queue_fixed_route_in_snapshot_avoiding(
            snapshot,
            args.dest,
            opts,
            args.request_id,
            exclusions,
            danger,
        )
    } else {
        arm.queue_route_in_snapshot_avoiding(
            snapshot,
            super::super::script_nav::RouteAsk {
                radius: args.radius,
                retarget: true,
                exclusions,
                compat_tile_intent: args.compat_tile_intent,
                ..super::super::script_nav::RouteAsk::new(
                    args.dest.x,
                    args.dest.z,
                    args.dest.level,
                    opts,
                    args.request_id,
                    danger,
                )
            },
        )
    };
    if queued {
        if let Some(bot) = navs.lock().expect("navs mutex poisoned").get_mut(name) {
            bot.requested_danger_zones = args.allow_danger_zones;
            bot.arm_door_crossing(args.request_id, args.track_door_crossing);
            if let Some(prereq_allow) = prereq_allow {
                bot.retain_compat_walk(
                    args.request_id,
                    script::native::WalkOptions {
                        allow_prereq_dialogue: args.allow_prereq_dialogue.into(),
                        allow_quest_start: args.allow_quest_start.into(),
                        ..Default::default()
                    },
                    prereq_allow,
                );
            }
        }
    }
    queued
}

pub(super) fn dispatch_inspect_route(context: &InteractContext<'_>, mut args: InspectRouteArgs) {
    let InteractContext {
        snapshot,
        navs,
        world,
        state,
        bank,
        name,
        cache,
        obj_names_arc,
        ..
    } = *context;
    let quest_context = navs
        .lock()
        .expect("navs mutex poisoned")
        .get(name)
        .and_then(|bot| bot.quest_context.clone());
    let route_state = inspect_route_state(
        snapshot,
        world.as_ref(),
        state.cloned(),
        quest_context.as_ref(),
        name,
    );
    let state_capture_failed = route_state.is_none();
    let (opts, _) = compat_options(
        context,
        (
            args.allow_teleports,
            args.allow_wilderness,
            args.allow_bank_fetch,
            false,
        ),
        &args.cross,
    );
    let (zones, rects, invalid_args) = inspect_route_zones(
        world.as_ref(),
        route_state.as_deref(),
        &mut args,
        opts.zones,
        name,
    );
    route_inspect::queue_inspect_shared(
        navs,
        name,
        world,
        route_state.as_ref(),
        route_inspect::InspectOwners {
            bank: super::super::slot_bank_memory::planner_rows(bank),
            cache: cache.clone(),
            obj_names: obj_names_arc.clone(),
        },
        route_inspect::InspectRequest {
            from: args.from,
            to: args.to,
            allow_teleports: opts.allow_teleports,
            allow_wilderness: opts.allow_wilderness,
            allow_bank_fetch: opts.allow_bank_fetch,
            zones,
            avoid: rects,
            request_id: args.request_id,
            max_expansions: args.max_expansions,
            invalid_args,
            state_capture_failed,
        },
    );
}

/// The route state an inspect route plans on: the arm's state with the snapshot's
/// loc observations attached and the service quest evidence captured. `None`
/// when the evidence allocation fails.
fn inspect_route_state(
    snapshot: &GameSnapshot,
    world: Option<&Arc<NavWorld>>,
    state: Option<Arc<WorldState>>,
    quest_context: Option<&super::super::script_nav::RouteQuestContext>,
    name: &str,
) -> Option<Arc<WorldState>> {
    let route_state = super::super::script_nav::route_world_state(snapshot, state);
    let route_state = match world {
        Some(world) => Arc::new(world.attach_loc_state((*route_state).clone(), snapshot)),
        None => route_state,
    };
    match super::super::script_nav::patch_route_quest_evidence(
        route_state,
        super::super::script_nav::captured_service_quests(quest_context, snapshot, None),
    ) {
        Ok(state) => Some(state),
        Err(_) => {
            host_log!(
                Category::NavTrace,
                Level::Warn,
                slot = name,
                "inspect route refused quest evidence allocation"
            );
            None
        }
    }
}

/// The zone grant, avoid rectangles and argument validity an inspect route is
/// queued with. The request's avoid and cross lists move into the exclusions.
fn inspect_route_zones(
    world: Option<&Arc<NavWorld>>,
    route_state: Option<&WorldState>,
    args: &mut InspectRouteArgs,
    granted: nav_planner::zones::ZoneExempt,
    name: &str,
) -> (
    nav_planner::zones::ZoneExempt,
    Vec<nav_planner::router::AvoidRect>,
    bool,
) {
    match (world, route_state) {
        (Some(world), Some(route_state)) => {
            let exclusions = route_exclusions(
                std::mem::take(&mut args.avoid),
                std::mem::take(&mut args.cross),
            );
            match super::super::script_nav::resolve_route_exclusions(
                world,
                args.from,
                args.to,
                route_state,
                exclusions,
            ) {
                Ok(exclusions) => (granted, exclusions.avoid, false),
                Err(reason) => {
                    host_log!(
                        Category::NavTrace,
                        Level::Warn,
                        slot = name,
                        "inspect route refused {reason}"
                    );
                    (nav_planner::zones::ZoneExempt::NONE, Vec::new(), true)
                }
            }
        }
        (Some(_), None) => (nav_planner::zones::ZoneExempt::NONE, Vec::new(), false),
        (None, _) => (nav_planner::zones::ZoneExempt::NONE, Vec::new(), true),
    }
}

pub(super) fn dispatch_withdraw(
    ix: &mut api::interact::Interactions<'_>,
    snapshot: &GameSnapshot,
    obj_names: Option<&api::obj_names::ObjNames>,
    name: &str,
    action: &str,
) -> bool {
    use api::interact::{ActionSpec, OpTarget, SendResult};
    let wanted = name.to_lowercase();
    let Some(item) = snapshot
        .bank()
        .iter()
        .find(|it| name_is(obj_name(obj_names, it.def.id), &wanted))
    else {
        host_log!(
            Category::BankOp,
            Level::Warn,
            "withdraw {name} {action}: not in bank"
        );
        return false;
    };
    let Some(op) = script::bank::ops::action_op_in(&item.actions, action) else {
        host_log!(
            Category::BankOp,
            Level::Warn,
            "withdraw {name} {action}: no such action"
        );
        return false;
    };
    let res = ix.interact(OpTarget::Item(item), ActionSpec::Operation(op));
    match &res {
        SendResult::Sent { .. } => {
            host_log!(Category::BankOp, Level::Info, "withdraw {name} {action}")
        }
        SendResult::Refused { reason, .. } => host_log!(
            Category::BankOp,
            Level::Warn,
            "withdraw {name} {action} refused {reason:?}"
        ),
    }
    matches!(res, SendResult::Sent { .. })
}

pub(super) fn dispatch_held(
    ix: &mut api::interact::Interactions<'_>,
    snapshot: &GameSnapshot,
    obj_names: Option<&api::obj_names::ObjNames>,
    args: HeldArgs<'_>,
) -> bool {
    use api::interact::{ActionSpec, OpTarget, SendResult};
    let HeldArgs {
        name,
        action,
        slot,
        target_item_id,
    } = args;
    let item = if target_item_id.is_some() {
        resolve_inventory_item(snapshot, obj_names, Some(name), target_item_id, slot)
    } else {
        let wanted = name.to_lowercase();
        snapshot.inventory().iter().find(|it| {
            it.count > 0
                && optional_id_matches(slot, it.slot)
                && name_is(obj_name(obj_names, it.def.id), &wanted)
        })
    };
    let Some(item) = item.filter(|item| item.count > 0) else {
        return false;
    };
    let res = ix.interact(OpTarget::Item(item), ActionSpec::Label(action.to_owned()));
    if api::hostlog::enabled(Category::InteractTrace) {
        let outcome = match &res {
            SendResult::Sent { .. } => "sent".to_string(),
            SendResult::Refused { reason, .. } => format!("refused {reason:?}"),
        };
        host_log!(
            Category::InteractTrace,
            Level::Debug,
            "held {name} {action} slot={} -> {outcome}",
            item.slot
        );
    }
    matches!(res, SendResult::Sent { .. })
}

pub(super) fn dispatch_held_op(
    ix: &mut api::interact::Interactions<'_>,
    snapshot: &GameSnapshot,
    cache: Option<&Cache>,
    item_id: i32,
    slot: i32,
    operation: i32,
) -> bool {
    use api::interact::{ActionSpec, OpTarget, SendResult};
    if item_id < 0 || slot < 0 || !(1..=5).contains(&operation) {
        return false;
    }
    let Some(item) = snapshot
        .inventory()
        .iter()
        .find(|item| item.def.id == item_id && item.slot == slot && item.count > 0)
    else {
        return false;
    };
    let index = (operation - 1) as usize;
    let has_option = cache
        .and_then(|cache| cache.objs.get(item_id as usize))
        .and_then(|obj| obj.iop.get(index))
        .and_then(Option::as_deref)
        .is_some_and(|label| !label.trim().is_empty());
    if !has_option {
        return false;
    }
    matches!(
        ix.interact(OpTarget::Item(item), ActionSpec::Operation(operation)),
        SendResult::Sent { .. }
    )
}

pub(super) fn dispatch_inv_button(
    ix: &mut api::interact::Interactions<'_>,
    snapshot: &GameSnapshot,
    args: InvButtonArgs,
) -> bool {
    use api::interact::{ActionSpec, OpTarget, SendResult};
    let InvButtonArgs {
        id,
        slot,
        component,
        operation,
        bank_generation,
    } = args;
    let matches_row = |item: &&api::snapshot::ItemView| {
        item.def.id == id && item.slot == slot && item.component_id == component
    };
    let item = if bank_session_matches(snapshot, bank_generation) {
        snapshot
            .bank()
            .iter()
            .chain(snapshot.bank_side().iter())
            .find(matches_row)
    } else if snapshot.trade().offer_open {
        snapshot
            .trade()
            .side_pack
            .iter()
            .chain(snapshot.trade().my_offer.iter())
            .find(matches_row)
    } else {
        None
    };
    item.is_some_and(|item| {
        matches!(
            ix.interact(OpTarget::Item(item), ActionSpec::Operation(operation)),
            SendResult::Sent { .. }
        )
    })
}

pub(super) fn dispatch_use_on(
    ix: &mut api::interact::Interactions<'_>,
    context: &InteractContext<'_>,
    args: UseOnArgs<'_>,
) -> bool {
    use api::interact::SendResult;
    let Some(item) = resolve_inventory_item(
        context.snapshot,
        context.obj_names,
        Some(args.name),
        args.source_item_id,
        args.source_item_slot,
    ) else {
        return false;
    };
    let Some(target) = resolve_op_target(
        context.snapshot,
        context.obj_names,
        OpTargetQuery {
            kind: args.kind,
            target_name: args.target_name,
            target_item_id: args.target_item_id,
            target_item_slot: args.target_item_slot,
            tile: WorldTile {
                x: args.x,
                z: args.z,
                level: args.level,
            },
            index: args.index,
            target_id: None,
        },
    ) else {
        return false;
    };
    let sent = matches!(ix.use_item_on(item, target), SendResult::Sent { .. });
    sent
}

pub(super) fn dispatch_duel_accept(
    ix: &mut api::interact::Interactions<'_>,
    context: &InteractContext<'_>,
    revision: api::selected::ClientRevision,
    screen: &str,
    partner: &str,
    rules: i32,
) -> bool {
    use api::interact::SendResult;
    let controls = api::game_data::for_revision(revision)
        .ok()
        .and_then(|data| data.duel_controls().copied());
    let accept = controls.and_then(|controls| {
        let mut navs = context.navs.lock().expect("navs mutex poisoned");
        let offer = &mut navs
            .entry(context.name.to_string())
            .or_default()
            .aux
            .duel_offer_partner;
        validated_duel_accept(context.snapshot, &controls, offer, screen, partner, rules)
    });
    let Some(component_id) = accept else {
        host_log!(
            Category::InteractTrace,
            Level::Debug,
            "[shim-duel-accept] refused screen={screen:?} partner={partner:?} rules={rules}"
        );
        return false;
    };
    let ctx = api::snapshot::ReadContext::new(context.snapshot);
    let Some(widget) = ctx.component(component_id) else {
        host_log!(
            Category::InteractTrace,
            Level::Debug,
            "[shim-duel-accept] screen={screen:?} component={component_id} missing"
        );
        return false;
    };
    let sent = matches!(ix.if_button(widget), SendResult::Sent { .. });
    host_log!(
        Category::InteractTrace,
        Level::Debug,
        "[shim-duel-accept] screen={screen:?} component={component_id} sent={sent}"
    );
    if sent && screen == "confirm" {
        if let Some(bot) = context
            .navs
            .lock()
            .expect("navs mutex poisoned")
            .get_mut(context.name)
        {
            bot.aux.duel_offer_partner = None;
        }
    }
    sent
}

pub(super) fn dispatch_wear(
    ix: &mut api::interact::Interactions<'_>,
    snapshot: &GameSnapshot,
    name: &str,
    id: Option<i32>,
    slot: Option<i32>,
) -> bool {
    let row = if let Some(id) = id {
        api::interact::pack_row_by_id(snapshot, id, slot)
    } else {
        api::interact::pack_row_by_name(snapshot, name)
    };
    match row {
        Ok(row) => matches!(
            ix.wear_at(row.id, Some(row.slot)),
            api::interact::SendResult::Sent { .. }
        ),
        Err(error) => {
            host_log!(
                Category::InteractTrace,
                Level::Debug,
                "wear {name} id={id:?} slot={slot:?}: {error}"
            );
            false
        }
    }
}

pub(super) fn dispatch_unequip(
    ix: &mut api::interact::Interactions<'_>,
    snapshot: &GameSnapshot,
    obj_names: Option<&api::obj_names::ObjNames>,
    name: &str,
) -> bool {
    use api::interact::SendResult;
    let Some(id) = snapshot
        .equipment()
        .iter()
        .find_map(|it| name_is(obj_name(obj_names, it.def.id), name).then_some(it.def.id))
    else {
        host_log!(
            Category::InteractTrace,
            Level::Debug,
            "unequip {name}: no equipment() row worn={}",
            snapshot.equipment().len()
        );
        return false;
    };
    let res = ix.unequip(id);
    if api::hostlog::enabled(Category::InteractTrace) {
        let outcome = match &res {
            SendResult::Sent { .. } => "sent".to_string(),
            SendResult::Refused { reason, .. } => format!("refused {reason:?}"),
        };
        host_log!(
            Category::InteractTrace,
            Level::Debug,
            "unequip {name} id={id} worn={} -> {outcome}",
            snapshot.equipment().len()
        );
    }
    matches!(res, SendResult::Sent { .. })
}

/// The frozen `PUZZLE_SIZE` (5×5) a live puzzle board reports. The posted
/// size stays the observation; this is only the puzzle-move send gate.
pub(super) const PUZZLE_SIZE: i32 = 25;

/// One `puzzle-move` click: the exact posted board row (id/slot/component)
/// under its own `puzzle_session_generation`, sent as a send-time
/// Held-family view (`Move`, else the frozen index-5 op) through the
/// OPHELD opcode family. A closed board, a board whose observed size is not
/// the frozen 25, a stale generation, a row the board no longer holds, a
/// missing obj table and a fifth op that is only the padded `Drop` default
/// all send nothing — and a sent packet is not board progress, so nothing
/// here waits on or rewrites the board.
pub(super) fn dispatch_puzzle_move(
    ix: &mut api::interact::Interactions<'_>,
    snapshot: &GameSnapshot,
    cache: Option<&Cache>,
    args: PuzzleMoveArgs,
) -> bool {
    use api::interact::{ActionSpec, OpTarget, SendResult};
    let PuzzleMoveArgs {
        id,
        slot,
        component,
        generation,
    } = args;
    let board = snapshot.puzzle_board();
    if component < 0 || board.component_id != component {
        return false;
    }
    if board.generation != generation || board.size != PUZZLE_SIZE {
        return false;
    }
    let Some(row) = board
        .items
        .iter()
        .find(|item| item.def.id == id && item.slot == slot && item.component_id == component)
    else {
        return false;
    };
    let Some(cache) = cache else {
        return false;
    };
    let view = api::snapshot::ItemView {
        def: row.def.clone(),
        container: api::snapshot::ItemContainer::Widget,
        action_family: api::snapshot::ItemActionFamily::Held,
        slot: row.slot,
        count: row.count,
        actions: client_adapter::snapshot::cache_held_ops(cache, id),
        component_id: row.component_id,
    };
    let target = OpTarget::Item(&view);
    let action = if api::interact::operation_of(&target, "Move").is_some() {
        ActionSpec::Label("Move".into())
    } else {
        let fifth = cache
            .objs
            .get(id as usize)
            .and_then(|obj| obj.iop.get(4))
            .and_then(|op| op.as_deref());
        if !fifth.is_some_and(|label| !label.trim().eq_ignore_ascii_case("Drop")) {
            return false;
        }
        ActionSpec::Operation(5)
    };
    matches!(ix.interact(target, action), SendResult::Sent { .. })
}
