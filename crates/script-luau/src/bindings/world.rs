//! World-scope Luau bindings: bank, interaction, inventory, equipment, dialog,
//! interface, route, puzzle, combat, gather and quest members. Split from
//! [`super::BINDINGS`] so the table's home module stays within the per-file
//! function budget.

use super::convert;
use super::convert::{Args, Out, Refusal, Reply};
use super::{Frame, Host};
use mlua::Lua;
use script::bank::request::BankSeatOperation;

pub(crate) fn bank_open_nearest(_lua: &Lua, host: Host<'_>, _args: &Args) -> Reply {
    Ok(Out::from(host.bank(convert::bank_request(
        BankSeatOperation::OpenNearestWorld,
    ))?))
}

pub(crate) fn bank_deposit_all(_lua: &Lua, host: Host<'_>, _args: &Args) -> Reply {
    Ok(Out::from(host.bank(convert::bank_request(
        BankSeatOperation::DepositAll,
    ))?))
}

pub(crate) fn bank_close(_lua: &Lua, host: Host<'_>, _args: &Args) -> Reply {
    host.bank(convert::bank_request(BankSeatOperation::Close))
        .map(Out::from)
}

pub(crate) fn bank_open_booth(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    host.interact(convert::open_booth_request(lua, args)?)
        .map(Out::from)
}

pub(crate) fn bank_open_stand(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    host.interact(convert::open_stand_request(lua, args)?)
        .map(Out::from)
}

pub(crate) fn bank_close_now(_lua: &Lua, host: Host<'_>, _args: &Args) -> Reply {
    Ok(Out::from(host.interact(convert::close_request())?))
}

pub(crate) fn bank_set_note_mode(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    host.interact(convert::set_note_mode_request(args)?)
        .map(Out::from)
}

pub(crate) fn bank_deposit(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    Ok(Out::from(host.interact(convert::deposit_request(args)?)?))
}

pub(crate) fn bank_withdraw(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    Ok(Out::from(host.interact(convert::withdraw_request(args)?)?))
}

pub(crate) fn bank_withdraw_x(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    host.interact(convert::withdraw_x_request(lua, args)?)
        .map(Out::from)
}

pub(crate) fn bank_generation(_lua: &Lua, frame: &Frame<'_>, _args: &Args) -> Reply {
    Ok(convert::unsigned_out(frame.input.bank_generation))
}

pub(crate) fn interact_npc(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    Ok(Out::from(host.interact(convert::npc_request(args)?)?))
}

pub(crate) fn interact_loc(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    Ok(Out::from(host.interact(convert::loc_request(args)?)?))
}

pub(crate) fn interact_obj(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    Ok(Out::from(host.interact(convert::obj_request(args)?)?))
}

pub(crate) fn interact_player(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    Ok(Out::from(host.interact(convert::player_request(args)?)?))
}

pub(crate) fn interact_held(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    Ok(Out::from(host.interact(convert::held_request(args)?)?))
}

pub(crate) fn interact_held_by_name(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    host.interact(convert::held_by_name_request(args)?)
        .map(Out::from)
}

pub(crate) fn inventory_use_on(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    let frame = host.frame.ok_or(Refusal::NoInput)?;
    let request = convert::use_on_request(args, frame.input, host.game_data)?;
    Ok(Out::from(host.interact(request)?))
}

pub(crate) fn inventory_use_on_loc(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    let frame = host.frame.ok_or(Refusal::NoInput)?;
    let request = convert::use_on_loc_request(lua, args, frame.input, host.game_data)?;
    Ok(Out::from(host.interact(request)?))
}

pub(crate) fn shop_buy(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    Ok(Out::from(
        host.shop(convert::shop_buy_args(lua, args.first())?)?,
    ))
}

pub(crate) fn acquire_item(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    Ok(Out::from(
        host.acquire(convert::acquire_args(lua, args, false)?)?,
    ))
}

pub(crate) fn can_acquire_item(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    Ok(Out::from(
        host.acquire(convert::acquire_args(lua, args, true)?)?,
    ))
}

pub(crate) fn inventory_option(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    let frame = host.frame.ok_or(Refusal::NoInput)?;
    let request = convert::option_request(args, frame.input, host.game_data)?;
    Ok(Out::from(host.interact(request)?))
}

pub(crate) fn equipment_wear(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    let frame = host.frame.ok_or(Refusal::NoInput)?;
    let request = convert::wear_request(args, frame.input, host.game_data)?;
    Ok(Out::from(host.interact(request)?))
}

pub(crate) fn equipment_remove(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    let frame = host.frame.ok_or(Refusal::NoInput)?;
    let request = convert::remove_request(args, frame.input, host.game_data)?;
    Ok(Out::from(host.interact(request)?))
}

pub(crate) fn loc_interact(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    host.interact(convert::loc_interact_request(lua, args)?)
        .map(Out::from)
}

pub(crate) fn dialog_continue(_lua: &Lua, host: Host<'_>, _args: &Args) -> Reply {
    host.interact(convert::continue_dialog_request())
        .map(Out::from)
}

pub(crate) fn dialog_answer(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    host.interact(convert::dialog_answer_request(args)?)
        .map(Out::from)
}

pub(crate) fn interface_button(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    host.interact(convert::interface_button_request(args)?)
        .map(Out::from)
}

pub(crate) fn route_inspect(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    host.interact(convert::inspect_route_request(lua, args)?)
        .map(Out::from)
}

pub(crate) fn route_result(lua: &Lua, frame: &Frame<'_>, _args: &Args) -> Reply {
    convert::route_result_out(lua, frame.native.route_inspect.latest)
}

pub(crate) fn puzzle_move(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    host.interact(convert::puzzle_move_request(args)?)
        .map(Out::from)
}

pub(crate) fn puzzle_board(lua: &Lua, frame: &Frame<'_>, _args: &Args) -> Reply {
    convert::puzzle_board_out(lua, frame.native.puzzle_board)
}

pub(crate) fn combat_fight(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    Ok(Out::from(host.combat(convert::combat_request(lua, args)?)?))
}

#[cfg(feature = "neural-combat")]
pub(crate) fn combat_neural(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    Ok(Out::from(host.neural(convert::neural_request(lua, args)?)?))
}

pub(crate) fn gather_run(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    host.gather(convert::gather_settings(lua, args)?)
        .map(Out::from)
}

pub(crate) fn quest_status(lua: &Lua, frame: &Frame<'_>, args: &Args) -> Reply {
    convert::quest_status_out(
        lua,
        args.first(),
        frame.native.quest_statuses,
        frame.input.tick,
    )
}

pub(crate) fn quest_paths(lua: &Lua, _frame: &Frame<'_>, _args: &Args) -> Reply {
    convert::quest_paths_out(lua, script::quester_v2::registry::released_paths())
}

pub(crate) fn quest_progress(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    Ok(Out::from(host.quest_progress(convert::quest_name(args)?)?))
}
