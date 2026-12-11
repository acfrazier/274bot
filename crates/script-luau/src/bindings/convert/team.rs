use mlua::{Function, Lua, Table, Value};
use script::interact::InteractReq;
use script::team::{
    MemberState, MemberView, Primitive, SignalScope, SignalValue, TeamError, TeamOp, TeamSnapshot,
};

use super::interact::{required_borrowed_text, required_text};
use super::settings::{reject_unknown_keys, text_list, LIST_16, LIST_17, STEPS_3, STEPS_9};
use super::values::{boolean_fallback, integer, refuse, Args, Out, Refusal, Reply, RAW_NEXT_KEY};

const SIGNAL_OPTION_KEYS: &[&str] = &["scope", "latch"];

fn team_refusal(error: TeamError) -> Refusal {
    Refusal::Detail(error.to_string())
}

/// The join row and what `api.team.join` returns: the joiner's role and the
/// roster size, or `nil` while the player's name is not known.
pub(crate) fn team_join_plan(
    lua: &Lua,
    args: &Args,
    my_name: Option<&str>,
) -> Result<(InteractReq, Out), Refusal> {
    let Value::Table(list) = args.first() else {
        return Err(refuse("roster", "a list of account names"));
    };
    let roster = text_list(lua, list, LIST_16, LIST_17, "roster")?;
    let plan = TeamOp::join(&roster, my_name).map_err(team_refusal)?;
    let out = match plan.role {
        Some(role) => {
            let seat = lua.create_table()?;
            seat.raw_set("role", role)?;
            seat.raw_set("size", plan.size)?;
            Out::One(Value::Table(seat))
        }
        None => Out::One(Value::Nil),
    };
    Ok((InteractReq::Team(plan.op), out))
}

pub(crate) fn team_leave_request() -> InteractReq {
    InteractReq::Team(TeamOp::Leave)
}

pub(crate) fn team_lead_request() -> InteractReq {
    InteractReq::Team(TeamOp::Lead)
}

fn primitive(value: &Value) -> Result<Primitive, Refusal> {
    match value {
        Value::Boolean(flag) => Ok(Primitive::Bool(*flag)),
        Value::Integer(number) => Ok(Primitive::Number(*number as f64)),
        Value::Number(number) => Ok(Primitive::Number(*number)),
        Value::String(_) => Ok(Primitive::Str(required_text(value, "value")?)),
        _ => Err(refuse(
            "value",
            "nil, a boolean, a number, a string or a flat record",
        )),
    }
}

fn record_fields(
    lua: &Lua,
    table: &Table,
    steps: &[usize],
) -> Result<Vec<(String, Primitive)>, Refusal> {
    let next_fn: Function = lua.named_registry_value(RAW_NEXT_KEY)?;
    let mut cursor = Value::Nil;
    let mut fields = Vec::new();
    for _ in steps {
        let (key, field): (Value, Value) = next_fn.call((table, cursor))?;
        match &key {
            Value::Nil => return Ok(fields),
            Value::String(_) => Vec::push(
                &mut fields,
                (required_text(&key, "value")?, primitive(&field)?),
            ),
            _ => return Err(refuse("value", "a record with string keys")),
        }
        cursor = key;
    }
    Err(refuse("value", "a record of at most 8 fields"))
}

fn signal_value(lua: &Lua, value: &Value) -> Result<SignalValue, Refusal> {
    match value {
        Value::Nil => Ok(SignalValue::Nil),
        Value::Table(table) => Ok(SignalValue::Record(record_fields(lua, table, STEPS_9)?)),
        other => match primitive(other)? {
            Primitive::Bool(flag) => Ok(SignalValue::Bool(flag)),
            Primitive::Number(number) => Ok(SignalValue::Number(number)),
            Primitive::Str(text) => Ok(SignalValue::Str(text)),
        },
    }
}

fn signal_scope(value: &Value) -> Result<SignalScope, Refusal> {
    match value {
        Value::Nil => Ok(SignalScope::Member),
        Value::String(_) => {
            let scope = required_borrowed_text(value, "scope")?;
            match &*scope {
                "member" => Ok(SignalScope::Member),
                "team" => Ok(SignalScope::Team),
                _ => Err(refuse("scope", "\"member\" or \"team\"")),
            }
        }
        _ => Err(refuse("scope", "\"member\" or \"team\" or nil")),
    }
}

pub(crate) fn team_signal_request(lua: &Lua, args: &Args) -> Result<InteractReq, Refusal> {
    let kind = required_text(args.first(), "kind")?;
    let value = signal_value(lua, args.second())?;
    let (scope, latch) = match args.third() {
        Value::Nil => (SignalScope::Member, false),
        Value::Table(options) => {
            reject_unknown_keys(lua, options, SIGNAL_OPTION_KEYS, STEPS_3, "options")?;
            (
                signal_scope(&options.raw_get::<Value>("scope")?)?,
                boolean_fallback(&options.raw_get::<Value>("latch")?, "latch")?,
            )
        }
        _ => return Err(refuse("options", "a table or nil")),
    };
    TeamOp::signal(kind, value, scope, latch)
        .map(InteractReq::Team)
        .map_err(team_refusal)
}

fn state_name(state: MemberState) -> &'static str {
    match state {
        MemberState::Active => "active",
        MemberState::Suspended => "suspended",
        MemberState::Absent => "absent",
    }
}

fn member_rows(lua: &Lua, members: &[MemberView]) -> mlua::Result<Table> {
    let out = lua.create_table()?;
    for (index, member) in members.iter().enumerate() {
        let row = lua.create_table()?;
        row.raw_set("name", lua.create_string(&member.name)?)?;
        row.raw_set("role", (index + 1) as f64)?;
        row.raw_set("state", state_name(member.state))?;
        out.raw_push(row)?;
    }
    Ok(out)
}

pub(crate) fn team_state_out(lua: &Lua, team: Option<&TeamSnapshot>) -> Reply {
    let Some(team) = team else {
        return Ok(Out::One(Value::Nil));
    };
    let out = lua.create_table()?;
    out.raw_set("role", team.role)?;
    out.raw_set("size", team.members.len() as f64)?;
    if let Some(leader) = team.leader {
        out.raw_set("leader", leader)?;
    }
    out.raw_set("isLeader", team.leader == Some(team.role))?;
    out.raw_set("members", member_rows(lua, &team.members)?)?;
    Ok(Out::One(Value::Table(out)))
}

fn primitive_value(lua: &Lua, field: &Primitive) -> mlua::Result<Value> {
    match field {
        Primitive::Bool(flag) => Ok(Value::Boolean(*flag)),
        Primitive::Number(number) => Ok(Value::Number(*number)),
        Primitive::Str(text) => Ok(Value::String(lua.create_string(text)?)),
    }
}

fn record_table(lua: &Lua, fields: &[(String, Primitive)]) -> mlua::Result<Table> {
    let out = lua.create_table()?;
    for (key, field) in fields.iter() {
        out.raw_set(lua.create_string(key)?, primitive_value(lua, field)?)?;
    }
    Ok(out)
}

fn signal_out(lua: &Lua, value: &SignalValue) -> mlua::Result<Value> {
    match value {
        SignalValue::Nil => Ok(Value::Nil),
        SignalValue::Bool(flag) => Ok(Value::Boolean(*flag)),
        SignalValue::Number(number) => Ok(Value::Number(*number)),
        SignalValue::Str(text) => Ok(Value::String(lua.create_string(text)?)),
        SignalValue::Record(fields) => Ok(Value::Table(record_table(lua, fields)?)),
    }
}

/// The role whose signal `api.team.get` reads: this member's own when the
/// second argument is omitted, a numbered member's, or `None` for the team's.
fn signal_owner(which: &Value, own: u8) -> Result<Option<u8>, Refusal> {
    match which {
        Value::Nil => Ok(Some(own)),
        Value::String(_) => {
            let named = required_borrowed_text(which, "role")?;
            match &*named {
                "team" => Ok(None),
                _ => Err(refuse("role", "a role number or \"team\"")),
            }
        }
        other => match u8::try_from(integer(other, "role")?) {
            Ok(role) if (1..=8).contains(&role) => Ok(Some(role)),
            _ => Err(refuse("role", "a role number from 1 to 8")),
        },
    }
}

pub(crate) fn team_get_out(lua: &Lua, args: &Args, team: Option<&TeamSnapshot>) -> Reply {
    let kind = required_borrowed_text(args.first(), "kind")?;
    let owner = signal_owner(args.second(), team.map_or(0, |team| team.role))?;
    let Some(team) = team else {
        return Ok(Out::One(Value::Nil));
    };
    match team.signal(&kind, owner) {
        Some(value) => Ok(Out::One(signal_out(lua, value)?)),
        None => Ok(Out::One(Value::Nil)),
    }
}
