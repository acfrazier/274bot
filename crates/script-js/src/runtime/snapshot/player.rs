//! The player fields: the self target and widgets, the quest and NPC boxes, the chat, the
//! hint and retaliate controls, the equipment, the player flags, the modals, the client
//! adapter facts and the tail lists.

use super::client::{client_adapter_facts_object, closed_puzzle_board, puzzle_board_object};
use super::fields::*;
use super::rows::{
    chat_line_array, chat_option_array, combat_style_array, make_product_array, npc_box_array,
    quest_status_array, row_array, side_tab_iface_array, varp_array, widget_text_array,
};
use crate::js_engine::Scope;
use crate::materialize::js_values::js_string;

pub(super) fn fill_self_target_widgets<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_self_target_kind() || snap.has_self_target_index() {
        set_num(
            scope,
            &fill.obj,
            "self_target_kind",
            snap.self_target_kind() as f64,
        )?;
        set_num(
            scope,
            &fill.obj,
            "self_target_index",
            snap.self_target_index() as f64,
        )?;
    } else if !fill.had {
        set_num(scope, &fill.obj, "self_target_kind", 0.0)?;
        set_num(scope, &fill.obj, "self_target_index", -1.0)?;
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

pub(super) fn fill_quest_statuses<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_quest_statuses_available() {
        if snap.quest_statuses_available() {
            set(
                scope,
                &fill.obj,
                "quest_statuses",
                quest_status_array(scope, snap.quest_statuses())?,
            )?;
        } else {
            set(scope, &fill.obj, "quest_statuses", fill.none.clone())?;
        }
    } else if snap.has_quest_statuses() {
        set(
            scope,
            &fill.obj,
            "quest_statuses",
            quest_status_array(scope, snap.quest_statuses())?,
        )?;
    } else if !fill.had {
        set(scope, &fill.obj, "quest_statuses", fill.none.clone())?;
    }
    Ok(())
}

pub(super) fn fill_npc_boxes<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_npc_boxes_available() {
        if snap.npc_boxes_available() {
            set(
                scope,
                &fill.obj,
                "npc_boxes",
                npc_box_array(scope, snap.npc_boxes())?,
            )?;
        } else {
            set(scope, &fill.obj, "npc_boxes", fill.none.clone())?;
        }
    } else if snap.has_npc_boxes() {
        set(
            scope,
            &fill.obj,
            "npc_boxes",
            npc_box_array(scope, snap.npc_boxes())?,
        )?;
    } else if !fill.had {
        set(scope, &fill.obj, "npc_boxes", fill.none.clone())?;
    }
    Ok(())
}

pub(super) fn fill_chat_hint<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "self_chat",
        snap.has_self_chat(),
        Absent::Null,
        |s| match snap.self_chat() {
            Some("") | None => Ok(s.null()),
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
                let tile = s
                    .new_object()
                    .map_err(|_| "js object allocation failed".to_string())?;
                set_num(s, &tile, "x", x as f64)?;
                set_num(s, &tile, "z", z as f64)?;
                Ok(tile.into_val())
            }
            None => Ok(s.null()),
        },
    )
}

pub(super) fn fill_retaliate_hold<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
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
                let controls = s
                    .new_object()
                    .map_err(|_| "js object allocation failed".to_string())?;
                set_num(s, &controls, "onComId", on as f64)?;
                set_num(s, &controls, "offComId", off as f64)?;
                Ok(controls.into_val())
            }
            None => Ok(s.null()),
        },
    )?;
    put(scope, fill, "hold", snap.has_hold(), Absent::Falsy, |s| {
        Ok(s.bool(snap.hold()))
    })
}

pub(super) fn fill_equipment_chat<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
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
        |s| Ok(s.bool(snap.chat_open())),
    )?;
    put(
        scope,
        fill,
        "chat_continue",
        snap.has_chat_continue(),
        Absent::Falsy,
        |s| Ok(s.bool(snap.chat_continue())),
    )?;
    put(
        scope,
        fill,
        "chat_text",
        snap.has_chat_text(),
        Absent::Null,
        |s| match snap.chat_text() {
            Some("") | None => Ok(s.null()),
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

pub(super) fn fill_chat_tail<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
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

pub(super) fn fill_player_flags_a<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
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
        |s| Ok(s.bool(snap.run_enabled())),
    )?;
    put(
        scope,
        fill,
        "retaliate_enabled",
        snap.has_retaliate_enabled(),
        Absent::Falsy,
        |s| Ok(s.bool(snap.retaliate_enabled())),
    )?;
    put(
        scope,
        fill,
        "my_name",
        snap.has_my_name(),
        Absent::Null,
        |s| match snap.my_name() {
            Some("") | None => Ok(s.null()),
            Some(name) => js_string(s, name),
        },
    )
}

pub(super) fn fill_player_flags_b<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "in_combat",
        snap.has_in_combat(),
        Absent::Falsy,
        |s| Ok(s.bool(snap.in_combat())),
    )?;
    put(
        scope,
        fill,
        "animating",
        snap.has_animating(),
        Absent::Falsy,
        |s| Ok(s.bool(snap.animating())),
    )?;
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

/// Omitted modal text keeps the page's last pair, and on a first post writes no property.
pub(super) fn fill_main_modal<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_main_modal_texts() {
        if let Some(pair) = snap.main_modal_texts() {
            let modal = scope
                .new_object()
                .map_err(|_| "js object allocation failed".to_string())?;
            set_num(scope, &modal, "root", pair.root() as f64)?;
            let lines = pair.texts();
            let texts = scope
                .new_array()
                .map_err(|_| "js array allocation failed".to_string())?;
            for (i, line) in lines.into_iter().flat_map(|lines| lines.iter()).enumerate() {
                push_index(scope, &texts, i, js_string(scope, line)?)?;
            }
            set(scope, &modal, "texts", texts.into_val())?;
            set(scope, &fill.obj, "main_modal_texts", modal.into_val())?;
        }
    }
    Ok(())
}

pub(super) fn fill_client_adapter<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if let Some(facts) = snap.client_adapter() {
        set(
            scope,
            &fill.obj,
            "client_adapter",
            client_adapter_facts_object(scope, facts)?,
        )?;
    }
    Ok(())
}

pub(super) fn fill_puzzle_board<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_puzzle_board() {
        set(
            scope,
            &fill.obj,
            "puzzle_board",
            puzzle_board_object(scope, snap.puzzle_board())?,
        )?;
        set_num(
            scope,
            &fill.obj,
            "puzzle_board_generation",
            snap.puzzle_board_generation() as f64,
        )?;
    } else if !fill.had {
        set(
            scope,
            &fill.obj,
            "puzzle_board",
            closed_puzzle_board(scope)?,
        )?;
        set_num(scope, &fill.obj, "puzzle_board_generation", 0.0)?;
    }
    Ok(())
}

pub(super) fn fill_player_tail<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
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

pub(super) fn fill_tail_a<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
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

pub(super) fn fill_tail_b<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if let Some(side_modal_id) = snap.side_modal_id() {
        set_num(scope, &fill.obj, "side_modal_id", side_modal_id as f64)?;
    } else if !fill.had {
        set_num(scope, &fill.obj, "side_modal_id", -1.0)?;
    }
    if let Some(taking_damage) = snap.taking_damage() {
        set_bool(scope, &fill.obj, "taking_damage", taking_damage)?;
    } else if !fill.had {
        set_bool(scope, &fill.obj, "taking_damage", false)?;
    }
    Ok(())
}
