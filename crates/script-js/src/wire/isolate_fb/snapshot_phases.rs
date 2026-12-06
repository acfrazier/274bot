//! Masked root-`Snapshot` encoding, split into wire-order phases: every
//! child string, sub-table and vector is written before the root table's
//! own start, then the root fields are added, in the exact order the
//! monolithic encoder used.

use super::snapshot_children::fill_children_all;
use super::snapshot_table::add_table_all;
use super::*;
use flatbuffers::{DefaultAllocator, ForwardsUOffset, Vector};

pub(super) type SnapshotTable<'a, 'b> = SnapshotBuilder<'a, 'b, DefaultAllocator>;

/// Child strings, sub-tables and vectors for one masked snapshot. Written
/// in wire order so string dedup and buffer layout stay byte-identical to
/// the monolithic encoder; the root table consumes them after its start.
#[derive(Default)]
pub(super) struct SnapshotChildren<'b> {
    pub(super) here_off: Option<WIPOffset<Tile<'b>>>,
    pub(super) inv_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<Row<'b>>>>>,
    pub(super) stats_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<Stat<'b>>>>>,
    pub(super) booths_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<Booth<'b>>>>>,
    pub(super) banks_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<BankStand<'b>>>>>,
    pub(super) bank_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<Row<'b>>>>>,
    pub(super) bank_side_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<Row<'b>>>>>,
    pub(super) npcs_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<SceneEntity<'b>>>>>,
    pub(super) locs_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<SceneEntity<'b>>>>>,
    pub(super) players_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<SceneEntity<'b>>>>>,
    pub(super) ground_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<SceneEntity<'b>>>>>,
    pub(super) equipment_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<Row<'b>>>>>,
    pub(super) chat_text_off: Option<WIPOffset<&'b str>>,
    pub(super) chat_options_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<ChatOption<'b>>>>>,
    pub(super) make_products_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<MakeProduct<'b>>>>>,
    pub(super) varps_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<Varp<'b>>>>>,
    pub(super) combat_styles_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<CombatStyle<'b>>>>>,
    pub(super) side_tab_ifaces_off:
        Option<WIPOffset<Vector<'b, ForwardsUOffset<SideTabIface<'b>>>>>,
    pub(super) spell_buttons_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<CombatStyle<'b>>>>>,
    pub(super) chat_lines_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<ChatLine<'b>>>>>,
    pub(super) nearest_booth_table_off: Option<WIPOffset<NearestBooth<'b>>>,
    pub(super) my_name_off: Option<WIPOffset<&'b str>>,
    pub(super) trade_partner_off: Option<WIPOffset<&'b str>>,
    pub(super) guardian_active_event_off: Option<WIPOffset<&'b str>>,
    pub(super) trade_mine_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<Row<'b>>>>>,
    pub(super) trade_theirs_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<Row<'b>>>>>,
    pub(super) trade_side_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<Row<'b>>>>>,
    pub(super) shop_stock_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<Row<'b>>>>>,
    pub(super) shop_player_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<Row<'b>>>>>,
    pub(super) main_make_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<Row<'b>>>>>,
    pub(super) reach_table_off: Option<WIPOffset<Reach<'b>>>,
    pub(super) collision_table_off: Option<WIPOffset<Collision<'b>>>,
    pub(super) main_modal_texts_off: Option<WIPOffset<MainModalTexts<'b>>>,
    pub(super) client_adapter_off: Option<WIPOffset<ClientAdapterFacts<'b>>>,
    pub(super) puzzle_board_slot: Option<(WIPOffset<PuzzleBoard<'b>>, u64)>,
    pub(super) main_modal_id_slot: Option<i32>,
    pub(super) widgets_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<WidgetText<'b>>>>>,
    pub(super) self_chat_off: Option<WIPOffset<&'b str>>,
    pub(super) quest_statuses_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<QuestStatus<'b>>>>>,
    pub(super) npc_boxes_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<NpcBox<'b>>>>>,
    pub(super) bank_approaches_off:
        Option<WIPOffset<Vector<'b, ForwardsUOffset<BankApproach<'b>>>>>,
    pub(super) walk_missing_carry_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<Carry<'b>>>>>,
    pub(super) inspect_reason_off: Option<WIPOffset<&'b str>>,
    pub(super) inspect_prev_reason_off: Option<WIPOffset<&'b str>>,
    pub(super) inspect_terminal_off: Option<WIPOffset<Tile<'b>>>,
    pub(super) inspect_prev_terminal_off: Option<WIPOffset<Tile<'b>>>,
    pub(super) inspect_hops_off: Option<WIPOffset<Vector<'b, ForwardsUOffset<InspectHop<'b>>>>>,
    pub(super) inspect_prev_hops_off:
        Option<WIPOffset<Vector<'b, ForwardsUOffset<InspectHop<'b>>>>>,
    pub(super) api_progress_slot: Option<WIPOffset<ApiProgress<'b>>>,
    pub(super) seat_page_slots: Option<(SeatLiveVector<'b>, SeatResultVector<'b>, u64)>,
    pub(super) projectiles_off:
        Option<WIPOffset<Vector<'b, ForwardsUOffset<CombatProjectile<'b>>>>>,
    pub(super) door_crossing_table_off: Option<WIPOffset<DoorCrossing<'b>>>,
}

/// Encode `input` carrying exactly the masked fields (`tick` is always
/// carried).
pub(super) fn encode_snapshot_masked_into(
    b: &mut FlatBufferBuilder<'_>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
) {
    // Children (strings, sub-tables, vectors) are written before the root
    // table's own start — masked-in fields only.
    let mut children = SnapshotChildren::default();
    fill_children_all(b, input, native, mask, &mut children);
    let mut table = SnapshotBuilder::new(b);
    table.add_tick(input.tick);
    add_table_all(&mut table, input, native, mask, &children);
    table.add_canvas_width(SNAPSHOT_CANVAS_W);
    table.add_canvas_height(SNAPSHOT_CANVAS_H);
    let root = table.finish();
    b.finish(root, None);
}
