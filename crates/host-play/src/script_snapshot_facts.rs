//! Precomputed snapshot facts: the frame's scalar facts and the
//! `NativeFactsInput` assembly. Split from the snapshot root; every item here
//! is JS/Luau snapshot-posting infrastructure. The scalars are computed from
//! the frame's snapshot and held in `shorts`' `SnapshotRows`; the native
//! facts borrow those rows and the owned stores for the posted frame.

#[cfg(any(feature = "js", feature = "luau"))]
use api::snapshot::GameSnapshot;
#[cfg(any(feature = "js", feature = "luau"))]
use script::native::snapshot_source::{
    ClientAdapterFactsInput, ItemRowInput, NativeFactsInput, QuestStatusInput, WidgetFactInput,
};

#[cfg(any(feature = "js", feature = "luau"))]
use super::shorts::{SnapshotRows, SnapshotShortsInput};
#[cfg(any(feature = "js", feature = "luau"))]
use super::stores::{
    build_client_adapter, build_collision_view, build_route_inspect, SnapshotOwnedStores,
};

/// Inventory/bank/scene scalar facts, precomputed from the snapshot so the
/// posted `SnapshotInput` only reads them.
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) struct InvBankScalars {
    pub(super) inv_size: i32,
    pub(super) bank_open: bool,
    pub(super) bank_loaded: bool,
    pub(super) bank_generation: u64,
    pub(super) count_dialog_open: bool,
    pub(super) bank_note_on: i32,
    pub(super) bank_note_off: i32,
    pub(super) scene_state: i32,
}

/// Chat/run/modal scalar facts, precomputed from the snapshot.
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) struct ChatRunScalars<'a> {
    pub(super) chat_open: bool,
    pub(super) chat_continue: bool,
    pub(super) chat_text: Option<&'a str>,
    pub(super) side_tab: i32,
    pub(super) run_energy: i32,
    pub(super) run_enabled: bool,
    pub(super) retaliate_enabled: bool,
    pub(super) main_modal_id: i32,
    pub(super) chat_modal_id: i32,
}

/// Trade/camera/misc scalar facts, precomputed from the snapshot.
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) struct TradeMiscScalars<'a> {
    pub(super) weight: i32,
    pub(super) combat_level: i32,
    pub(super) camera_yaw: i32,
    pub(super) camera_pitch: i32,
    pub(super) self_slot: i32,
    pub(super) trade_offer_open: bool,
    pub(super) trade_confirm_open: bool,
    pub(super) trade_partner: Option<&'a str>,
    pub(super) trade_accept_id: i32,
    pub(super) trade_decline_id: i32,
    pub(super) shop_open: bool,
}

/// The frame's precomputed snapshot scalar facts.
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) struct SnapshotScalars<'a> {
    pub(super) inv_bank: InvBankScalars,
    pub(super) chat_run: ChatRunScalars<'a>,
    pub(super) trade_misc: TradeMiscScalars<'a>,
}

/// Precompute the frame's snapshot scalar facts.
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_scalars<'a>(
    snapshot: Option<&'a GameSnapshot>,
    modals: Option<&'a api::snapshot::ModalView>,
    local: Option<&'a api::snapshot::LocalPlayerView>,
) -> SnapshotScalars<'a> {
    SnapshotScalars {
        inv_bank: build_inv_bank_scalars(snapshot),
        chat_run: build_chat_run_scalars(snapshot, modals),
        trade_misc: build_trade_misc_scalars(snapshot, local),
    }
}

/// Inventory/bank/scene scalars from the snapshot.
#[cfg(any(feature = "js", feature = "luau"))]
fn build_inv_bank_scalars(snapshot: Option<&GameSnapshot>) -> InvBankScalars {
    InvBankScalars {
        inv_size: snapshot.map_or(0, |s| s.inventory_size()),
        bank_open: snapshot.is_some_and(|s| s.bank_component_id() != -1),
        bank_loaded: snapshot.is_some_and(GameSnapshot::bank_loaded),
        bank_generation: snapshot.map_or(0, GameSnapshot::bank_session_generation),
        count_dialog_open: snapshot.is_some_and(GameSnapshot::count_dialog_open),
        bank_note_on: snapshot
            .and_then(|s| s.bank_note_controls())
            .map(|c| c.on_component_id)
            .unwrap_or(-1),
        bank_note_off: snapshot
            .and_then(|s| s.bank_note_controls())
            .map(|c| c.off_component_id)
            .unwrap_or(-1),
        scene_state: snapshot.map_or(0, |s| s.scene_state()),
    }
}

/// Chat/run/modal scalars from the snapshot and its modal view.
#[cfg(any(feature = "js", feature = "luau"))]
fn build_chat_run_scalars<'a>(
    snapshot: Option<&'a GameSnapshot>,
    modals: Option<&'a api::snapshot::ModalView>,
) -> ChatRunScalars<'a> {
    ChatRunScalars {
        chat_open: modals.is_some_and(|m| m.chat != -1),
        chat_continue: snapshot.is_some_and(|s| s.chat_continue_component_id() != -1),
        chat_text: snapshot.and_then(|s| s.chat()),
        side_tab: snapshot.map(|s| s.active_side_tab()).unwrap_or(-1),
        run_energy: snapshot.map(|s| s.runenergy()).unwrap_or(0),
        run_enabled: snapshot.is_some_and(|s| api::snapshot::ReadContext::new(s).varp(173) != 0),
        retaliate_enabled: snapshot
            .is_some_and(|s| api::snapshot::ReadContext::new(s).varp(172) == 0),
        main_modal_id: modals.map(|m| m.main).unwrap_or(-1),
        chat_modal_id: modals.map(|m| m.chat).unwrap_or(-1),
    }
}

/// Trade/camera/misc scalars from the snapshot and the local player.
#[cfg(any(feature = "js", feature = "luau"))]
fn build_trade_misc_scalars<'a>(
    snapshot: Option<&'a GameSnapshot>,
    local: Option<&'a api::snapshot::LocalPlayerView>,
) -> TradeMiscScalars<'a> {
    TradeMiscScalars {
        weight: local.map(|lp| lp.weight).unwrap_or(0),
        combat_level: local.map(|lp| lp.player.combat_level).unwrap_or(0),
        camera_yaw: snapshot.map(|s| s.camera().orbit_yaw).unwrap_or(0),
        camera_pitch: snapshot.map(|s| s.camera().orbit_pitch).unwrap_or(0),
        self_slot: snapshot.map(|s| s.self_slot()).unwrap_or(-1),
        trade_offer_open: snapshot.is_some_and(|s| s.trade().offer_open),
        trade_confirm_open: snapshot.is_some_and(|s| s.trade().confirm_open),
        trade_partner: snapshot.and_then(|s| s.trade().partner.as_deref()),
        trade_accept_id: snapshot
            .map(|s| s.trade().accept_component_id)
            .unwrap_or(-1),
        trade_decline_id: snapshot
            .map(|s| s.trade().decline_component_id)
            .unwrap_or(-1),
        shop_open: snapshot.is_some_and(|s| s.shop().open),
    }
}

/// Assemble the frame's `NativeFactsInput` from the precomputed rows and
/// the owned stores.
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_native_facts<'a>(
    input: &'a SnapshotShortsInput<'a>,
    rows: &'a SnapshotRows<'a>,
    stores: &'a SnapshotOwnedStores,
    widget_facts: &'a [WidgetFactInput<'a>],
) -> NativeFactsInput<'a> {
    let snapshot = input.snapshot;
    let packs = native_pack_rows(snapshot, rows);
    NativeFactsInput {
        stats_ready: snapshot.is_some_and(GameSnapshot::stats_ready),
        inv_ready: snapshot.is_some_and(GameSnapshot::inventory_ready),
        bank_side_ready: bank_side_ready(snapshot),
        self_chat: snapshot.and_then(GameSnapshot::local_overhead_text),
        hint_tile: hint_tile_wire(snapshot),
        retaliate_controls: retaliate_controls_wire(snapshot),
        quest_statuses: packs.quest_statuses,
        main_modal_texts: rows.misc.main_modal_texts,
        puzzle_board: puzzle_board_facts(snapshot, &rows.items.puzzle_board_items_store),
        npc_boxes: input.npc_boxes,
        shop_player: packs.shop_player,
        main_make: packs.main_make,
        bank_approaches: Some(&stores.bank_approaches),
        walk_outcome_seq: input.walk_outcome.seq,
        walk_outcome_generation: input.walk_outcome.generation,
        walk_outcome_failed: input.walk_outcome.failed,
        walk_outcome_x: input.walk_outcome.x,
        walk_outcome_z: input.walk_outcome.z,
        walk_outcome_level: input.walk_outcome.level,
        walk_outcome_radius: input.walk_outcome.radius,
        walk_outcome_allow_teleports: input.walk_outcome.allow_teleports,
        walk_outcome_request_id: input.walk_outcome.request_id,
        walk_outcome_blocked: input.walk_outcome.blocked,
        walk_outcome_no_path: input.walk_outcome.no_path,
        walk_remaining_request_id: input.walk_outcome.remaining_request_id,
        walk_remaining: input.walk_outcome.remaining,
        door_crossing: input.door_crossing,
        walk_missing_carry: input.walk_missing_carry,
        route_inspect: build_route_inspect(&input.inspect, &rows.latest_hops, &rows.prev_hops),
        collision: Some(build_collision_view(snapshot)),
        bank_selection: input.bank_selection,
        self_anim: Some(rows.local.map_or(-1, |lp| lp.player.actor.animation)),
        local_player_moving: rows.local.map(|lp| lp.player.actor.moving),
        api_gather: None,
        api_gather_outcome: None,
        api_combat: None,
        api_combat_outcome: None,
        api_progress: None,
        bank_snapshot_generation: Some(bank_snapshot_generation_wire(snapshot)),
        projectiles: snapshot.map(|s| s.projectiles()),
        chat_page_fingerprint: chat_page_fingerprint_wire(snapshot),
        local_attack_marks: local_attack_marks_wire(snapshot),
        side_modal_id: Some(rows.modals.map_or(-1, |m| m.side)),
        client_adapter: client_adapter_facts(snapshot, widget_facts, &rows.misc.menu_entries),
        seat_page: None,
        taking_damage: snapshot.map(GameSnapshot::taking_damage),
        guardian_active_event: input.guardian_active_event,
    }
}

/// The frame's decoded row sets the native facts post: quest statuses, the
/// shop-side player pack and the main-make rows.
#[cfg(any(feature = "js", feature = "luau"))]
struct NativePackRows<'a> {
    quest_statuses: Option<&'a [QuestStatusInput<'a>]>,
    shop_player: Option<&'a [ItemRowInput<'a>]>,
    main_make: Option<&'a [ItemRowInput<'a>]>,
}

/// The decoded row sets from the snapshot and the precomputed rows: each is
/// `None` when the frame did not decode the rows it posts.
#[cfg(any(feature = "js", feature = "luau"))]
fn native_pack_rows<'a>(
    snapshot: Option<&'a GameSnapshot>,
    rows: &'a SnapshotRows<'a>,
) -> NativePackRows<'a> {
    NativePackRows {
        quest_statuses: snapshot
            .filter(|s| s.quest_statuses_available())
            .map(|_| rows.misc.quest_statuses.as_slice()),
        // `None` = the shop side interface's player pack was not decoded: the
        // Sell path fails closed rather than acting on an empty stand-in.
        shop_player: snapshot
            .filter(|s| s.shop().player_available)
            .map(|_| rows.items.shop_player_rows.as_slice()),
        // Always decoded when a snapshot exists: empty means no Make TYPE_INV
        // on the open main modal, not an unpublished field.
        main_make: snapshot.map(|_| rows.items.main_make_rows.as_slice()),
    }
}

/// The puzzle-board facts from the snapshot and the board's owned item rows.
#[cfg(any(feature = "js", feature = "luau"))]
fn puzzle_board_facts<'a>(
    snapshot: Option<&'a GameSnapshot>,
    board_items: &'a [ItemRowInput<'a>],
) -> Option<script::native::snapshot_source::PuzzleBoardInput<'a>> {
    snapshot.map(|s| {
        let board = s.puzzle_board();
        script::native::snapshot_source::PuzzleBoardInput {
            component_id: board.component_id,
            size: board.size,
            items: board_items,
            generation: board.generation,
        }
    })
}

/// The page fingerprint the native chat page hashes, `0` when no snapshot.
#[cfg(any(feature = "js", feature = "luau"))]
fn chat_page_fingerprint_wire(snapshot: Option<&GameSnapshot>) -> u64 {
    snapshot.map_or(0, |s| {
        api::snapshot::chat_page_fingerprint(s.chat_modal_texts(), chat_option_fingerprints(s))
    })
}

/// The client-adapter facts from the snapshot, the widget facts and the menu
/// entries, when a snapshot is present.
#[cfg(any(feature = "js", feature = "luau"))]
fn client_adapter_facts<'a>(
    snapshot: Option<&'a GameSnapshot>,
    widget_facts: &'a [WidgetFactInput<'a>],
    menu_entries: &'a [&'a str],
) -> Option<ClientAdapterFactsInput<'a>> {
    snapshot.map(|s| build_client_adapter(s, widget_facts, menu_entries))
}

/// Whether the bank-side interface is live: a bank component is open, the side
/// modal is present and the bank-side pack is ready.
#[cfg(any(feature = "js", feature = "luau"))]
fn bank_side_ready(snapshot: Option<&GameSnapshot>) -> bool {
    snapshot
        .is_some_and(|s| s.bank_component_id() != -1 && s.modals().side >= 0 && s.bank_side_ready())
}

/// The hint tile as a wire `(x, z)` pair, when the snapshot decoded one.
#[cfg(any(feature = "js", feature = "luau"))]
fn hint_tile_wire(snapshot: Option<&GameSnapshot>) -> Option<(i32, i32)> {
    snapshot
        .and_then(GameSnapshot::hint_tile)
        .map(|tile| (tile.x, tile.z))
}

/// The retaliate on/off component ids as a wire pair, when decoded.
#[cfg(any(feature = "js", feature = "luau"))]
fn retaliate_controls_wire(snapshot: Option<&GameSnapshot>) -> Option<(i32, i32)> {
    snapshot
        .and_then(GameSnapshot::retaliate_controls)
        .map(|controls| (controls.on_component_id, controls.off_component_id))
}

/// The bank snapshot packet generation as a wire `i64`, `-1` when closed.
#[cfg(any(feature = "js", feature = "luau"))]
fn bank_snapshot_generation_wire(snapshot: Option<&GameSnapshot>) -> i64 {
    snapshot
        .and_then(GameSnapshot::bank_snapshot_generation)
        .map_or(-1, |generation| generation as i64)
}

/// The local attack marks as a wire integer, `0` when none are set.
#[cfg(any(feature = "js", feature = "luau"))]
fn local_attack_marks_wire(snapshot: Option<&GameSnapshot>) -> u64 {
    snapshot
        .and_then(GameSnapshot::local_attack_marks)
        .map_or(0, api::snapshot::AttackMarks::to_wire)
}

/// The chat-option `(component id, text)` pairs the page fingerprint hashes.
#[cfg(any(feature = "js", feature = "luau"))]
fn chat_option_fingerprints<'a>(s: &'a GameSnapshot) -> impl Iterator<Item = (i32, &'a str)> + 'a {
    s.chat_options()
        .iter()
        .map(|option| (option.component_id, option.text.as_str()))
}
