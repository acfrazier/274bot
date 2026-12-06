//! Masked root-`Snapshot` child encoding: every string, sub-table and
//! vector is written before the root table's own start, in the exact wire
//! order the monolithic encoder used, so string dedup and buffer layout
//! stay byte-identical.

use super::snapshot_phases::SnapshotChildren;
use super::*;
use flatbuffers::{ForwardsUOffset, Vector};

/// One vector of row offsets: the offset vector and the FlatBuffer vector
/// built in one pass.
fn rows_vector_off<'b, T, O>(
    b: &mut FlatBufferBuilder<'b>,
    rows: &[T],
    row_off: impl Fn(&mut FlatBufferBuilder<'b>, &T) -> WIPOffset<O>,
) -> WIPOffset<Vector<'b, ForwardsUOffset<O>>> {
    let offs: Vec<WIPOffset<O>> = rows.iter().map(|r| row_off(b, r)).collect();
    b.create_vector(&offs)
}

/// One masked vector of row offsets: `None` when the field is masked out.
fn masked_rows_off<'b, T, O>(
    b: &mut FlatBufferBuilder<'b>,
    enabled: bool,
    rows: &[T],
    row_off: impl Fn(&mut FlatBufferBuilder<'b>, &T) -> WIPOffset<O>,
) -> Option<WIPOffset<Vector<'b, ForwardsUOffset<O>>>> {
    if !enabled {
        return None;
    }
    Some(rows_vector_off(b, rows, row_off))
}

/// One masked optional vector of row offsets (a native fact that may be
/// absent): `None` when masked out or when the fact was not supplied.
fn masked_rows_option_off<'b, T, O>(
    b: &mut FlatBufferBuilder<'b>,
    enabled: bool,
    rows: Option<&[T]>,
    row_off: impl Fn(&mut FlatBufferBuilder<'b>, &T) -> WIPOffset<O>,
) -> Option<WIPOffset<Vector<'b, ForwardsUOffset<O>>>> {
    if !enabled {
        return None;
    }
    rows.map(|rows| rows_vector_off(b, rows, row_off))
}

/// One masked string: an absent value posts as the empty string.
fn masked_string_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    enabled: bool,
    value: Option<&str>,
) -> Option<WIPOffset<&'b str>> {
    if !enabled {
        return None;
    }
    Some(b.create_string(value.unwrap_or("")))
}

fn entity_vector_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    entities: &[SceneEntityInput<'_>],
) -> WIPOffset<Vector<'b, ForwardsUOffset<SceneEntity<'b>>>> {
    let offs = entities
        .iter()
        .map(|e| scene_entity_off(b, e, None))
        .collect::<Vec<_>>();
    b.create_vector(&offs)
}

pub(super) fn fill_children_all<'b>(
    b: &mut FlatBufferBuilder<'b>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &mut SnapshotChildren<'b>,
) {
    fill_children_core_a(b, input, mask, children);
    fill_children_core_b(b, input, mask, children);
    fill_children_core_c(b, input, mask, children);
    fill_children_chat_vectors_a(b, input, mask, children);
    fill_children_chat_vectors_b(b, input, mask, children);
    fill_children_chat_strings(b, input, native, mask, children);
    fill_children_trade_rows(b, input, native, mask, children);
    fill_children_tables(b, input, native, mask, children);
    fill_children_modals_a(b, input, native, mask, children);
    fill_children_modals_b(b, input, native, mask, children);
    fill_children_inspect(b, native, mask, children);
    fill_children_native_facts(b, input, native, mask, children);
}

fn fill_children_core_a<'b>(
    b: &mut FlatBufferBuilder<'b>,
    input: &SnapshotInput<'_>,
    mask: &DeltaMask,
    children: &mut SnapshotChildren<'b>,
) {
    children.here_off = if mask.here {
        input.here.map(|h| tile_off(b, h))
    } else {
        None
    };
    children.inv_off = masked_rows_off(b, mask.inv, input.inv, |bb, r| row_off(bb, r));
    children.stats_off = masked_rows_off(b, mask.stats, input.stats, |bb, s| stat_off(bb, s));
    children.booths_off = masked_rows_off(b, mask.booths, input.booths, |bb, t| booth_off(bb, *t));
}

fn fill_children_core_b<'b>(
    b: &mut FlatBufferBuilder<'b>,
    input: &SnapshotInput<'_>,
    mask: &DeltaMask,
    children: &mut SnapshotChildren<'b>,
) {
    children.banks_off = masked_rows_off(b, mask.banks, input.banks, |bb, s| bank_stand_off(bb, s));
    children.bank_off = masked_rows_off(b, mask.bank, input.bank, |bb, r| row_off(bb, r));
    children.bank_side_off =
        masked_rows_off(b, mask.bank_side, input.bank_side, |bb, r| row_off(bb, r));
    children.npcs_off = if mask.npcs {
        Some(entity_vector_off(b, input.npcs))
    } else {
        None
    };
    children.locs_off = if mask.locs {
        Some(entity_vector_off(b, input.locs))
    } else {
        None
    };
}

fn fill_children_core_c<'b>(
    b: &mut FlatBufferBuilder<'b>,
    input: &SnapshotInput<'_>,
    mask: &DeltaMask,
    children: &mut SnapshotChildren<'b>,
) {
    children.players_off = if mask.players {
        Some(entity_vector_off(b, input.players))
    } else {
        None
    };
    children.ground_off = if mask.ground {
        let offs = input
            .ground
            .iter()
            .map(|item| scene_entity_off(b, &item.entity, Some(item.count)))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    children.equipment_off =
        masked_rows_off(b, mask.equipment, input.equipment, |bb, r| row_off(bb, r));
    children.chat_text_off = masked_string_off(b, mask.chat_text, input.chat_text);
}

fn fill_children_chat_vectors_a<'b>(
    b: &mut FlatBufferBuilder<'b>,
    input: &SnapshotInput<'_>,
    mask: &DeltaMask,
    children: &mut SnapshotChildren<'b>,
) {
    children.chat_options_off =
        masked_rows_off(b, mask.chat_options, input.chat_options, |bb, o| {
            chat_option_off(bb, o)
        });
    children.make_products_off =
        masked_rows_off(b, mask.make_products, input.make_products, |bb, p| {
            make_product_off(bb, p)
        });
    children.varps_off = masked_rows_off(b, mask.varps, input.varps, |bb, v| varp_off(bb, v));
    children.combat_styles_off =
        masked_rows_off(b, mask.combat_styles, input.combat_styles, |bb, c| {
            combat_style_off(bb, c)
        });
}

fn fill_children_chat_vectors_b<'b>(
    b: &mut FlatBufferBuilder<'b>,
    input: &SnapshotInput<'_>,
    mask: &DeltaMask,
    children: &mut SnapshotChildren<'b>,
) {
    children.side_tab_ifaces_off =
        masked_rows_off(b, mask.side_tab_ifaces, input.side_tab_ifaces, |bb, t| {
            side_tab_iface_off(bb, *t)
        });
    children.spell_buttons_off =
        masked_rows_off(b, mask.spell_buttons, input.spell_buttons, |bb, c| {
            combat_style_off(bb, c)
        });
    children.chat_lines_off = masked_rows_off(b, mask.chat_lines, input.chat_lines, |bb, l| {
        chat_line_off(bb, l)
    });
    children.nearest_booth_table_off = if mask.nearest_booth {
        input
            .nearest_booth
            .as_ref()
            .map(|nb| nearest_booth_table_off(b, nb))
    } else {
        None
    };
}

fn fill_children_chat_strings<'b>(
    b: &mut FlatBufferBuilder<'b>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &mut SnapshotChildren<'b>,
) {
    children.my_name_off = masked_string_off(b, mask.my_name, input.my_name);
    children.trade_partner_off = masked_string_off(b, mask.trade_partner, input.trade_partner);
    children.guardian_active_event_off = if mask.guardian_active_event {
        native
            .guardian_active_event
            .map(|event| b.create_string(event))
    } else {
        None
    };
}

fn fill_children_trade_rows<'b>(
    b: &mut FlatBufferBuilder<'b>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &mut SnapshotChildren<'b>,
) {
    children.trade_mine_off =
        masked_rows_off(b, mask.trade_mine, input.trade_mine, |bb, r| row_off(bb, r));
    children.trade_theirs_off =
        masked_rows_off(b, mask.trade_theirs, input.trade_theirs, |bb, r| {
            row_off(bb, r)
        });
    children.trade_side_off =
        masked_rows_off(b, mask.trade_side, input.trade_side, |bb, r| row_off(bb, r));
    children.shop_stock_off =
        masked_rows_off(b, mask.shop_stock, input.shop_stock, |bb, r| row_off(bb, r));
    children.shop_player_off =
        masked_rows_option_off(b, mask.shop_player, native.shop_player, |bb, r| {
            row_off(bb, r)
        });
    children.main_make_off =
        masked_rows_option_off(b, mask.main_make, native.main_make, |bb, r| row_off(bb, r));
}

fn fill_children_tables<'b>(
    b: &mut FlatBufferBuilder<'b>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &mut SnapshotChildren<'b>,
) {
    children.reach_table_off = if mask.reach {
        Some(reach_off(b, &input.reach))
    } else {
        None
    };
    children.collision_table_off = if mask.collision {
        native.collision.map(|c| collision_off(b, &c))
    } else {
        None
    };
    // The main modal's paired text walk. ONE table: when it is written both
    // inner slots are written, and an empty `texts` stays `[]` (a supplied
    // walk of a closed or text-less modal). The table is absent only when
    // the native fact was not supplied — that omits the slot, which is not
    // an observed close.
    children.main_modal_texts_off = if mask.main_modal_texts {
        native
            .main_modal_texts
            .map(|pair| main_modal_texts_off(b, &pair))
    } else {
        None
    };
}

fn fill_children_modals_a<'b>(
    b: &mut FlatBufferBuilder<'b>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &mut SnapshotChildren<'b>,
) {
    children.client_adapter_off = if mask.client_adapter {
        native
            .client_adapter
            .map(|facts| client_adapter_off(b, &facts))
    } else {
        None
    };
    // The open puzzle board. ONE table carrying the identity, the slot count
    // and the rows; all three inner slots are always written, so a present
    // board can never be half-posted. The table is absent only when the
    // native fact was not supplied — that omits both Snapshot slots (a delta
    // keep), which is not an observed close.
    children.puzzle_board_slot = if mask.puzzle_board {
        native
            .puzzle_board
            .map(|board| (puzzle_board_off(b, &board), board.generation))
    } else {
        None
    };
    // Slot 68 co-posts with the pair (a text-only change still carries the
    // id those lines belong to). A present table's root wins over
    // `input.main_modal_id` — the co-posted integer must be the root the
    // lines were walked from, so the page can never read one root's lines
    // beside another root's id. Never `-1` merely because `texts` is empty.
    children.main_modal_id_slot = if mask.main_modal_texts {
        Some(
            native
                .main_modal_texts
                .map_or(input.main_modal_id, |pair| pair.root),
        )
    } else if mask.main_modal_id {
        Some(input.main_modal_id)
    } else {
        None
    };
    children.widgets_off = masked_rows_off(b, mask.widgets, input.widgets, |bb, w| {
        widget_text_off(bb, w)
    });
}

fn fill_children_modals_b<'b>(
    b: &mut FlatBufferBuilder<'b>,
    _input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &mut SnapshotChildren<'b>,
) {
    children.self_chat_off = masked_string_off(b, mask.self_chat, native.self_chat);
    children.quest_statuses_off =
        masked_rows_option_off(b, mask.quest_statuses, native.quest_statuses, |bb, q| {
            quest_status_off(bb, q)
        });
    children.npc_boxes_off =
        masked_rows_option_off(b, mask.npc_boxes, native.npc_boxes, |bb, row| {
            npc_box_off(bb, row)
        });
    children.bank_approaches_off = masked_rows_option_off(
        b,
        mask.bank_approaches,
        native.bank_approaches,
        |bb, row| bank_approach_off(bb, row),
    );
    // The walk outcome's own family: the carry vector is built and pushed with
    // it, never on its own. The rows are always supplied, so an empty vector
    // posts as a present clear and the family never omits one.
    children.walk_missing_carry_off = if mask.walk_outcome {
        let offs = native
            .walk_missing_carry
            .iter()
            .map(|row| carry_off(b, row))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
}

fn fill_children_inspect<'b>(
    b: &mut FlatBufferBuilder<'b>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &mut SnapshotChildren<'b>,
) {
    children.inspect_reason_off = if mask.route_inspect {
        Some(b.create_string(native.route_inspect.latest.reason.unwrap_or("")))
    } else {
        None
    };
    children.inspect_prev_reason_off = if mask.route_inspect {
        Some(b.create_string(native.route_inspect.prev.reason.unwrap_or("")))
    } else {
        None
    };
    children.inspect_terminal_off = if mask.route_inspect {
        native
            .route_inspect
            .latest
            .terminal
            .map(|tile| tile_off(b, tile))
    } else {
        None
    };
    children.inspect_prev_terminal_off = if mask.route_inspect {
        native
            .route_inspect
            .prev
            .terminal
            .map(|tile| tile_off(b, tile))
    } else {
        None
    };
    children.inspect_hops_off = if mask.route_inspect {
        let offs = native
            .route_inspect
            .latest
            .hops
            .iter()
            .map(|hop| inspect_hop_off(b, hop))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    children.inspect_prev_hops_off = if mask.route_inspect {
        let offs = native
            .route_inspect
            .prev
            .hops
            .iter()
            .map(|hop| inspect_hop_off(b, hop))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
}

fn fill_children_native_facts<'b>(
    b: &mut FlatBufferBuilder<'b>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &mut SnapshotChildren<'b>,
) {
    // The live page posts an explicit request-id-zero table on keyframes and
    // A progress page is present only when supplied and changed. Unlike the
    // live Gatherer page, there is no request-id-zero clear table.
    children.api_progress_slot = if mask.api_progress {
        native.api_progress.map(|page| api_progress_off(b, page))
    } else {
        None
    };
    children.seat_page_slots = if mask.seat_page {
        native.seat_page.map(|page| {
            let (live, results) =
                seat_page_vectors_off(b, page).expect("seat page validated before encoding");
            (live, results, page.mirror_revokes_consumed())
        })
    } else {
        None
    };
    children.projectiles_off = if mask.projectiles {
        native.projectiles.map(|rows| {
            let mut offsets = [WIPOffset::new(0); MAX_PROJECTILES_PER_SNAPSHOT];
            let mut len = 0;
            for projectile in local_target_projectiles(rows, input.self_slot) {
                offsets[len] = combat_projectile_off(b, projectile);
                len += 1;
            }
            b.create_vector(&offsets[..len])
        })
    } else {
        None
    };
    children.door_crossing_table_off = if mask.door_crossing {
        native
            .door_crossing
            .map(|crossing| door_crossing_off(b, crossing))
    } else {
        None
    };
}
