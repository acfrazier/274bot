use super::*;
use api::host_log;
use api::hostlog::{Category, Level};
use api::snapshot::{GameSnapshot, WorldTile};

pub(super) fn find_exact_item(
    items: &[api::snapshot::ItemView],
    id: i32,
    item_slot: i32,
    component: i32,
) -> Option<&api::snapshot::ItemView> {
    items
        .iter()
        .find(|item| item.def.id == id && item.slot == item_slot && item.component_id == component)
}

pub(super) fn finish_bank_send(
    res: api::interact::SendResult,
    action: std::fmt::Arguments<'_>,
) -> bool {
    match &res {
        api::interact::SendResult::Sent { .. } => {
            host_log!(Category::BankOp, Level::Info, "{action}")
        }
        api::interact::SendResult::Refused { reason, .. } => {
            host_log!(Category::BankOp, Level::Warn, "{action} refused {reason:?}")
        }
    }
    matches!(res, api::interact::SendResult::Sent { .. })
}

/// A booth open request: the booth's tile and object id, with the optional
/// booth name and operation the offer must match.
pub(super) struct OpenBoothRequest<'a> {
    pub(super) target: WorldTile,
    pub(super) id: i32,
    pub(super) booth_name: Option<&'a str>,
    pub(super) action: Option<&'a str>,
}

pub(super) fn dispatch_open_booth(
    ix: &mut api::interact::Interactions<'_>,
    context: &InteractContext<'_>,
    owner_slot: Option<&mut script::SlotScript>,
    request: OpenBoothRequest<'_>,
) -> bool {
    let OpenBoothRequest {
        target,
        id,
        booth_name,
        action,
    } = request;
    let accepted = match (booth_name, action) {
        (Some(name), Some(action)) => matches!(
            ix.open_named_booth_at(target, id, name, action),
            api::interact::SendResult::Sent { .. }
        ),
        (None, None) => matches!(
            ix.open_booth_at(target, id),
            api::interact::SendResult::Sent { .. }
        ),
        _ => false,
    };
    // The interaction supersedes any earlier scripted walk.
    // Cancel after validation/dispatch only: rejected or malformed requests
    // must not disturb an armed route.
    if accepted {
        retire_logical_walk(
            owner_slot,
            context.navs,
            context.name,
            None,
            script::native::WalkEnd::Cancelled,
        );
    }
    accepted
}

pub(super) fn dispatch_walk_nearest_bank(context: &InteractContext<'_>) -> bool {
    let (Some((x, z, level)), Some(scope)) = (context.here, context.compatibility_scope) else {
        return false;
    };
    super::super::bank::queue_bank_walk_scoped(
        super::super::bank::BankSlot {
            navs: context.navs,
            name: context.name,
            scope,
            world: context.world,
            state: context.state,
            snapshot: context.snapshot,
        },
        WorldTile { x, z, level },
        context
            .snapshot
            .stats()
            .iter()
            .find(|stat| stat.index == 10)
            .map(|stat| stat.base),
    )
}

pub(super) fn dispatch_walk_to(
    ix: &mut api::interact::Interactions<'_>,
    _context: &InteractContext<'_>,
    dest: WorldTile,
) -> bool {
    let sent = matches!(
        ix.walk_nearest(dest),
        api::interact::SendResult::Sent { .. }
    );
    sent
}

pub(super) fn dispatch_deposit(
    ix: &mut api::interact::Interactions<'_>,
    context: &InteractContext<'_>,
    name: &str,
    id: Option<i32>,
) -> bool {
    // The content's Deposit All operation moves every held copy of this item,
    // including copies in other inventory slots. A selected id takes only that
    // item type, never another row of the same name.
    let mut found = None;
    for item in context.snapshot.bank_side() {
        if !deposit_matches(context, item, name, id) {
            continue;
        }
        if let Some(op) = script::bank::ops::all_op_in(&item.actions) {
            found = Some((item, op));
            break;
        }
    }
    let Some((item, op)) = found else {
        return false;
    };
    matches!(
        ix.interact(
            api::interact::OpTarget::Item(item),
            api::interact::ActionSpec::Operation(op),
        ),
        api::interact::SendResult::Sent { .. }
    )
}

/// Whether a bank-side item is the deposit's target: the selected id, or with no
/// id any copy of the named item.
fn deposit_matches(
    context: &InteractContext<'_>,
    item: &api::snapshot::ItemView,
    name: &str,
    id: Option<i32>,
) -> bool {
    id.is_none_or(|id| item.def.id == id) && obj_name_is(context, item.def.id, name)
}

/// Whether the object `id` has the name `wanted`, ignoring case.
fn obj_name_is(context: &InteractContext<'_>, id: i32, wanted: &str) -> bool {
    context
        .obj_names
        .and_then(|names| names.name(id))
        .is_some_and(|actual| actual.eq_ignore_ascii_case(wanted))
}

pub(super) fn dispatch_bank_drag(
    ix: &mut api::interact::Interactions<'_>,
    snapshot: &GameSnapshot,
    args: BankDragArgs,
) -> bool {
    // The exact posted bank row in the same bank session; the api re-checks
    // the grid and the target slot before sending.
    if !bank_session_matches(snapshot, args.bank_generation) {
        return false;
    }
    let Some(item) = find_exact_item(snapshot.bank(), args.id, args.item_slot, args.component)
    else {
        return false;
    };
    matches!(
        ix.drag_bank_item(item, args.target_slot, args.insert),
        api::interact::SendResult::Sent { .. }
    )
}

pub(super) fn dispatch_shop_button(
    ix: &mut api::interact::Interactions<'_>,
    snapshot: &GameSnapshot,
    args: ShopButtonArgs<'_>,
) -> bool {
    // Sell acts on the shop's own player pack and Buy on its stock: never the
    // other container, never the backpack. The exact posted row must still be
    // there (no same-name fallback), then the api op re-resolves and sends it.
    let rows: &[api::snapshot::ItemView] = if args.kind == "sell" {
        &snapshot.shop().player
    } else {
        &snapshot.shop().stock
    };
    if find_exact_item(rows, args.id, args.item_slot, args.component).is_none() {
        return false;
    }
    let sent = if args.kind == "sell" {
        ix.shop_sell(
            api::interact::ShopRow {
                id: args.id,
                slot: args.item_slot,
                component: args.component,
            },
            args.chunk,
        )
    } else {
        ix.shop_buy(
            api::interact::ShopRow {
                id: args.id,
                slot: args.item_slot,
                component: args.component,
            },
            args.chunk,
        )
    };
    matches!(sent, api::interact::SendResult::Sent { .. })
}

pub(super) fn dispatch_make_panel(
    ix: &mut api::interact::Interactions<'_>,
    snapshot: &GameSnapshot,
    id: i32,
    item_slot: i32,
    component: i32,
    operation: i32,
) -> bool {
    // Anvil/main skill-multi identity only. Do not fall back to
    // another same-name row, the backpack, or a count dialog.
    let Some(item) = find_exact_item(snapshot.main_make(), id, item_slot, component) else {
        return false;
    };
    matches!(
        ix.interact(
            api::interact::OpTarget::Item(item),
            api::interact::ActionSpec::Operation(operation),
        ),
        api::interact::SendResult::Sent { .. }
    )
}

pub(super) fn dispatch_close_logged(ix: &mut api::interact::Interactions<'_>) -> bool {
    let res = ix.close_modal();
    if api::hostlog::enabled(Category::InteractTrace) {
        match &res {
            api::interact::SendResult::Sent { .. } => {
                host_log!(Category::InteractTrace, Level::Debug, "close sent")
            }
            api::interact::SendResult::Refused { reason, .. } => host_log!(
                Category::InteractTrace,
                Level::Debug,
                "close refused {reason:?}"
            ),
        }
    }
    matches!(res, api::interact::SendResult::Sent { .. })
}

pub(super) fn dispatch_npc(
    ix: &mut api::interact::Interactions<'_>,
    context: &InteractContext<'_>,
    name: &str,
    action: String,
    index: Option<i32>,
) -> bool {
    let wanted = name.to_lowercase();
    let Some(npc) = context
        .snapshot
        .npcs()
        .iter()
        .find(|npc| npc_matches(npc, index, &wanted))
    else {
        return false;
    };
    matches!(
        ix.interact(
            api::interact::OpTarget::Npc(npc),
            api::interact::ActionSpec::Label(action),
        ),
        api::interact::SendResult::Sent { .. }
    )
}

/// Whether an NPC is the one a request names: the selected index, or with no
/// index the NPC whose name matches, ignoring case.
fn npc_matches(npc: &api::snapshot::NpcView, index: Option<i32>, wanted: &str) -> bool {
    match index {
        Some(i) => npc.index as i32 == i,
        None => npc
            .name
            .as_deref()
            .is_some_and(|n| n.eq_ignore_ascii_case(wanted)),
    }
}

pub(super) fn dispatch_loc(
    ix: &mut api::interact::Interactions<'_>,
    context: &InteractContext<'_>,
    tile: WorldTile,
    action: String,
    id: Option<i32>,
) -> bool {
    // Selected `id` must match a current row at this tile. Do not fall back
    // to another co-located loc. Absent id keeps the previous first-row
    // coordinate match.
    let Some(loc) = context
        .snapshot
        .locs()
        .iter()
        .find(|loc| loc_at_tile(loc, tile, id))
    else {
        return false;
    };
    matches!(
        ix.interact(
            api::interact::OpTarget::Loc(loc),
            api::interact::ActionSpec::Label(action),
        ),
        api::interact::SendResult::Sent { .. }
    )
}

/// Whether a loc sits on `tile` and, when an id is selected, is that id.
fn loc_at_tile(loc: &api::snapshot::LocView, tile: WorldTile, id: Option<i32>) -> bool {
    loc.tile.x == tile.x
        && loc.tile.z == tile.z
        && loc.tile.level == tile.level
        && id.is_none_or(|wanted| loc.id == wanted)
}

pub(super) fn dispatch_obj(
    ix: &mut api::interact::Interactions<'_>,
    context: &InteractContext<'_>,
    tile: WorldTile,
    name: Option<&str>,
    action: String,
    id: Option<i32>,
) -> bool {
    let Some(obj) = context
        .snapshot
        .ground_items()
        .iter()
        .find(|it| ground_item_at_tile(context, it, tile, name, id))
    else {
        return false;
    };
    matches!(
        ix.interact(
            api::interact::OpTarget::GroundItem(obj),
            api::interact::ActionSpec::Label(action),
        ),
        api::interact::SendResult::Sent { .. }
    )
}

/// Whether a ground item sits on `tile` and is the one requested: the selected
/// id, or with no id any item named `name` when one is given.
fn ground_item_at_tile(
    context: &InteractContext<'_>,
    it: &api::snapshot::GroundItemView,
    tile: WorldTile,
    name: Option<&str>,
    id: Option<i32>,
) -> bool {
    it.tile.x == tile.x
        && it.tile.z == tile.z
        && it.tile.level == tile.level
        && match id {
            Some(wanted) => it.def.id == wanted,
            None => name.is_none_or(|wanted| obj_name_is(context, it.def.id, wanted)),
        }
}

pub(super) fn dispatch_player(
    ix: &mut api::interact::Interactions<'_>,
    snapshot: &GameSnapshot,
    name: &str,
    action: String,
) -> bool {
    let wanted = name.to_lowercase();
    let Some(player) = snapshot
        .players()
        .iter()
        .find(|player| player_named(player, &wanted))
    else {
        return false;
    };
    matches!(
        ix.interact(
            api::interact::OpTarget::Player(player),
            api::interact::ActionSpec::Label(action),
        ),
        api::interact::SendResult::Sent { .. }
    )
}

/// Whether a player's name matches `wanted`, ignoring case.
fn player_named(player: &api::snapshot::PlayerView, wanted: &str) -> bool {
    player
        .actor
        .name
        .as_deref()
        .is_some_and(|n| n.eq_ignore_ascii_case(wanted))
}

pub(super) fn dispatch_use_widget_on(
    ix: &mut api::interact::Interactions<'_>,
    context: &InteractContext<'_>,
    component_id: i32,
    query: OpTargetQuery<'_>,
) -> bool {
    let ctx = api::snapshot::ReadContext::new(context.snapshot);
    let Some(widget) = ctx.component(component_id) else {
        return false;
    };
    let Some(target) = resolve_op_target(context.snapshot, context.obj_names, query) else {
        return false;
    };
    matches!(
        ix.use_widget_on(widget, target),
        api::interact::SendResult::Sent { .. }
    )
}

pub(super) fn dispatch_if_button(
    ix: &mut api::interact::Interactions<'_>,
    snapshot: &GameSnapshot,
    component_id: i32,
) -> bool {
    let ctx = api::snapshot::ReadContext::new(snapshot);
    if let Some(widget) = ctx.component(component_id) {
        let sent = matches!(ix.if_button(widget), api::interact::SendResult::Sent { .. });
        if host::debug_enabled() {
            eprintln!("[shim-if-button] {component_id} sent={sent}");
        }
        sent
    } else {
        if host::debug_enabled() {
            eprintln!("[shim-if-button] {component_id} missing");
        }
        false
    }
}

pub(super) fn bank_session_matches(snapshot: &GameSnapshot, bank_generation: u64) -> bool {
    snapshot.bank_component_id() >= 0
        && snapshot.bank_loaded()
        && snapshot.bank_session_generation() == bank_generation
}

/// A stand open request: the stand's kind (`booth` or `npc`), tile, optional
/// name, and optional stand operation.
pub(super) struct OpenStandRequest<'a> {
    pub(super) tile: WorldTile,
    pub(super) kind: &'a str,
    pub(super) name: Option<&'a str>,
    pub(super) stand_op: Option<i32>,
}

pub(super) fn dispatch_open_stand(
    ix: &mut api::interact::Interactions<'_>,
    context: &InteractContext<'_>,
    owner_slot: Option<&mut script::SlotScript>,
    request: OpenStandRequest<'_>,
) -> bool {
    let OpenStandRequest {
        tile,
        kind,
        name,
        stand_op,
    } = request;
    let accepted = match kind {
        "booth" => open_stand_booth(ix, context.snapshot, tile, name, stand_op),
        "npc" => open_stand_npc(ix, context.snapshot, tile, name, stand_op),
        _ => false,
    };
    // The interaction supersedes any earlier scripted walk.
    // Cancel after validation/dispatch only: rejected or malformed requests
    // must not disturb an armed route.
    if accepted {
        retire_logical_walk(
            owner_slot,
            context.navs,
            context.name,
            None,
            script::native::WalkEnd::Cancelled,
        );
    }
    accepted
}

fn open_stand_booth(
    ix: &mut api::interact::Interactions<'_>,
    snapshot: &GameSnapshot,
    tile: WorldTile,
    name: Option<&str>,
    stand_op: Option<i32>,
) -> bool {
    use api::interact::{ActionSpec, OpTarget, SendResult};
    let Some(loc) = script::bank::ops::booth_at(snapshot.locs(), tile, name) else {
        return false;
    };
    let op = stand_op.or_else(|| {
        script::bank::ops::op_slot(
            loc,
            "Use-quickly",
            script::bank::ops::LabelMatch::Normalized,
        )
    });
    let Some(op) = op else {
        return false;
    };
    matches!(
        ix.interact(OpTarget::Loc(loc), ActionSpec::Operation(op)),
        SendResult::Sent { .. }
    )
}

fn open_stand_npc(
    ix: &mut api::interact::Interactions<'_>,
    snapshot: &GameSnapshot,
    tile: WorldTile,
    name: Option<&str>,
    stand_op: Option<i32>,
) -> bool {
    use api::interact::{ActionSpec, OpTarget, SendResult};
    let Some(npc) =
        name.and_then(|wanted| script::bank::ops::npc_at(snapshot.npcs(), tile, wanted))
    else {
        return false;
    };
    let op = stand_op
        .and_then(|op| script::bank::ops::packed_op(npc, op))
        .or_else(|| {
            script::bank::ops::op_slot(npc, "Bank", script::bank::ops::LabelMatch::Normalized)
        });
    let Some(op) = op else {
        return false;
    };
    matches!(
        ix.interact(OpTarget::Npc(npc), ActionSpec::Operation(op)),
        SendResult::Sent { .. }
    )
}
