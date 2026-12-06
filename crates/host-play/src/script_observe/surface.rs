#[cfg(any(feature = "js", feature = "luau"))]
use super::super::{
    pack_cached_reach, route_inspect, with_script_snapshot_input_shorts, NavBot, PostedWalkOutcome,
    SnapshotShortsInput,
};
#[cfg(any(feature = "js", feature = "luau"))]
use super::frame::PostedNavState;
#[cfg(any(feature = "js", feature = "luau"))]
use super::frame::{ObserveFrame, SlotTickInput};
#[cfg(any(feature = "js", feature = "luau"))]
use crate::debug_enabled;
#[cfg(any(feature = "js", feature = "luau"))]
use api::host_log;
#[cfg(any(feature = "js", feature = "luau"))]
use api::hostlog::{Category, Level};
#[cfg(any(feature = "js", feature = "luau"))]
use api::snapshot::GameSnapshot;
#[cfg(feature = "js")]
use script::surface::InputDelivery;
#[cfg(feature = "js")]
use script::surface::SnapshotWakeFlags;
#[cfg(any(feature = "js", feature = "luau"))]
use script::surface::{LentOutcome, SurfaceWake};
#[cfg(any(feature = "js", feature = "luau"))]
use script::{ScriptCtx, SlotScript};
#[cfg(any(feature = "js", feature = "luau"))]
use std::collections::HashMap;
#[cfg(any(feature = "js", feature = "luau"))]
use std::sync::Arc;

/// Count one seat answer dispatch and write its receipt line: the observed
/// tick, the seat counters the page carried, how the surface answered, and
/// the counts of accepted, refused-page and refused-dispatch attempts so far.
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn note_seat_page(
    slot: &mut SlotScript,
    name: &str,
    tick: u64,
    (carried, carried_terminal, floor): (u64, u64, u64),
    (page_accepted, dispatch_accepted): (bool, bool),
) {
    use script::native::seat::SeatPageOutcome;
    let outcome = match (page_accepted, dispatch_accepted) {
        (true, true) => SeatPageOutcome::Accepted,
        (false, _) => SeatPageOutcome::RefusedPage,
        (true, false) => SeatPageOutcome::RefusedDispatch,
    };
    let counts = slot.note_seat_page(outcome);
    if debug_enabled() {
        host_log!(
            Category::Echo,
            Level::Debug,
            slot = name,
            "seat-page tick={tick} answer_seq={carried} result_seq={carried_terminal} floor={floor} outcome={outcome:?} accepted={} refused_page={} refused_dispatch={}",
            counts.accepted,
            counts.refused_page,
            counts.refused_dispatch
        );
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
/// Delivery mode for one prepared host snapshot page.
pub(super) enum SurfacePageDelivery<'ctx, 'script> {
    #[cfg(feature = "js")]
    Posted { wake_waits: bool },
    Lent {
        wake: SurfaceWake,
        ctx: &'ctx mut ScriptCtx<'script>,
    },
}

#[cfg(any(feature = "js", feature = "luau"))]
/// Wrap one posted or lent snapshot delivery. Only an accepted delivery counts
/// as the run having seen the walk outcome it carries (`walk_seq`), so only
/// then does the host release the live refusal guard.
pub(crate) fn post_script_snapshot(
    slot: &mut SlotScript,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    walk_seq: u64,
    post: impl FnOnce(&mut SlotScript) -> bool,
) -> bool {
    let accepted = post(slot);
    if accepted {
        if let Some(bot) = navs.lock().expect("navs mutex poisoned").get_mut(name) {
            bot.mark_walk_outcome_posted(walk_seq);
        }
    }
    accepted
}

#[cfg(any(feature = "js", feature = "luau"))]
fn snapshot_nav_state(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    bank_selection: script::native::snapshot_source::BankSelectionInput,
) -> PostedNavState {
    let mut all = navs.lock().expect("navs mutex poisoned");
    match all.get_mut(name) {
        Some(b) => {
            #[cfg(feature = "js")]
            let inspect_posted = b.inspect.posted();
            #[cfg(not(feature = "js"))]
            let inspect_posted = route_inspect::PostedInspect::default();
            // The live refusal guard is released only once the isolate accepts
            // the snapshot carrying this outcome (`post_script_snapshot`).
            PostedNavState {
                teleports_enabled: b.allow_teleports,
                walk: PostedWalkOutcome {
                    seq: b.walk_outcome_seq,
                    generation: b.walk_outcome_generation,
                    request_id: b.walk_outcome_request_id,
                    failed: b.walk_outcome_failed,
                    x: b.walk_outcome_x,
                    z: b.walk_outcome_z,
                    level: b.walk_outcome_level,
                    radius: b.walk_outcome_radius,
                    allow_teleports: b.walk_outcome_allow_teleports,
                    blocked: b.walk_outcome_blocked,
                    no_path: b.walk_outcome_no_path,
                    remaining_request_id: b.walk_request_id,
                    remaining: b.traveller.remaining() as u64,
                    cancel_reason: b.walk_outcome_cancel_reason,
                    user_move_intent_seq: b.user_move_intent_seq,
                },
                door_crossing: b.door_crossing.clone(),
                walk_missing_carry: b.walk_missing_carry.clone(),
                inspect_posted,
                bank_selection,
            }
        }
        None => PostedNavState {
            teleports_enabled: false,
            walk: PostedWalkOutcome {
                seq: 0,
                generation: 0,
                request_id: 0,
                failed: false,
                x: 0,
                z: 0,
                level: 0,
                radius: 0,
                allow_teleports: false,
                blocked: false,
                no_path: false,
                remaining_request_id: 0,
                remaining: 0,
                cancel_reason: script::native::WalkCancelReason::None,
                user_move_intent_seq: 0,
            },
            door_crossing: None,
            walk_missing_carry: Vec::new(),
            inspect_posted: route_inspect::PostedInspect::default(),
            bank_selection: script::native::snapshot_source::BankSelectionInput::default(),
        },
    }
}

/// The per-page facts the posted snapshot carries to the slot's delivery.
#[cfg(any(feature = "js", feature = "luau"))]
#[derive(Clone, Copy)]
struct PagePost {
    walk_seq: u64,
    #[cfg(feature = "js")]
    force_banks: bool,
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn post_surface_page(
    frame: &ObserveFrame<'_>,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    tick_input: &SlotTickInput<'_>,
    delivery: SurfacePageDelivery<'_, '_>,
) -> bool {
    // Post the FlatBuffer snapshot blob on every tick edge — held or not — so
    // the isolate's Game/Inventory/Skills/Bank/Banking/EventSignal read what
    // this observe saw (only these fields — no World clone). The blob's `hold`
    // mirrors onto `__rs2b0t_host.hold` so a posted hold freezes the isolate
    // without a probe poke. The post is a delta — `tick` always, other fields
    // only when changed vs the slot's last post (a 50+ isolate wall never
    // resends unchanged tables). The packed banks are re-posted when the
    // NavWorld identity changed (identity = the shared Arc's pointer), not
    // when the stand list merely rebuilds identical.
    #[cfg(feature = "js")]
    let world_id = frame.world.as_ref().map(|w| Arc::as_ptr(w) as usize);
    #[cfg(feature = "js")]
    let force_banks = world_id.is_some_and(|id| slot.last_world_id() != Some(id));
    #[cfg(feature = "js")]
    let npc_boxes = frame.npc_boxes;
    #[cfg(not(feature = "js"))]
    let npc_boxes: Option<&[script::native::snapshot_source::NpcBoxInput]> = None;

    let posted_nav = snapshot_nav_state(frame.navs, frame.name, tick_input.bank_selection);
    let post = PagePost {
        walk_seq: posted_nav.walk.seq,
        #[cfg(feature = "js")]
        force_banks,
    };
    let (withdraw_x_result_seq, withdraw_x_result) = slot.withdraw_x_result();
    let (bank_op_result_seq, bank_op_result) = slot.bank_op_result();
    // The published failure's shopping list, as the isolate reads
    // it: the diagnosis' own ids and counts, with the host obj
    // table's display name beside them when it has one. Always
    // supplied — an empty list is the observed "no named short",
    // so a clear is never omitted.
    let carry_rows: Vec<script::native::snapshot_source::CarryInput<'_>> = posted_nav
        .walk_missing_carry
        .iter()
        .map(|row| script::native::snapshot_source::CarryInput {
            id: row.id,
            count: row.count,
            name: match frame.obj_names {
                Some(names) => names.name(row.id),
                None => None,
            },
        })
        .collect();
    let packed = pack_cached_reach(
        slot.reach_pack_cache(),
        snapshot,
        frame.here,
        frame.world.as_deref(),
        frame.canlight,
    );
    let door_crossing = posted_nav
        .door_crossing
        .as_ref()
        .map(
            |(request_id, crossing)| script::native::snapshot_source::DoorCrossingInput {
                request_id: *request_id,
                tile: script::native::snapshot_source::TileInput {
                    x: crossing.tile.x,
                    z: crossing.tile.z,
                    level: crossing.tile.level,
                },
                name: &crossing.name,
                open_sent: crossing.open_sent,
                opened: crossing.opened,
                stepped: crossing.stepped,
                crossed: crossing.crossed,
            },
        );
    let accepted = with_script_snapshot_input_shorts(
        SnapshotShortsInput {
            tick: frame.tick,
            here: frame.here,
            ingame: frame.up,
            inv: frame.inv,
            snapshot,
            obj_names: frame.obj_names,
            world: frame.world.as_deref(),
            npc_boxes,
            hold: tick_input.isolate_hold,
            ours: frame.ours,
            teleports_enabled: posted_nav.teleports_enabled,
            withdraw_x_result_seq,
            withdraw_x_result,
            bank_op_result_seq,
            bank_op_result,
            canlight: frame.canlight,
            walk_outcome: posted_nav.walk,
            door_crossing,
            walk_missing_carry: &carry_rows,
            inspect: posted_nav.inspect_posted,
            bank_selection: posted_nav.bank_selection,
            precomputed_reach: Some(packed.view.as_ref()),
            precomputed_flood: packed.flood.as_deref(),
            reach_stamp: packed.stamp,
            guardian_active_event: Some(frame.guardian_active_event.unwrap_or("")),
        },
        |input, native| post_surface_input(slot, frame, delivery, post, input, &mut Some(native)),
    );
    #[cfg(feature = "js")]
    if matches!(slot.surface_input_delivery(), InputDelivery::Posted) {
        slot.store_last_world_id(world_id);
    }
    accepted
}

/// Deliver one surface page to the slot: a posted snapshot or a lent one.
#[cfg(any(feature = "js", feature = "luau"))]
fn post_surface_input(
    slot: &mut SlotScript,
    frame: &ObserveFrame<'_>,
    delivery: SurfacePageDelivery<'_, '_>,
    post: PagePost,
    input: &script::native::snapshot_source::SnapshotInput<'_>,
    native: &mut Option<script::native::snapshot_source::NativeFactsInput<'_>>,
) -> bool {
    post_script_snapshot(
        slot,
        frame.navs,
        frame.name,
        post.walk_seq,
        |slot| match delivery {
            #[cfg(feature = "js")]
            SurfacePageDelivery::Posted { wake_waits } => {
                let native = native.take().expect("native facts are delivered once");
                if wake_waits {
                    slot.post_snapshot_wake(
                        input,
                        native,
                        SnapshotWakeFlags {
                            force_banks: post.force_banks,
                            preserve_inv: frame.inv.is_none() && input.inv_size == 0,
                        },
                    )
                } else {
                    slot.post_snapshot_delta(input, native, post.force_banks)
                }
            }
            SurfacePageDelivery::Lent { wake, ctx } => {
                let native = native.take().expect("native facts are delivered once");
                let outcome = match wake {
                    SurfaceWake::Tick { held } => slot.on_game_tick_lent(ctx, held, input, native),
                    SurfaceWake::Evidence => slot.on_snapshot_change_lent(ctx, input, native),
                    SurfaceWake::SeatPage { release_floor } => {
                        slot.on_seat_page_lent(ctx, release_floor, input, native)
                    }
                };
                matches!(outcome, LentOutcome::Accepted)
            }
        },
    )
}
