//! Team Luau bindings. The writes queue one `InteractReq::Team` row that the
//! host applies to the in-process hub; the reads project the lent team
//! snapshot. Split from [`super::BINDINGS`] so the table's home module stays
//! within the per-file function budget.

use super::convert;
use super::convert::{Args, Out, Refusal, Reply};
use super::{Frame, Host};
use mlua::Lua;

pub(crate) fn team_join(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    let frame = host.frame.ok_or(Refusal::NoInput)?;
    let (request, seat) = convert::team_join_plan(lua, args, frame.input.my_name)?;
    host.interact(request)?;
    Ok(seat)
}

pub(crate) fn team_leave(_lua: &Lua, host: Host<'_>, _args: &Args) -> Reply {
    host.interact(convert::team_leave_request()).map(Out::from)
}

pub(crate) fn team_lead(_lua: &Lua, host: Host<'_>, _args: &Args) -> Reply {
    host.interact(convert::team_lead_request()).map(Out::from)
}

pub(crate) fn team_signal(lua: &Lua, host: Host<'_>, args: &Args) -> Reply {
    host.interact(convert::team_signal_request(lua, args)?)
        .map(Out::from)
}

pub(crate) fn team_state(lua: &Lua, frame: &Frame<'_>, _args: &Args) -> Reply {
    convert::team_state_out(lua, frame.native.team)
}

pub(crate) fn team_get(lua: &Lua, frame: &Frame<'_>, args: &Args) -> Reply {
    convert::team_get_out(lua, args, frame.native.team)
}
