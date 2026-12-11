//! Read-only world Luau bindings: skills, backpack and worn items, bank
//! counts, scene entities and walkability. Each reads the lent frame and
//! makes no host call. Split from [`super::BINDINGS`] so the table's home
//! module stays within the per-file function budget.

use super::convert;
use super::convert::{Args, Reply};
use super::Frame;
use mlua::Lua;

pub(crate) fn stat_read(lua: &Lua, frame: &Frame<'_>, args: &Args) -> Reply {
    convert::stat_out(lua, args.first(), frame.input.stats)
}

pub(crate) fn inventory_items(lua: &Lua, frame: &Frame<'_>, _args: &Args) -> Reply {
    convert::item_rows_out(lua, frame.input.inv)
}

pub(crate) fn inventory_count(_lua: &Lua, frame: &Frame<'_>, args: &Args) -> Reply {
    convert::item_count_out(args.first(), frame.input.inv, frame.game_data)
}

pub(crate) fn inventory_free(_lua: &Lua, frame: &Frame<'_>, _args: &Args) -> Reply {
    Ok(convert::free_slots_out(frame.input))
}

pub(crate) fn equipment_items(lua: &Lua, frame: &Frame<'_>, _args: &Args) -> Reply {
    convert::item_rows_out(lua, frame.input.equipment)
}

pub(crate) fn equipment_count(_lua: &Lua, frame: &Frame<'_>, args: &Args) -> Reply {
    convert::item_count_out(args.first(), frame.input.equipment, frame.game_data)
}

pub(crate) fn bank_count(_lua: &Lua, frame: &Frame<'_>, args: &Args) -> Reply {
    convert::bank_count_out(args.first(), frame.input, frame.game_data)
}

pub(crate) fn npcs_read(lua: &Lua, frame: &Frame<'_>, args: &Args) -> Reply {
    convert::npcs_out(lua, args.first(), frame.input)
}

pub(crate) fn locs_read(lua: &Lua, frame: &Frame<'_>, args: &Args) -> Reply {
    convert::locs_out(lua, args.first(), frame.input)
}

pub(crate) fn ground_read(lua: &Lua, frame: &Frame<'_>, args: &Args) -> Reply {
    convert::ground_out(lua, args.first(), frame.input)
}

pub(crate) fn walkable_read(_lua: &Lua, frame: &Frame<'_>, args: &Args) -> Reply {
    convert::walkable_out(args, frame.input)
}
