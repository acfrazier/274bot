use mlua::{Lua, Table, Value};
use script::api_world::{
    entity_tile, nearest_ground, nearest_locs, nearest_npcs, stat, walkable, EntityFilter,
};
use script::native::snapshot_source::{
    GroundItemInput, ItemRowInput, SceneEntityInput, SnapshotInput, StatInput, TileInput,
};

use super::interact::{optional_nonnegative, optional_text, required_borrowed_text};
use super::settings::{reject_unknown_keys, STEPS_4};
use super::values::{boolean_out, integer, refuse, Args, Out, Refusal, Reply};

const ENTITY_FILTER_KEYS: &[&str] = &["name", "id", "radius"];

/// A parsed `{ name?, id?, radius? }` filter table.
pub(crate) struct EntityQuery {
    name: Option<String>,
    id: Option<i32>,
    radius: Option<i32>,
}

pub(crate) fn entity_query(lua: &Lua, value: &Value) -> Result<EntityQuery, Refusal> {
    match value {
        Value::Nil => Ok(EntityQuery {
            name: None,
            id: None,
            radius: None,
        }),
        Value::Table(table) => {
            reject_unknown_keys(lua, table, ENTITY_FILTER_KEYS, STEPS_4, "filter")?;
            Ok(EntityQuery {
                name: optional_text(&table.raw_get::<Value>("name")?, "name")?,
                id: optional_nonnegative(&table.raw_get::<Value>("id")?, "id")?,
                radius: optional_nonnegative(&table.raw_get::<Value>("radius")?, "radius")?,
            })
        }
        _ => Err(refuse("filter", "a table or nil")),
    }
}

pub(crate) fn entity_filter(query: &EntityQuery) -> EntityFilter<'_> {
    EntityFilter {
        name: query.name.as_deref(),
        id: query.id,
        radius: query.radius,
    }
}

pub(crate) fn tile_table(lua: &Lua, tile: TileInput) -> mlua::Result<Table> {
    let out = lua.create_table()?;
    out.raw_set("x", tile.x)?;
    out.raw_set("z", tile.z)?;
    out.raw_set("level", tile.level)?;
    Ok(out)
}

pub(crate) fn stat_out(lua: &Lua, skill: &Value, stats: &[StatInput<'_>]) -> Reply {
    let skill = required_borrowed_text(skill, "skill")?;
    let Some(row) = stat(stats, &skill) else {
        return Ok(Out::One(Value::Nil));
    };
    let out = lua.create_table()?;
    out.raw_set("level", row.effective)?;
    out.raw_set("base", row.base)?;
    out.raw_set("xp", row.xp)?;
    Ok(Out::One(Value::Table(out)))
}

pub(crate) fn item_rows_out(lua: &Lua, rows: &[ItemRowInput<'_>]) -> Reply {
    let out = lua.create_table()?;
    for row in rows.iter() {
        if row.slot < 0 {
            continue;
        }
        let item = lua.create_table()?;
        item.raw_set("id", row.id)?;
        item.raw_set("name", lua.create_string(row.name.unwrap_or_default())?)?;
        item.raw_set("count", row.count)?;
        item.raw_set("slot", row.slot)?;
        out.raw_push(item)?;
    }
    Ok(Out::One(Value::Table(out)))
}

fn npc_rows_out(lua: &Lua, rows: &[&SceneEntityInput<'_>]) -> Reply {
    let out = lua.create_table()?;
    for row in rows.iter() {
        let npc = lua.create_table()?;
        npc.raw_set("index", row.index)?;
        npc.raw_set("id", row.id)?;
        npc.raw_set("name", lua.create_string(row.name.unwrap_or_default())?)?;
        npc.raw_set("tile", tile_table(lua, entity_tile(row))?)?;
        npc.raw_set("hp", row.health)?;
        npc.raw_set("maxHp", row.max_health)?;
        npc.raw_set("inCombat", row.in_combat)?;
        out.raw_push(npc)?;
    }
    Ok(Out::One(Value::Table(out)))
}

fn loc_rows_out(lua: &Lua, rows: &[&SceneEntityInput<'_>]) -> Reply {
    let out = lua.create_table()?;
    for row in rows.iter() {
        let loc = lua.create_table()?;
        loc.raw_set("id", row.id)?;
        loc.raw_set("name", lua.create_string(row.name.unwrap_or_default())?)?;
        loc.raw_set("tile", tile_table(lua, entity_tile(row))?)?;
        out.raw_push(loc)?;
    }
    Ok(Out::One(Value::Table(out)))
}

fn ground_rows_out(lua: &Lua, rows: &[&GroundItemInput<'_>]) -> Reply {
    let out = lua.create_table()?;
    for row in rows.iter() {
        let stack = lua.create_table()?;
        stack.raw_set("id", row.entity.id)?;
        stack.raw_set(
            "name",
            lua.create_string(row.entity.name.unwrap_or_default())?,
        )?;
        stack.raw_set("count", row.count)?;
        stack.raw_set("tile", tile_table(lua, entity_tile(&row.entity))?)?;
        out.raw_push(stack)?;
    }
    Ok(Out::One(Value::Table(out)))
}

pub(crate) fn npcs_out(lua: &Lua, filter: &Value, input: &SnapshotInput<'_>) -> Reply {
    let query = entity_query(lua, filter)?;
    let found = nearest_npcs(input.npcs, input.here, &entity_filter(&query));
    npc_rows_out(lua, &found)
}

pub(crate) fn locs_out(lua: &Lua, filter: &Value, input: &SnapshotInput<'_>) -> Reply {
    let query = entity_query(lua, filter)?;
    let found = nearest_locs(input.locs, input.here, &entity_filter(&query));
    loc_rows_out(lua, &found)
}

pub(crate) fn ground_out(lua: &Lua, filter: &Value, input: &SnapshotInput<'_>) -> Reply {
    let query = entity_query(lua, filter)?;
    let found = nearest_ground(input.ground, input.here, &entity_filter(&query));
    ground_rows_out(lua, &found)
}

/// The free backpack slots: the tab's size less the occupied rows.
pub(crate) fn free_slots_out(input: &SnapshotInput<'_>) -> Out {
    let taken: usize = input.inv.iter().filter(|row| row.slot >= 0).count();
    let free = i64::from(input.inv_size) - i64::try_from(taken).unwrap_or(i64::MAX);
    Out::One(Value::Number(free.max(0) as f64))
}

pub(crate) fn walkable_out(args: &Args, input: &SnapshotInput<'_>) -> Reply {
    let x = integer(args.first(), "x")?;
    let z = integer(args.second(), "z")?;
    let level = match args.third() {
        Value::Nil => match input.here {
            Some(here) => here.level,
            None => return Ok(boolean_out(false)),
        },
        other => integer(other, "level")?,
    };
    Ok(boolean_out(walkable(
        &input.reach,
        TileInput { x, z, level },
    )))
}
