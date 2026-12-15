//! Argument and result conversion for the bindings. A function here shapes
//! values. It holds no host and cannot act (`design-r3.md` 7.4 rule T4).
//!
//! A Luau value becomes a Rust number only through the `integer` reader and
//! the fallback readers here. They match the value kinds; they never use the
//! numeric `FromLua` of `mlua`, which converts a numeric string
//! (ADR 0023 item 26).

mod combat;
mod completion;
mod interact;
mod items;
mod log;
mod output;
mod reads;
mod settings;
mod team;
mod values;

#[cfg(feature = "neural-combat")]
pub(crate) use combat::neural_request;
pub(crate) use combat::{combat_request, gather_settings};
pub(crate) use completion::completion;
#[cfg(feature = "neural-combat")]
pub(crate) use completion::neural_completion;
pub(crate) use interact::{
    acquire_args, bank_request, close_request, continue_dialog_request, deposit_request,
    dialog_answer_request, held_by_name_request, held_request, inspect_route_request,
    interface_button_request, loc_interact_request, loc_request, npc_request, obj_request,
    player_request, puzzle_move_request, set_note_mode_request, shop_buy_args,
    walk_nearest_bank_request, walk_request, withdraw_request,
};
pub(crate) use items::{
    bank_count_out, item_count_out, open_booth_request, open_stand_request, option_request,
    remove_request, use_on_loc_request, use_on_request, wear_request, withdraw_x_request,
};
pub(crate) use log::{log_line, stop_reason};
pub(crate) use output::{
    puzzle_board_out, quest_name, quest_paths_out, quest_status_out, route_result_out,
};
pub(crate) use reads::{
    free_slots_out, ground_out, item_rows_out, locs_out, npcs_out, stat_out, walkable_out,
};
pub(crate) use team::{
    team_get_out, team_join_plan, team_lead_request, team_leave_request, team_signal_request,
    team_state_out,
};
pub(crate) use values::{
    boolean_fallback, boolean_out, integer_out, key, number_fallback, setting_boolean,
    setting_number, setting_text, text_fallback, text_out, tile_out, unsigned_out, Args, Out,
    Refusal, Reply, WalkShape, MAX_ARGS, RAW_NEXT_KEY,
};
