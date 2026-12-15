use mlua::{Lua, Table, Value};
use script::native::request::NativeKind;
use script::native::seat::SeatTerminal;
use script::native::WalkCancelReason;
use script::surface::client::{Awaited, SeatCompletion, WalkCompletion};

/// The value that resumes an awaited binding. Session and progress awaits
/// resume with the JS v2 outcome shape; bank awaits return a tagged seat
/// result; a keeper purchase returns its receipt; a walk returns its result
/// table, and `api.wait` returns nil.
pub(crate) fn completion(
    lua: &Lua,
    awaited: Option<Awaited>,
    completion: &SeatCompletion,
) -> mlua::Result<Value> {
    match completion {
        SeatCompletion::Terminal { result, value } => {
            terminal_result(lua, awaited, result.outcome, value.as_deref()).map(Value::Table)
        }
        SeatCompletion::Gather(end) => {
            session_done_result(lua, serde_json::Value::from(end.clone())).map(Value::Table)
        }
        SeatCompletion::Combat(end) => {
            session_done_result(lua, serde_json::Value::from(end.clone())).map(Value::Table)
        }
        SeatCompletion::Progress(page) => {
            session_done_result(lua, serde_json::Value::from(page.clone())).map(Value::Table)
        }
        SeatCompletion::Walk(walk) => walk_result(lua, walk).map(Value::Table),
        SeatCompletion::Aborted { awaited, reason } => aborted_result(lua, *awaited, *reason),
        SeatCompletion::NextTick => Ok(Value::Nil),
    }
}

fn terminal_result(
    lua: &Lua,
    awaited: Option<Awaited>,
    outcome: SeatTerminal,
    value: Option<&[u8]>,
) -> mlua::Result<Table> {
    if is_session_family(awaited) {
        session_terminal_result(lua, outcome)
    } else if is_shop(awaited) {
        shop_receipt(lua, outcome, value)
    } else if is_acquire(awaited) {
        acquire_receipt(lua, outcome, value)
    } else {
        bank_result(lua, outcome, value)
    }
}

fn aborted_result(
    lua: &Lua,
    awaited: Awaited,
    reason: api::script_contract::AbortReason,
) -> mlua::Result<Value> {
    match awaited {
        Awaited::NextTick => Ok(Value::Nil),
        Awaited::Walk { .. } => walk_aborted_result(lua, reason).map(Value::Table),
        Awaited::Seat { .. } if is_session_family(Some(awaited)) => {
            session_aborted_result(lua, reason).map(Value::Table)
        }
        Awaited::Seat { .. } if is_shop(Some(awaited)) => {
            shop_receipt(lua, SeatTerminal::Aborted(reason), None).map(Value::Table)
        }
        Awaited::Seat { .. } if is_acquire(Some(awaited)) => {
            acquire_receipt(lua, SeatTerminal::Aborted(reason), None).map(Value::Table)
        }
        Awaited::Seat { .. } => {
            bank_result(lua, SeatTerminal::Aborted(reason), None).map(Value::Table)
        }
    }
}

fn is_session_family(awaited: Option<Awaited>) -> bool {
    matches!(
        awaited,
        Some(Awaited::Seat {
            kind: NativeKind::Gather | NativeKind::Combat | NativeKind::QuestProgress,
            ..
        })
    )
}

fn is_shop(awaited: Option<Awaited>) -> bool {
    matches!(
        awaited,
        Some(Awaited::Seat {
            kind: NativeKind::Shop,
            ..
        })
    )
}

fn is_acquire(awaited: Option<Awaited>) -> bool {
    matches!(
        awaited,
        Some(Awaited::Seat {
            kind: NativeKind::Acquire,
            ..
        })
    )
}

fn acquire_receipt(lua: &Lua, outcome: SeatTerminal, value: Option<&[u8]>) -> mlua::Result<Table> {
    let result = lua.create_table()?;
    match (outcome, value) {
        (SeatTerminal::Done, Some(bytes)) => {
            let receipt = script::channel::decode(bytes).map_err(|error| {
                mlua::Error::RuntimeError(format!("acquire receipt is invalid: {error}"))
            })?;
            return match channel_value(lua, receipt)? {
                Value::Table(table) => Ok(table),
                _ => Err(mlua::Error::RuntimeError(
                    "acquire receipt is not a record".to_owned(),
                )),
            };
        }
        (SeatTerminal::Refused(reason), _) => {
            result.raw_set("reason", format!("refused: {reason:?}"))?;
        }
        (SeatTerminal::Aborted(reason), _) => {
            result.raw_set("reason", format!("aborted: {}", abort_reason(reason)))?;
        }
        (SeatTerminal::Done | SeatTerminal::Failed, _) => {
            result.raw_set("reason", "failed")?;
        }
    }
    result.raw_set("ok", false)?;
    result.raw_set("complete", false)?;
    result.raw_set("status", "blocked")?;
    result.raw_set("held", 0)?;
    Ok(result)
}

/// The keeper purchase receipt `{ bought, held, refusal }`. A purchase that
/// did not finish reports nothing bought and why in `refusal`.
fn shop_receipt(lua: &Lua, outcome: SeatTerminal, value: Option<&[u8]>) -> mlua::Result<Table> {
    let result = lua.create_table()?;
    match (outcome, value) {
        (SeatTerminal::Done, Some(bytes)) => {
            let receipt = script::channel::decode(bytes).map_err(|error| {
                mlua::Error::RuntimeError(format!("shop receipt is invalid: {error}"))
            })?;
            return match channel_value(lua, receipt)? {
                Value::Table(table) => Ok(table),
                _ => Err(mlua::Error::RuntimeError(
                    "shop receipt is not a record".to_owned(),
                )),
            };
        }
        (SeatTerminal::Refused(reason), _) => {
            result.raw_set("refusal", format!("refused: {reason:?}"))?;
        }
        (SeatTerminal::Aborted(reason), _) => {
            result.raw_set("refusal", format!("aborted: {}", abort_reason(reason)))?;
        }
        (SeatTerminal::Done | SeatTerminal::Failed, _) => {
            result.raw_set("refusal", "failed")?;
        }
    }
    result.raw_set("bought", 0)?;
    result.raw_set("held", 0)?;
    Ok(result)
}

fn session_done_result(lua: &Lua, value: serde_json::Value) -> mlua::Result<Table> {
    let result = lua.create_table()?;
    result.raw_set("kind", "done")?;
    result.raw_set("value", channel_value(lua, value)?)?;
    Ok(result)
}

fn session_aborted_result(
    lua: &Lua,
    reason: api::script_contract::AbortReason,
) -> mlua::Result<Table> {
    let result = lua.create_table()?;
    result.raw_set("kind", "aborted")?;
    result.raw_set("reason", abort_reason(reason))?;
    Ok(result)
}

fn session_terminal_result(lua: &Lua, outcome: SeatTerminal) -> mlua::Result<Table> {
    let result = lua.create_table()?;
    match outcome {
        SeatTerminal::Refused(reason) => {
            result.raw_set("kind", "refused")?;
            result.raw_set("reason", reason.to_string())?;
        }
        SeatTerminal::Aborted(reason) => {
            result.raw_set("kind", "aborted")?;
            result.raw_set("reason", abort_reason(reason))?;
        }
        SeatTerminal::Done => {
            result.raw_set("kind", "done")?;
        }
        SeatTerminal::Failed => {
            result.raw_set("kind", "refused")?;
            result.raw_set("reason", "failed")?;
        }
    }
    Ok(result)
}

/// A typed bank terminal with the optional value published by the slot.
fn bank_result(lua: &Lua, outcome: SeatTerminal, value: Option<&[u8]>) -> mlua::Result<Table> {
    let result = lua.create_table()?;
    let (status, reason) = match outcome {
        SeatTerminal::Done => ("done", None),
        SeatTerminal::Failed => ("failed", None),
        SeatTerminal::Refused(reason) => ("refused", Some(format!("{reason:?}"))),
        SeatTerminal::Aborted(reason) => ("aborted", Some(abort_reason(reason).to_owned())),
    };
    result.raw_set("status", status)?;
    result.raw_set("has_value", value.is_some())?;
    if let Some(bytes) = value {
        let value = script::channel::decode(bytes).map_err(|error| {
            mlua::Error::RuntimeError(format!("bank seat result is invalid: {error}"))
        })?;
        result.raw_set("value", channel_value(lua, value)?)?;
    }
    if let Some(reason) = reason {
        result.raw_set("reason", reason)?;
    }
    Ok(result)
}

/// Convert the bounded structured-clone value to the corresponding Luau value.
fn channel_value(lua: &Lua, value: serde_json::Value) -> mlua::Result<Value> {
    match value {
        serde_json::Value::Null => Ok(Value::Nil),
        serde_json::Value::Bool(value) => Ok(Value::Boolean(value)),
        serde_json::Value::Number(number) => number
            .as_f64()
            .map(Value::Number)
            .ok_or_else(|| mlua::Error::RuntimeError("bank result number is invalid".to_owned())),
        serde_json::Value::String(value) => Ok(Value::String(lua.create_string(value)?)),
        serde_json::Value::Array(values) => {
            let table = lua.create_table()?;
            for (index, value) in values.into_iter().enumerate() {
                table.raw_set((index + 1) as i64, channel_value(lua, value)?)?;
            }
            Ok(Value::Table(table))
        }
        serde_json::Value::Object(values) => {
            let table = lua.create_table()?;
            for (key, value) in values {
                table.raw_set(key, channel_value(lua, value)?)?;
            }
            Ok(Value::Table(table))
        }
    }
}

/// The walk outcome fields of the JS v2 snapshot, without their
/// `walk_outcome_` prefix, plus `ok`.
fn walk_result(lua: &Lua, walk: &WalkCompletion) -> mlua::Result<Table> {
    let result = lua.create_table()?;
    result.raw_set("ok", !walk.failed)?;
    result.raw_set("failed", walk.failed)?;
    result.raw_set("x", walk.x)?;
    result.raw_set("z", walk.z)?;
    result.raw_set("level", walk.level)?;
    result.raw_set("radius", walk.radius)?;
    result.raw_set("blocked", walk.blocked)?;
    result.raw_set("no_path", walk.no_path)?;
    result.raw_set("allow_teleports", walk.allow_teleports)?;
    result.raw_set(
        "cancel_reason",
        match walk.cancel_reason {
            WalkCancelReason::None => "none",
            WalkCancelReason::UserInput => "user-input",
        },
    )?;
    result.raw_set("request_id", walk.id.get() as f64)?;
    result.raw_set("generation", walk.generation as f64)?;
    result.raw_set("seq", walk.sequence as f64)?;
    Ok(result)
}

fn walk_aborted_result(
    lua: &Lua,
    reason: api::script_contract::AbortReason,
) -> mlua::Result<Table> {
    let result = lua.create_table()?;
    result.raw_set("ok", false)?;
    result.raw_set("failed", true)?;
    result.raw_set("aborted", abort_reason(reason))?;
    Ok(result)
}

fn abort_reason(reason: api::script_contract::AbortReason) -> &'static str {
    match reason {
        api::script_contract::AbortReason::Reset => "reset",
        api::script_contract::AbortReason::Superseded => "superseded",
        api::script_contract::AbortReason::Terminated => "terminated",
        api::script_contract::AbortReason::UserInput => "user-input",
        api::script_contract::AbortReason::ParentAborted => "parent-aborted",
    }
}

/// The pieces of an `api.combat.neural` result: outcome, ticks, flee reason and error.
#[cfg(feature = "neural-combat")]
type NeuralParts = (&'static str, u32, Option<&'static str>, Option<String>);

#[cfg(feature = "neural-combat")]
fn neural_stopped(error: Option<String>) -> NeuralParts {
    ("stopped", 0, None, error)
}

#[cfg(feature = "neural-combat")]
fn neural_failed(error: &str) -> NeuralParts {
    ("failed", 0, None, Some(error.to_owned()))
}

#[cfg(feature = "neural-combat")]
fn neural_end_parts(end: &script::api_combat::CombatEnd) -> NeuralParts {
    use script::api_combat::CombatEnd;
    match end {
        CombatEnd::Neural {
            outcome,
            ticks,
            error,
            ..
        } => (
            outcome.as_str(),
            *ticks,
            outcome
                .flee_reason()
                .map(script::neural_combat::NeuralRipcordReason::as_str),
            error.as_deref().map(str::to_owned),
        ),
        CombatEnd::Interrupted { cause, .. } => {
            neural_stopped(Some(format!("interrupted: {}", cause.as_str())))
        }
        CombatEnd::Stopped { .. } => neural_stopped(None),
        CombatEnd::Refused { reason, .. } | CombatEnd::Failed { reason, .. } => {
            neural_failed(reason)
        }
        CombatEnd::Fought { .. } => neural_failed("a fight outcome answered a neural request"),
    }
}

#[cfg(feature = "neural-combat")]
fn neural_terminal_parts(outcome: SeatTerminal) -> NeuralParts {
    match outcome {
        SeatTerminal::Refused(reason) => neural_failed(&format!("refused: {reason:?}")),
        SeatTerminal::Aborted(reason) => {
            neural_stopped(Some(format!("aborted: {}", abort_reason(reason))))
        }
        SeatTerminal::Done | SeatTerminal::Failed => {
            neural_failed("the session reported no outcome")
        }
    }
}

/// The `api.combat.neural` result `{ outcome, ticks, reason?, error? }`. A session that
/// never ran, or whose wait the run ended, reports why in `error`.
#[cfg(feature = "neural-combat")]
pub(crate) fn neural_completion(lua: &Lua, completion: &SeatCompletion) -> mlua::Result<Value> {
    let (outcome, ticks, reason, error) = match completion {
        SeatCompletion::Combat(end) => neural_end_parts(end),
        SeatCompletion::Terminal { result, .. } => neural_terminal_parts(result.outcome),
        SeatCompletion::Aborted { reason, .. } => {
            neural_stopped(Some(format!("aborted: {}", abort_reason(*reason))))
        }
        _ => neural_failed("unexpected completion of a neural combat session"),
    };
    let result = lua.create_table()?;
    result.raw_set("outcome", outcome)?;
    result.raw_set("ticks", ticks)?;
    if let Some(reason) = reason {
        result.raw_set("reason", reason)?;
    }
    if let Some(error) = error {
        result.raw_set("error", error)?;
    }
    Ok(Value::Table(result))
}
