use mlua::{Lua, Value};
use script::interact::InteractReq;
use script::native::snapshot_source::{ItemRowInput, SnapshotInput};

use super::interact::{optional_nonnegative, optional_text, required_borrowed_text, required_text};
use super::settings::{reject_unknown_keys, STEPS_3, STEPS_4, STEPS_7, WITHDRAW_X_KEYS};
use super::values::{integer, nonnegative, nonnegative_u64, refuse, Args, Refusal};

const OPEN_BOOTH_OPTION_KEYS: &[&str] = &["name", "action"];
const OPEN_STAND_OPTION_KEYS: &[&str] = &["name", "stand_op", "choose"];

fn posted_display_name<'row>(
    row: &'row ItemRowInput<'_>,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> Option<&'row str> {
    let posted_name = row.name?;
    if let Some(data) = game_data {
        let selected_name = data.item_by_id(row.id)?.name.as_deref()?;
        selected_name
            .eq_ignore_ascii_case(posted_name)
            .then_some(posted_name)
    } else {
        Some(posted_name)
    }
}

fn resolve_alias_id(
    name: &str,
    game_data: Option<&api::game_data::SelectedGameData>,
    argument: &'static str,
) -> Result<Option<i32>, Refusal> {
    match game_data {
        Some(data) => Ok(match data.item_by_alias(name) {
            Some(item) => Some(match data.item_by_id(item.id) {
                Some(selected) => selected.id,
                None => return Err(refuse(argument, "a known item")),
            }),
            None => None,
        }),
        None => Ok(None),
    }
}

fn row_matches(
    row: &ItemRowInput<'_>,
    alias_id: Option<i32>,
    name: &str,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> bool {
    match alias_id {
        Some(id) => row.id == id,
        None => match posted_display_name(row, game_data) {
            Some(display) if game_data.is_some() => display.eq_ignore_ascii_case(name),
            Some(display) => display == name,
            None => false,
        },
    }
}

fn resolve_item_row<'rows, 'data>(
    name: &str,
    rows: &'rows [ItemRowInput<'data>],
    game_data: Option<&api::game_data::SelectedGameData>,
    argument: &'static str,
) -> Result<&'rows ItemRowInput<'data>, Refusal> {
    let alias_id = resolve_alias_id(name, game_data, argument)?;
    let mut selected: Option<&ItemRowInput<'data>> = None;
    for row in rows {
        if row.slot < 0 {
            continue;
        }
        if row_matches(row, alias_id, name, game_data) {
            if let Some(previous) = selected {
                if previous.id != row.id {
                    return Err(refuse(argument, "an unambiguous item name"));
                }
            }
            selected.get_or_insert(row);
        }
    }
    match selected {
        Some(row) => Ok(row),
        None if game_data.is_some() => Err(refuse(argument, "a known item in the posted rows")),
        None => Err(refuse(argument, "a known display name in the posted rows")),
    }
}

fn unique_host_item_name<'row, 'data>(
    row: &'row ItemRowInput<'data>,
    rows: &[ItemRowInput<'data>],
    argument: &'static str,
) -> Result<&'row str, Refusal> {
    let name = match row.name {
        Some(name) => name,
        None => return Err(refuse(argument, "a named posted item")),
    };
    for other in rows {
        if other.id != row.id {
            if let Some(other_name) = other.name {
                if other_name.eq_ignore_ascii_case(name) {
                    return Err(refuse(argument, "an unambiguous item name"));
                }
            }
        }
    }
    Ok(name)
}

pub(crate) fn use_on_request(
    args: &Args,
    input: &SnapshotInput<'_>,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> Result<InteractReq, Refusal> {
    let source = required_borrowed_text(args.first(), "source")?;
    let target = required_borrowed_text(args.second(), "target")?;
    let source = resolve_item_row(&source, input.inv, game_data, "source")?;
    let target = resolve_item_row(&target, input.inv, game_data, "target")?;
    let source_name = match source.name {
        Some(name) => name,
        None => return Err(refuse("source", "a named posted item")),
    };
    let target_name = match target.name {
        Some(name) => name,
        None => return Err(refuse("target", "a named posted item")),
    };
    Ok(InteractReq::UseOn {
        name: source_name.to_owned(),
        kind: "inv".to_owned(),
        target_name: Some(target_name.to_owned()),
        x: 0,
        z: 0,
        level: 0,
        index: None,
        source_item_id: Some(source.id),
        source_item_slot: Some(source.slot),
        target_item_id: Some(target.id),
        target_item_slot: Some(target.slot),
    })
}

pub(crate) fn option_request(
    args: &Args,
    input: &SnapshotInput<'_>,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> Result<InteractReq, Refusal> {
    let name = required_borrowed_text(args.first(), "name")?;
    let operation = integer(args.second(), "option")?;
    if !(1..=5).contains(&operation) {
        return Err(refuse("option", "between 1 and 5"));
    }
    let row = resolve_item_row(&name, input.inv, game_data, "name")?;
    Ok(InteractReq::HeldOp {
        item_id: row.id,
        slot: row.slot,
        operation,
    })
}

pub(crate) fn wear_request(
    args: &Args,
    input: &SnapshotInput<'_>,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> Result<InteractReq, Refusal> {
    let name = required_borrowed_text(args.first(), "name")?;
    let row = resolve_item_row(&name, input.inv, game_data, "name")?;
    let name = unique_host_item_name(row, input.inv, "name")?;
    Ok(InteractReq::Wear {
        name: name.to_owned(),
        id: Some(row.id),
        slot: Some(row.slot),
    })
}

pub(crate) fn remove_request(
    args: &Args,
    input: &SnapshotInput<'_>,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> Result<InteractReq, Refusal> {
    let name = required_borrowed_text(args.first(), "name")?;
    let row = resolve_item_row(&name, input.equipment, game_data, "name")?;
    let name = unique_host_item_name(row, input.equipment, "name")?;
    Ok(InteractReq::Unequip {
        name: name.to_owned(),
    })
}

pub(crate) fn open_booth_request(lua: &Lua, args: &Args) -> Result<InteractReq, Refusal> {
    let x = integer(args.first(), "x")?;
    let z = integer(args.second(), "z")?;
    let level = integer(args.third(), "level")?;
    let id = nonnegative(args.fourth(), "id")?;
    let (name, action) = match args.fifth() {
        Value::Nil => (None, None),
        Value::Table(table) => {
            reject_unknown_keys(lua, table, OPEN_BOOTH_OPTION_KEYS, STEPS_3, "options")?;
            (
                optional_text(&table.raw_get::<Value>("name")?, "name")?,
                optional_text(&table.raw_get::<Value>("action")?, "action")?,
            )
        }
        _ => return Err(refuse("options", "a table or nil")),
    };
    Ok(InteractReq::OpenBooth {
        x,
        z,
        level,
        id,
        name,
        action,
    })
}

pub(crate) fn open_stand_request(lua: &Lua, args: &Args) -> Result<InteractReq, Refusal> {
    let x = integer(args.first(), "x")?;
    let z = integer(args.second(), "z")?;
    let level = integer(args.third(), "level")?;
    let kind = required_text(args.fourth(), "kind")?;
    let (name, stand_op, choose) = match args.fifth() {
        Value::Nil => (None, None, None),
        Value::Table(table) => {
            reject_unknown_keys(lua, table, OPEN_STAND_OPTION_KEYS, STEPS_4, "options")?;
            (
                optional_text(&table.raw_get::<Value>("name")?, "name")?,
                optional_nonnegative(&table.raw_get::<Value>("stand_op")?, "stand_op")?,
                optional_text(&table.raw_get::<Value>("choose")?, "choose")?,
            )
        }
        _ => return Err(refuse("options", "a table or nil")),
    };
    Ok(InteractReq::OpenStand {
        x,
        z,
        level,
        kind,
        name,
        stand_op,
        choose,
    })
}

pub(crate) fn withdraw_x_request(lua: &Lua, args: &Args) -> Result<InteractReq, Refusal> {
    let Value::Table(table) = args.first() else {
        return Err(refuse("request", "a table"));
    };
    reject_unknown_keys(lua, table, WITHDRAW_X_KEYS, STEPS_7, "request")?;
    Ok(InteractReq::WithdrawX {
        name: required_text(&table.raw_get::<Value>("name")?, "name")?,
        count: nonnegative(&table.raw_get::<Value>("count")?, "count")?,
        bank_item_id: nonnegative(&table.raw_get::<Value>("bank_item_id")?, "bank_item_id")?,
        lands_as_id: nonnegative(&table.raw_get::<Value>("lands_as_id")?, "lands_as_id")?,
        action: required_text(&table.raw_get::<Value>("action")?, "action")?,
        bank_generation: nonnegative_u64(
            &table.raw_get::<Value>("bank_generation")?,
            "bank_generation",
        )?,
    })
}
