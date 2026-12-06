use mlua::{Lua, Table, Value};
use script::api_progress::{QuestPathRow, QuestStatusError};
use script::native::snapshot_source::{
    InspectHopInput, ItemRowInput, PuzzleBoardInput, QuestStatusInput, RouteInspectTerminalInput,
};

use super::interact::required_text;
use super::values::{refuse, Args, Out, Refusal, Reply};

pub(crate) fn quest_name(args: &Args) -> Result<String, Refusal> {
    let name = required_text(args.first(), "quest")?;
    if name.trim().is_empty() {
        return Err(refuse("quest", "a non-empty string"));
    }
    Ok(name)
}

pub(crate) fn quest_status_out(
    lua: &Lua,
    name: &Value,
    rows: Option<&[QuestStatusInput<'_>]>,
    tick: u64,
) -> Reply {
    let name = required_text(name, "name")?;
    let out = lua.create_table()?;
    match script::api_progress::resolve_quest_status_inputs(&name, rows, tick) {
        Ok(hit) => {
            out.raw_set("ok", true)?;
            out.raw_set("status", lua.create_string(hit.status)?)?;
            out.raw_set("as_of_sequence", hit.as_of_sequence as f64)?;
        }
        Err(error) => {
            out.raw_set("ok", false)?;
            out.raw_set("error", quest_status_error(error))?;
        }
    }
    Ok(Out::One(Value::Table(out)))
}

fn quest_status_error(error: QuestStatusError) -> &'static str {
    error.as_str()
}

fn stages_table(lua: &Lua, stages: &[std::sync::Arc<str>]) -> mlua::Result<Table> {
    let out = lua.create_table()?;
    for (index, stage) in stages.iter().enumerate() {
        out.raw_set((index + 1) as i64, lua.create_string(stage.as_ref())?)?;
    }
    Ok(out)
}

pub(crate) fn quest_paths_out(lua: &Lua, rows: &[QuestPathRow]) -> Reply {
    let out = lua.create_table()?;
    for (index, row) in rows.iter().enumerate() {
        let entry = lua.create_table()?;
        entry.raw_set("id", lua.create_string(row.id.as_ref())?)?;
        entry.raw_set("display", lua.create_string(row.display.as_ref())?)?;
        entry.raw_set("journal", row.journal)?;
        entry.raw_set("draft", row.draft)?;
        entry.raw_set("stages", stages_table(lua, &row.stages)?)?;
        out.raw_set((index + 1) as i64, entry)?;
    }
    Ok(Out::One(Value::Table(out)))
}

fn inspect_hops_table(lua: &Lua, hops: &[InspectHopInput<'_>]) -> mlua::Result<Table> {
    let out = lua.create_table()?;
    for (index, hop) in hops.iter().enumerate() {
        let row = lua.create_table()?;
        row.raw_set("kind", lua.create_string(hop.kind)?)?;
        row.raw_set("locId", hop.loc_id)?;
        row.raw_set("locName", lua.create_string(hop.loc_name)?)?;
        row.raw_set("action", lua.create_string(hop.action)?)?;
        row.raw_set("option", hop.option)?;
        row.raw_set("ticks", hop.ticks)?;
        let from = lua.create_table()?;
        from.raw_set("x", hop.from_x)?;
        from.raw_set("z", hop.from_z)?;
        from.raw_set("level", hop.from_level)?;
        row.raw_set("from", from)?;
        let to = lua.create_table()?;
        to.raw_set("x", hop.to_x)?;
        to.raw_set("z", hop.to_z)?;
        to.raw_set("level", hop.to_level)?;
        row.raw_set("to", to)?;
        out.raw_set((index + 1) as i64, row)?;
    }
    Ok(out)
}

pub(crate) fn route_result_out(lua: &Lua, latest: RouteInspectTerminalInput<'_>) -> Reply {
    if latest.seq == 0 {
        return Ok(Out::One(Value::Nil));
    }
    let out = lua.create_table()?;
    out.raw_set("seq", latest.seq as f64)?;
    out.raw_set("generation", latest.generation as f64)?;
    out.raw_set("request_id", latest.request_id as f64)?;
    out.raw_set("ok", latest.ok)?;
    match latest.reason {
        Some(reason) => out.raw_set("reason", lua.create_string(reason)?)?,
        None => out.raw_set("reason", lua.create_string("")?)?,
    }
    out.raw_set("bank_planned", latest.bank_planned)?;
    out.raw_set("ticks", latest.ticks)?;
    out.raw_set("hops", inspect_hops_table(lua, latest.hops)?)?;
    Ok(Out::One(Value::Table(out)))
}

fn puzzle_items_table(lua: &Lua, items: &[ItemRowInput<'_>]) -> mlua::Result<Table> {
    let out = lua.create_table()?;
    for (index, item) in items.iter().enumerate() {
        let row = lua.create_table()?;
        row.raw_set("id", item.id)?;
        row.raw_set("slot", item.slot)?;
        row.raw_set("count", item.count)?;
        row.raw_set("component_id", item.component_id)?;
        out.raw_set((index + 1) as i64, row)?;
    }
    Ok(out)
}

pub(crate) fn puzzle_board_out(lua: &Lua, board: Option<PuzzleBoardInput<'_>>) -> Reply {
    let Some(board) = board else {
        return Ok(Out::One(Value::Nil));
    };
    let out = lua.create_table()?;
    out.raw_set("component_id", board.component_id)?;
    out.raw_set("size", board.size)?;
    out.raw_set("generation", board.generation as f64)?;
    out.raw_set("items", puzzle_items_table(lua, board.items)?)?;
    Ok(Out::One(Value::Table(out)))
}
