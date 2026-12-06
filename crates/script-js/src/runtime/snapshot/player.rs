//! The player fields: the self target and widgets, the quest and NPC boxes, the chat, the
//! hint and retaliate controls, the equipment, the player flags, the modals, the client
//! adapter facts and the tail lists.

use super::client::{client_adapter_facts_object, closed_puzzle_board, puzzle_board_object};
use super::fields::*;
use super::rows::{
    chat_line_array, chat_option_array, combat_style_array, make_product_array, npc_box_array,
    quest_status_array, row_array, side_tab_iface_array, varp_array, widget_text_array,
};
use crate::materialize::js_values::js_string;

/// The self target (kind and index) and the widget text rows.
pub(super) fn fill_self_target_widgets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_self_target_kind() || snap.has_self_target_index() {
        set_num(
            scope,
            fill.obj,
            "self_target_kind",
            snap.self_target_kind() as f64,
        )?;
        set_num(
            scope,
            fill.obj,
            "self_target_index",
            snap.self_target_index() as f64,
        )?;
    } else if !fill.had {
        set_num(scope, fill.obj, "self_target_kind", 0.0)?;
        set_num(scope, fill.obj, "self_target_index", -1.0)?;
    }
    put(
        scope,
        fill,
        "widgets",
        snap.has_widgets(),
        Absent::EmptyRows,
        |s| widget_text_array(s, snap.widgets()),
    )
}

/// The quest statuses: a carried list when available, the closed (null) value when not.
pub(super) fn fill_quest_statuses<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_quest_statuses_available() {
        if snap.quest_statuses_available() {
            let quests = quest_status_array(scope, snap.quest_statuses())?;
            set(scope, fill.obj, "quest_statuses", quests)?;
        } else {
            set(scope, fill.obj, "quest_statuses", fill.none)?;
        }
    } else if snap.has_quest_statuses() {
        // Accept buffers from the additive vector-only draft as available.
        let quests = quest_status_array(scope, snap.quest_statuses())?;
        set(scope, fill.obj, "quest_statuses", quests)?;
    } else if !fill.had {
        set(scope, fill.obj, "quest_statuses", fill.none)?;
    }
    Ok(())
}

/// The NPC boxes: a carried list when available, the closed (null) value when not.
pub(super) fn fill_npc_boxes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_npc_boxes_available() {
        if snap.npc_boxes_available() {
            let boxes = npc_box_array(scope, snap.npc_boxes())?;
            set(scope, fill.obj, "npc_boxes", boxes)?;
        } else {
            set(scope, fill.obj, "npc_boxes", fill.none)?;
        }
    } else if snap.has_npc_boxes() {
        // Accept buffers from an additive vector-only draft as available.
        let boxes = npc_box_array(scope, snap.npc_boxes())?;
        set(scope, fill.obj, "npc_boxes", boxes)?;
    } else if !fill.had {
        set(scope, fill.obj, "npc_boxes", fill.none)?;
    }
    Ok(())
}

/// The self chat line and the hint tile.
pub(super) fn fill_chat_hint<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "self_chat",
        snap.has_self_chat(),
        Absent::Null,
        |s| match snap.self_chat() {
            Some("") | None => Ok(v8::null(s).into()),
            Some(text) => js_string(s, text),
        },
    )?;
    put(
        scope,
        fill,
        "hint_tile",
        snap.has_hint_tile(),
        Absent::Null,
        |s| match snap.hint_tile() {
            Some((x, z)) => {
                let tile = v8::Object::new(s);
                set_num(s, tile, "x", x as f64)?;
                set_num(s, tile, "z", z as f64)?;
                Ok(tile.into())
            }
            None => Ok(v8::null(s).into()),
        },
    )
}

/// The retaliate controls and the hold flag.
pub(super) fn fill_retaliate_hold<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "retaliate_controls",
        snap.has_retaliate_controls(),
        Absent::Null,
        |s| match snap.retaliate_controls() {
            Some((on, off)) => {
                let controls = v8::Object::new(s);
                set_num(s, controls, "onComId", on as f64)?;
                set_num(s, controls, "offComId", off as f64)?;
                Ok(controls.into())
            }
            None => Ok(v8::null(s).into()),
        },
    )?;
    put(scope, fill, "hold", snap.has_hold(), Absent::Falsy, |s| {
        Ok(v8::Boolean::new(s, snap.hold()).into())
    })
}

/// The equipment rows and the chat panel's flags, text and options.
pub(super) fn fill_equipment_chat<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "equipment",
        snap.has_equipment(),
        Absent::EmptyRows,
        |s| row_array(s, snap.equipment()),
    )?;
    put(
        scope,
        fill,
        "chat_open",
        snap.has_chat_open(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.chat_open()).into()),
    )?;
    put(
        scope,
        fill,
        "chat_continue",
        snap.has_chat_continue(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.chat_continue()).into()),
    )?;
    put(
        scope,
        fill,
        "chat_text",
        snap.has_chat_text(),
        Absent::Null,
        |s| match snap.chat_text() {
            Some("") | None => Ok(v8::null(s).into()),
            Some(text) => js_string(s, text),
        },
    )?;
    put(
        scope,
        fill,
        "chat_options",
        snap.has_chat_options(),
        Absent::EmptyRows,
        |s| chat_option_array(s, snap.chat_options()),
    )
}

/// The side tab, the varps and the combat styles.
pub(super) fn fill_chat_tail<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "side_tab",
        snap.has_side_tab(),
        Absent::Num(-1.0),
        |s| Ok(num(s, snap.side_tab() as f64)),
    )?;
    put(
        scope,
        fill,
        "varps",
        snap.has_varps(),
        Absent::EmptyRows,
        |s| varp_array(s, snap.varps()),
    )?;
    put(
        scope,
        fill,
        "combat_styles",
        snap.has_combat_styles(),
        Absent::EmptyRows,
        |s| combat_style_array(s, snap.combat_styles()),
    )
}

/// The run and retaliate flags and the player's name.
pub(super) fn fill_player_flags_a<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "run_energy",
        snap.has_run_energy(),
        Absent::Num(0.0),
        |s| Ok(num(s, snap.run_energy() as f64)),
    )?;
    put(
        scope,
        fill,
        "run_enabled",
        snap.has_run_enabled(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.run_enabled()).into()),
    )?;
    put(
        scope,
        fill,
        "retaliate_enabled",
        snap.has_retaliate_enabled(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.retaliate_enabled()).into()),
    )?;
    put(
        scope,
        fill,
        "my_name",
        snap.has_my_name(),
        Absent::Null,
        |s| match snap.my_name() {
            Some("") | None => Ok(v8::null(s).into()),
            Some(name) => js_string(s, name),
        },
    )?;
    Ok(())
}

/// The combat flag, the animating flag, the local player's animation and the main modal id.
pub(super) fn fill_player_flags_b<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "in_combat",
        snap.has_in_combat(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.in_combat()).into()),
    )?;
    put(
        scope,
        fill,
        "animating",
        snap.has_animating(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.animating()).into()),
    )?;
    // The local player's primary animation id: frozen `reader.selfAnim()`,
    // and `Game.animating()` is `selfAnim() !== -1`.
    put(
        scope,
        fill,
        "self_anim",
        snap.has_self_anim(),
        Absent::Num(-1.0),
        |s| Ok(num(s, f64::from(snap.self_anim()))),
    )?;
    put(
        scope,
        fill,
        "main_modal_id",
        snap.has_main_modal_id(),
        Absent::Num(-1.0),
        |s| Ok(num(s, snap.main_modal_id() as f64)),
    )
}

/// The main modal's paired text walk. A present table is the walk (empty
/// `texts` stays `[]`: a closed modal, or an open one with no text). An
/// omitted slot is NOT a clear and NOT the closed object — it keeps the
/// page's last pair, and on a first post it writes no property at all.
pub(super) fn fill_main_modal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_main_modal_texts() {
        if let Some(pair) = snap.main_modal_texts() {
            let modal = v8::Object::new(scope);
            set_num(scope, modal, "root", pair.root() as f64)?;
            let lines = pair.texts();
            let texts = v8::Array::new(scope, lines.as_ref().map_or(0, |lines| lines.len()) as i32);
            for (i, line) in lines.into_iter().flat_map(|lines| lines.iter()).enumerate() {
                let line = js_string(scope, line)?;
                push_index(scope, texts, i, line)?;
            }
            set(scope, modal, "texts", texts.into())?;
            set(scope, fill.obj, "main_modal_texts", modal.into())?;
        }
    }
    Ok(())
}

/// The client adapter's facts, when the post carries them.
pub(super) fn fill_client_adapter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if let Some(facts) = snap.client_adapter() {
        let facts = client_adapter_facts_object(scope, facts)?;
        set(scope, fill.obj, "client_adapter", facts)?;
    }
    Ok(())
}

/// The open puzzle board. A present table is the observation — including
/// the closed `{-1, 0, []}` object, which is NOT an omitted slot. An
/// omitted slot keeps the page's last board (delta keep); on a keyframe
/// (`had` is false) an absent table fail-closes to the closed board plus
/// generation 0, the same class as the empty rows above, so a keyframe
/// can never leave the page without a board. The generation is written
/// only here, beside the table, and always with it.
pub(super) fn fill_puzzle_board<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_puzzle_board() {
        let board = puzzle_board_object(scope, snap.puzzle_board())?;
        set(scope, fill.obj, "puzzle_board", board)?;
        set_num(
            scope,
            fill.obj,
            "puzzle_board_generation",
            snap.puzzle_board_generation() as f64,
        )?;
    } else if !fill.had {
        let board = closed_puzzle_board(scope)?;
        set(scope, fill.obj, "puzzle_board", board)?;
        set_num(scope, fill.obj, "puzzle_board_generation", 0.0)?;
    }
    Ok(())
}

/// The player's tail fields, after the entities: the equipment and chat panel, the player flags,
/// the modals, the client adapter facts, the puzzle board and the tail lists.
pub(super) fn fill_player_tail<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    fill_equipment_chat(scope, fill, snap)?;
    fill_chat_tail(scope, fill, snap)?;
    fill_player_flags_a(scope, fill, snap)?;
    fill_player_flags_b(scope, fill, snap)?;
    fill_main_modal(scope, fill, snap)?;
    fill_client_adapter(scope, fill, snap)?;
    fill_puzzle_board(scope, fill, snap)?;
    fill_tail_a(scope, fill, snap)?;
    fill_tail_b(scope, fill, snap)
}

/// The chat modal id and the tail lists: make products, side tab interfaces, spell buttons
/// and chat lines.
pub(super) fn fill_tail_a<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "chat_modal_id",
        snap.has_chat_modal_id(),
        Absent::Num(-1.0),
        |s| Ok(num(s, snap.chat_modal_id() as f64)),
    )?;
    put(
        scope,
        fill,
        "make_products",
        snap.has_make_products(),
        Absent::EmptyRows,
        |s| make_product_array(s, snap.make_products()),
    )?;
    put(
        scope,
        fill,
        "side_tab_ifaces",
        snap.has_side_tab_ifaces(),
        Absent::EmptyRows,
        |s| side_tab_iface_array(s, snap.side_tab_ifaces()),
    )?;
    put(
        scope,
        fill,
        "spell_buttons",
        snap.has_spell_buttons(),
        Absent::EmptyRows,
        |s| combat_style_array(s, snap.spell_buttons()),
    )?;
    put(
        scope,
        fill,
        "chat_lines",
        snap.has_chat_lines(),
        Absent::EmptyRows,
        |s| chat_line_array(s, snap.chat_lines()),
    )
}

/// The side modal id and the taking-damage flag, which a keyframe defaults to -1 and false.
pub(super) fn fill_tail_b<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if let Some(side_modal_id) = snap.side_modal_id() {
        set_num(scope, fill.obj, "side_modal_id", side_modal_id as f64)?;
    } else if !fill.had {
        set_num(scope, fill.obj, "side_modal_id", -1.0)?;
    }
    if let Some(taking_damage) = snap.taking_damage() {
        set_bool(scope, fill.obj, "taking_damage", taking_damage)?;
    } else if !fill.had {
        set_bool(scope, fill.obj, "taking_damage", false)?;
    }
    Ok(())
}
