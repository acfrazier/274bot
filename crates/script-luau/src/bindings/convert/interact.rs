use api::script_contract::MAX_START_CHARGE;

use mlua::{BorrowedStr, Lua, Table, Value};
use script::acquire::seat::AcquireSeatArgs;
use script::acquire::AcquireMethod;
use script::bank::request::{BankSeatArgs, BankSeatOperation};
use script::interact::{InspectAvoidWire, InteractReq};
use script::native::{WalkBit, WalkOptions as NativeWalkOptions};
use script::native_shop::ShopSeatArgs;

use super::settings::{
    reject_non_sequence_keys, reject_unknown_keys, AVOID_RECT_KEYS, INSPECT_OPTION_KEYS, LIST_16,
    LIST_17, STEPS_4, STEPS_5, STEPS_6, STEPS_7, TILE_KEYS,
};
use super::values::{
    integer, nonnegative, nonnegative_u64, optional_u64, refuse, required_bool, Args, Refusal,
    WalkShape,
};

/// The `FindOptions` flags of the JS v2 walk op and `allowDangerZones`. Omitted flags are false.
#[derive(Default)]
struct WalkOptions {
    allow_teleports: bool,
    allow_wilderness: bool,
    allow_bank_fetch: bool,
    allow_danger_zones: bool,
}

const WALK_OPTION_KEYS: &[&str] = &[
    "allow_teleports",
    "allow_wilderness",
    "allow_bank_fetch",
    "allowDangerZones",
];

fn option_flag(table: &Table, name: &'static str) -> Result<bool, Refusal> {
    match table.raw_get::<Value>(name)? {
        Value::Nil => Ok(false),
        Value::Boolean(flag) => Ok(flag),
        _ => Err(refuse(name, "a boolean or nil")),
    }
}

fn walk_options(lua: &Lua, value: &Value) -> Result<WalkOptions, Refusal> {
    match value {
        Value::Nil => Ok(WalkOptions::default()),
        Value::Table(table) => {
            reject_unknown_keys(lua, table, WALK_OPTION_KEYS, STEPS_5, "options")?;
            Ok(WalkOptions {
                allow_teleports: option_flag(table, "allow_teleports")?,
                allow_wilderness: option_flag(table, "allow_wilderness")?,
                allow_bank_fetch: option_flag(table, "allow_bank_fetch")?,
                allow_danger_zones: option_flag(table, "allowDangerZones")?,
            })
        }
        _ => Err(refuse("options", "a table or nil")),
    }
}

/// The core walk row of `walk.to` and `walk.near`. The seat client stamps
/// its request id. Prerequisite grants inherit, as for a JS v2 walk op.
pub(crate) fn walk_request(
    lua: &Lua,
    args: &Args,
    shape: WalkShape,
) -> Result<InteractReq, Refusal> {
    let x = integer(args.first(), "x")?;
    let z = integer(args.second(), "z")?;
    let level = integer(args.third(), "level")?;
    match shape {
        WalkShape::Exact => {
            let options = walk_options(lua, args.fourth())?;
            Ok(InteractReq::Walk {
                x,
                z,
                level,
                allow_teleports: options.allow_teleports,
                allow_wilderness: options.allow_wilderness,
                allow_bank_fetch: options.allow_bank_fetch,
                allow_prereq_dialogue: None,
                allow_quest_start: None,
                request_id: 0,
                track_door_crossing: false,
                avoid: Vec::new(),
                cross: Vec::new(),
                allow_danger_zones: options.allow_danger_zones,
            })
        }
        WalkShape::Near => {
            let radius = nonnegative(args.fourth(), "radius")?;
            let options = walk_options(lua, args.fifth())?;
            Ok(InteractReq::WalkNear {
                x,
                z,
                level,
                radius,
                compat_tile_intent: false,
                allow_teleports: options.allow_teleports,
                allow_wilderness: options.allow_wilderness,
                allow_bank_fetch: options.allow_bank_fetch,
                allow_prereq_dialogue: None,
                allow_quest_start: None,
                request_id: 0,
                track_door_crossing: false,
                avoid: Vec::new(),
                cross: Vec::new(),
                allow_danger_zones: options.allow_danger_zones,
            })
        }
    }
}

pub(crate) fn required_text(value: &Value, argument: &'static str) -> Result<String, Refusal> {
    match value {
        Value::String(text) => match text.to_str() {
            Ok(text) if text.len() <= MAX_START_CHARGE => Ok(text.to_owned()),
            Ok(_) => Err(Refusal::TextTooLong {
                argument,
                max_bytes: MAX_START_CHARGE,
            }),
            Err(_) => Err(refuse(argument, "UTF-8 text")),
        },
        _ => Err(refuse(argument, "a string")),
    }
}

pub(crate) fn optional_nonnegative(
    value: &Value,
    argument: &'static str,
) -> Result<Option<i32>, Refusal> {
    match value {
        Value::Nil => Ok(None),
        _ => nonnegative(value, argument).map(Some),
    }
}

pub(crate) fn optional_text(
    value: &Value,
    argument: &'static str,
) -> Result<Option<String>, Refusal> {
    match value {
        Value::Nil => Ok(None),
        _ => required_text(value, argument).map(Some),
    }
}

pub(crate) fn bank_request(operation: BankSeatOperation) -> BankSeatArgs {
    BankSeatArgs::new(operation)
}

pub(crate) fn npc_request(args: &Args) -> Result<InteractReq, Refusal> {
    Ok(InteractReq::Npc {
        name: required_text(args.first(), "name")?,
        action: required_text(args.second(), "action")?,
        index: optional_nonnegative(args.third(), "index")?,
    })
}

pub(crate) fn loc_request(args: &Args) -> Result<InteractReq, Refusal> {
    Ok(InteractReq::Loc {
        x: integer(args.first(), "x")?,
        z: integer(args.second(), "z")?,
        level: integer(args.third(), "level")?,
        action: required_text(args.fourth(), "action")?,
        id: Some(nonnegative(args.fifth(), "id")?),
    })
}

pub(crate) fn obj_request(args: &Args) -> Result<InteractReq, Refusal> {
    Ok(InteractReq::Obj {
        x: integer(args.first(), "x")?,
        z: integer(args.second(), "z")?,
        level: integer(args.third(), "level")?,
        name: None,
        action: required_text(args.fourth(), "action")?,
        id: Some(nonnegative(args.fifth(), "id")?),
    })
}

pub(crate) fn player_request(args: &Args) -> Result<InteractReq, Refusal> {
    Ok(InteractReq::Player {
        name: required_text(args.first(), "name")?,
        action: required_text(args.second(), "action")?,
    })
}

pub(crate) fn held_request(args: &Args) -> Result<InteractReq, Refusal> {
    Ok(InteractReq::Held {
        name: required_text(args.first(), "name")?,
        action: required_text(args.second(), "action")?,
        slot: Some(nonnegative(args.third(), "slot")?),
        target_item_id: Some(nonnegative(args.fourth(), "target_item_id")?),
    })
}

pub(crate) fn held_by_name_request(args: &Args) -> Result<InteractReq, Refusal> {
    Ok(InteractReq::Held {
        name: required_text(args.first(), "name")?,
        action: required_text(args.second(), "action")?,
        slot: None,
        target_item_id: None,
    })
}

pub(crate) fn required_borrowed_text(
    value: &Value,
    argument: &'static str,
) -> Result<BorrowedStr, Refusal> {
    match value {
        Value::String(text) => match text.to_str() {
            Ok(text) if text.len() <= MAX_START_CHARGE => Ok(text),
            Ok(_) => Err(Refusal::TextTooLong {
                argument,
                max_bytes: MAX_START_CHARGE,
            }),
            Err(_) => Err(refuse(argument, "UTF-8 text")),
        },
        _ => Err(refuse(argument, "a string")),
    }
}

fn action_tile_arg(
    lua: &Lua,
    value: &Value,
    argument: &'static str,
) -> Result<(i32, i32, i32), Refusal> {
    let Value::Table(table) = value else {
        return Err(refuse(argument, "a tile table"));
    };
    reject_unknown_keys(lua, table, TILE_KEYS, STEPS_4, argument)?;
    Ok((
        integer(&table.raw_get::<Value>("x")?, "x")?,
        integer(&table.raw_get::<Value>("z")?, "z")?,
        integer(&table.raw_get::<Value>("level")?, "level")?,
    ))
}

pub(crate) fn loc_interact_request(lua: &Lua, args: &Args) -> Result<InteractReq, Refusal> {
    let (x, z, level) = action_tile_arg(lua, args.first(), "tile")?;
    Ok(InteractReq::Loc {
        x,
        z,
        level,
        action: required_text(args.second(), "action")?,
        id: None,
    })
}

pub(crate) fn continue_dialog_request() -> InteractReq {
    InteractReq::ContinueDialog { component_id: None }
}

pub(crate) fn dialog_answer_request(args: &Args) -> Result<InteractReq, Refusal> {
    let option = integer(args.first(), "option")?;
    if option < 1 {
        return Err(refuse("option", "at least 1"));
    }
    Ok(InteractReq::Answer { option })
}

pub(crate) fn interface_button_request(args: &Args) -> Result<InteractReq, Refusal> {
    Ok(InteractReq::IfButton {
        component_id: nonnegative(args.first(), "component_id")?,
    })
}

pub(crate) fn walk_nearest_bank_request() -> InteractReq {
    InteractReq::WalkNearestBank
}

pub(crate) fn close_request() -> InteractReq {
    InteractReq::Close
}

pub(crate) fn set_note_mode_request(args: &Args) -> Result<InteractReq, Refusal> {
    Ok(InteractReq::SetNoteMode {
        on: required_bool(args.first(), "on")?,
    })
}

pub(crate) fn deposit_request(args: &Args) -> Result<InteractReq, Refusal> {
    Ok(InteractReq::Deposit {
        name: required_text(args.first(), "name")?,
        id: None,
    })
}

pub(crate) fn withdraw_request(args: &Args) -> Result<InteractReq, Refusal> {
    Ok(InteractReq::Withdraw {
        name: required_text(args.first(), "name")?,
        action: required_text(args.second(), "action")?,
    })
}

pub(crate) fn puzzle_move_request(args: &Args) -> Result<InteractReq, Refusal> {
    Ok(InteractReq::PuzzleMove {
        id: nonnegative(args.first(), "id")?,
        slot: nonnegative(args.second(), "slot")?,
        component: nonnegative(args.third(), "component")?,
        generation: nonnegative_u64(args.fourth(), "generation")?,
    })
}

fn tile_arg(lua: &Lua, value: &Value, argument: &'static str) -> Result<(i32, i32, i32), Refusal> {
    let Value::Table(table) = value else {
        return Err(refuse(argument, "a tile table"));
    };
    reject_unknown_keys(lua, table, TILE_KEYS, STEPS_4, argument)?;
    let x = integer(&table.raw_get::<Value>("x")?, "x")?;
    let z = integer(&table.raw_get::<Value>("z")?, "z")?;
    let level = match table.raw_get::<Value>("level")? {
        Value::Nil => 0,
        other => integer(&other, "level")?,
    };
    Ok((x, z, level))
}

fn avoid_rect(lua: &Lua, value: &Value) -> Result<InspectAvoidWire, Refusal> {
    let Value::Table(table) = value else {
        return Err(refuse("avoid", "a rectangle table"));
    };
    reject_unknown_keys(lua, table, AVOID_RECT_KEYS, STEPS_6, "avoid")?;
    let level = match table.raw_get::<Value>("level")? {
        Value::Nil => None,
        other => Some(integer(&other, "avoid.level")?),
    };
    Ok(InspectAvoidWire::Rect {
        min_x: integer(&table.raw_get::<Value>("minX")?, "avoid.minX")?,
        max_x: integer(&table.raw_get::<Value>("maxX")?, "avoid.maxX")?,
        min_z: integer(&table.raw_get::<Value>("minZ")?, "avoid.minZ")?,
        max_z: integer(&table.raw_get::<Value>("maxZ")?, "avoid.maxZ")?,
        level,
    })
}

fn avoid_array(lua: &Lua, table: &Table, slots: &[i64]) -> Result<Vec<InspectAvoidWire>, Refusal> {
    let mut rects = Vec::new();
    for &index in slots {
        match table.raw_get::<Value>(index)? {
            Value::Nil => break,
            other => Vec::push(&mut rects, avoid_rect(lua, &other)?),
        }
    }
    reject_non_sequence_keys(lua, table, rects.len(), LIST_17, "avoid")?;
    Ok(rects)
}

pub(crate) fn inspect_route_request(lua: &Lua, args: &Args) -> Result<InteractReq, Refusal> {
    let (from_x, from_z, from_level) = tile_arg(lua, args.first(), "from")?;
    let (x, z, level) = tile_arg(lua, args.second(), "to")?;
    let mut allow_teleports = false;
    let mut allow_wilderness = false;
    let mut allow_bank_fetch = false;
    let mut avoid = Vec::new();
    let mut max_expansions = None;
    match args.third() {
        Value::Nil => {}
        Value::Table(table) => {
            reject_unknown_keys(lua, table, INSPECT_OPTION_KEYS, STEPS_7, "options")?;
            allow_teleports = option_flag(table, "allow_teleports")?;
            allow_wilderness = option_flag(table, "allow_wilderness")?;
            allow_bank_fetch = option_flag(table, "allow_bank_fetch")?;
            match table.raw_get::<Value>("avoid")? {
                Value::Nil => {}
                Value::Table(list) => avoid = avoid_array(lua, &list, LIST_16)?,
                _ => return Err(refuse("avoid", "a list of rectangle tables or nil")),
            }
            max_expansions =
                optional_u64(&table.raw_get::<Value>("max_expansions")?, "max_expansions")?;
            let req_id = optional_u64(&table.raw_get::<Value>("request_id")?, "request_id")?;
            if req_id.unwrap_or(0) != 0 {
                return Err(refuse("request_id", "0 or nil"));
            }
        }
        _ => return Err(refuse("options", "a table or nil")),
    }
    Ok(InteractReq::InspectRoute {
        x,
        z,
        level,
        from_x,
        from_z,
        from_level,
        allow_teleports,
        allow_wilderness,
        allow_bank_fetch,
        avoid,
        cross: Vec::new(),
        request_id: 0,
        max_expansions,
    })
}

const SHOP_BUY_KEYS: &[&str] = &["keeper", "item", "quantity"];

pub(crate) fn shop_buy_args(lua: &Lua, value: &Value) -> Result<ShopSeatArgs, Refusal> {
    let Value::Table(table) = value else {
        return Err(refuse("request", "a table"));
    };
    reject_unknown_keys(lua, table, SHOP_BUY_KEYS, STEPS_4, "request")?;
    let keeper = required_text(&table.raw_get::<Value>("keeper")?, "keeper")?;
    let item_name = required_text(&table.raw_get::<Value>("item")?, "item")?;
    let quantity = nonnegative(&table.raw_get::<Value>("quantity")?, "quantity")?;
    if keeper.is_empty() || item_name.is_empty() || quantity < 1 {
        return Err(refuse(
            "request",
            "a keeper name, an item name and a quantity from 1",
        ));
    }
    Ok(ShopSeatArgs::BuyFromKeeper {
        keeper,
        item_name,
        quantity: quantity as u32,
    })
}

const ACQUIRE_OPT_KEYS: &[&str] = &[
    "method",
    "allow_wilderness",
    "allow_teleports",
    "allow_bank_fetch",
];

fn opt_walk_bit(table: &Table, key: &'static str) -> Result<WalkBit, Refusal> {
    match table.raw_get::<Value>(key)? {
        Value::Nil => Ok(WalkBit::Inherit),
        Value::Boolean(true) => Ok(WalkBit::Allow),
        Value::Boolean(false) => Ok(WalkBit::Forbid),
        _ => Err(refuse(key, "a boolean")),
    }
}

fn parse_acquire_opts(
    lua: &Lua,
    value: &Value,
) -> Result<(AcquireMethod, NativeWalkOptions), Refusal> {
    let table = match value {
        Value::Nil => return Ok((AcquireMethod::Auto, NativeWalkOptions::default())),
        Value::Table(table) => table,
        _ => return Err(refuse("opts", "a table")),
    };
    reject_unknown_keys(lua, table, ACQUIRE_OPT_KEYS, STEPS_4, "opts")?;
    let method = match table.raw_get::<Value>("method")? {
        Value::Nil => AcquireMethod::Auto,
        Value::String(s) => {
            let text = s.to_str()?;
            let Some(parsed) = AcquireMethod::parse(&text) else {
                return Err(refuse(
                    "method",
                    "auto, bank, shop, ground, gather, or craft",
                ));
            };
            parsed
        }
        _ => return Err(refuse("method", "a string")),
    };
    let walk = NativeWalkOptions {
        allow_wilderness: opt_walk_bit(table, "allow_wilderness")?,
        allow_teleports: opt_walk_bit(table, "allow_teleports")?,
        allow_bank_fetch: opt_walk_bit(table, "allow_bank_fetch")?,
        ..NativeWalkOptions::default()
    };
    Ok((method, walk))
}

pub(crate) fn acquire_args(
    lua: &Lua,
    args: &Args,
    dry_run: bool,
) -> Result<AcquireSeatArgs, Refusal> {
    let item = required_text(args.first(), "item")?;
    let qty = match args.second() {
        Value::Nil => 1,
        v => nonnegative(v, "quantity")?,
    };
    if item.is_empty() || qty < 1 {
        return Err(refuse("acquire", "an item name and quantity >= 1"));
    }
    let (method, walk) = parse_acquire_opts(lua, args.third())?;
    Ok(AcquireSeatArgs {
        item,
        qty,
        method,
        walk,
        dry_run,
    })
}
