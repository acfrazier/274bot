//! Session-scope Luau bindings: run control, settings, the frame status reads
//! and the walk requests. Split from [`super::BINDINGS`] so the table's home
//! module stays within the per-file function budget.

use super::convert;
use super::convert::{Args, Out, Reply, WalkShape};
use super::{Frame, Host};
use mlua::{Lua, MultiValue};

pub(crate) fn log(_lua: &Lua, host: Host<'_>, args: &MultiValue) -> Reply {
    Ok(Out::from(host.log(convert::log_line(args)?)?))
}

pub(crate) fn stop(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    Ok(Out::from(host.stop(convert::stop_reason(args.first())?)?))
}

pub(crate) fn wait(_lua: &Lua, host: Host<'_>, _args: &Args) -> Reply {
    Ok(Out::from(host.wait_next_tick()?))
}

pub(crate) fn settings_str(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    let fallback = convert::text_fallback(args.second(), "fallback")?;
    convert::setting_text(lua, host.setting(&convert::key(args.first())?), fallback)
}

pub(crate) fn settings_num(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    let fallback = convert::number_fallback(args.second(), "fallback")?;
    Ok(convert::setting_number(
        host.setting(&convert::key(args.first())?),
        fallback,
    ))
}

pub(crate) fn settings_bool(_lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    let fallback = convert::boolean_fallback(args.second(), "fallback")?;
    Ok(convert::setting_boolean(
        host.setting(&convert::key(args.first())?),
        fallback,
    ))
}

pub(crate) fn status_tick(_lua: &Lua, frame: &Frame<'_>, _args: &Args) -> Reply {
    Ok(convert::unsigned_out(frame.input.tick))
}

pub(crate) fn status_in_game(_lua: &Lua, frame: &Frame<'_>, _args: &Args) -> Reply {
    Ok(convert::boolean_out(frame.input.ingame))
}

pub(crate) fn status_tile(_lua: &Lua, frame: &Frame<'_>, _args: &Args) -> Reply {
    Ok(convert::tile_out(frame.input.here))
}

pub(crate) fn status_run_energy(_lua: &Lua, frame: &Frame<'_>, _args: &Args) -> Reply {
    Ok(convert::integer_out(frame.input.run_energy))
}

pub(crate) fn status_run_enabled(_lua: &Lua, frame: &Frame<'_>, _args: &Args) -> Reply {
    Ok(convert::boolean_out(frame.input.run_enabled))
}

pub(crate) fn status_in_combat(_lua: &Lua, frame: &Frame<'_>, _args: &Args) -> Reply {
    Ok(convert::boolean_out(frame.input.in_combat))
}

pub(crate) fn status_animating(_lua: &Lua, frame: &Frame<'_>, _args: &Args) -> Reply {
    Ok(convert::boolean_out(frame.input.animating))
}

pub(crate) fn status_name(lua: &Lua, frame: &Frame<'_>, _args: &Args) -> Reply {
    convert::text_out(lua, frame.input.my_name)
}

pub(crate) fn walk_to(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    host.walk(convert::walk_request(lua, args, WalkShape::Exact)?)
        .map(Out::from)
}

pub(crate) fn walk_near(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    host.walk(convert::walk_request(lua, args, WalkShape::Near)?)
        .map(Out::from)
}

pub(crate) fn walk_nearest_bank(_lua: &Lua, host: Host<'_>, _args: &Args) -> Reply {
    host.interact(convert::walk_nearest_bank_request())
        .map(Out::from)
}
