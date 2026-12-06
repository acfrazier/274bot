//! Native ownership for the v1 GameMessages API.
//!
//! All readers use the bounded native history. The ring retains original V8
//! message DTOs in recording order and fixed metadata, without copying text.

use super::callback_v8::{self as cb, JsResult, Throw};
use crate::runtime::v8_runtime::Runtime;
use std::cell::RefCell;
use std::rc::Rc;

const CAPACITY: usize = 64;
const NAME: &str = "__rs2b0t_game_messages";
const NEGATE_SOURCE: &str = "(value) => -value";

const OP_RECORD: i32 = 0;
const OP_MARK: i32 = 1;
const OP_SINCE: i32 = 2;
const OP_SAW_SINCE: i32 = 3;
const OP_FIRST_SINCE: i32 = 4;
const OP_RECENT: i32 = 5;
const OP_RESET: i32 = 6;

const ARRAY_INDEXES: [&str; CAPACITY] = [
    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16",
    "17", "18", "19", "20", "21", "22", "23", "24", "25", "26", "27", "28", "29", "30", "31", "32",
    "33", "34", "35", "36", "37", "38", "39", "40", "41", "42", "43", "44", "45", "46", "47", "48",
    "49", "50", "51", "52", "53", "54", "55", "56", "57", "58", "59", "60", "61", "62", "63",
];

struct History {
    rows: [Option<v8::Global<v8::Object>>; CAPACITY],
    oldest: usize,
    len: usize,
    local_seq: f64,
    host_cursor: Option<i32>,
    generation: u64,
}

impl Default for History {
    fn default() -> Self {
        Self {
            rows: std::array::from_fn(|_| None),
            oldest: 0,
            len: 0,
            local_seq: 0.0,
            host_cursor: None,
            generation: 0,
        }
    }
}

impl History {
    fn clear_messages(&mut self) {
        for row in &mut self.rows {
            *row = None;
        }
        self.oldest = 0;
        self.len = 0;
        self.local_seq = 0.0;
        self.generation = self.generation.wrapping_add(1);
    }

    fn clear_session(&mut self) {
        self.clear_messages();
        self.host_cursor = None;
    }

    fn push(&mut self, row: v8::Global<v8::Object>) {
        let index = if self.len < CAPACITY {
            let index = (self.oldest + self.len) % CAPACITY;
            self.len += 1;
            index
        } else {
            let index = self.oldest;
            self.rows[index] = None;
            self.oldest = (self.oldest + 1) % CAPACITY;
            index
        };
        self.rows[index] = Some(row);
    }
}

struct ChatboxState {
    history: RefCell<History>,
    unary_minus: v8::Global<v8::Function>,
}

/// Register the single private dispatcher and initialize isolate-owned state.
pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    let unary_minus = {
        crate::runtime::v8_runtime::scope!(scope, runtime);
        let source = v8::String::new(scope, NEGATE_SOURCE)
            .ok_or_else(|| "GameMessages unary operator source".to_string())?;
        let script = v8::Script::compile(scope, source, None)
            .ok_or_else(|| "GameMessages unary operator compile".to_string())?;
        let value = script
            .run(scope)
            .ok_or_else(|| "GameMessages unary operator run".to_string())?;
        let function = v8::Local::<v8::Function>::try_from(value)
            .map_err(|_| "GameMessages unary operator function".to_string())?;
        v8::Global::new(scope, function)
    };
    let state = Rc::new(ChatboxState {
        history: RefCell::new(History::default()),
        unary_minus,
    });
    if !runtime.isolate().set_slot(state) {
        return Err("GameMessages state already installed".to_string());
    }
    cb::install(runtime, NAME, game_messages_callback)
}

/// Ingest the newly materialized posted page. The caller invokes this only
/// after a successful snapshot materialization that included chat rows.
pub(crate) fn ingest_posted(runtime: &mut Runtime) -> Result<(), String> {
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let state = state_for_scope(scope)
        .ok_or_else(|| "GameMessages native state is not installed".to_string())?;
    let page = current_lines(scope).map_err(host_throw_error)?;
    let page = v8::Local::<v8::Array>::try_from(page)
        .map_err(|_| "GameMessages posted chat page is not an array".to_string())?;
    let mut cursor = state.history.borrow().host_cursor;
    let poll = cb::Poll::default();

    for index in (0..page.length()).rev() {
        poll.check(scope).map_err(host_throw_error)?;
        let row = cb::get_index(scope, page.into(), index).map_err(host_throw_error)?;
        if let Some(host_seq) = ingest_row(scope, &state, row, cursor)? {
            cursor = Some(host_seq);
            state.history.borrow_mut().host_cursor = cursor;
        }
    }
    Ok(())
}

/// Ingest one posted chat row whose sequence is newer than `cursor`, returning
/// that sequence; an older or equal row returns `None` and records nothing.
fn ingest_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &Rc<ChatboxState>,
    row: v8::Local<'s, v8::Value>,
    cursor: Option<i32>,
) -> Result<Option<i32>, String> {
    let seq = cb::get(scope, row, "seq").map_err(host_throw_error)?;
    if !seq.is_int32() {
        return Err("GameMessages posted chat sequence is not int32".to_string());
    }
    let host_seq = seq
        .int32_value(scope)
        .ok_or_else(|| "GameMessages posted chat sequence is unavailable".to_string())?;
    if cursor.is_some_and(|seen| host_seq <= seen) {
        return Ok(None);
    }
    // Frozen BotHost.ts:81-84 records MESSAGE_GAME lines only when type === 0.
    // The posted ChatLine carries its numeric type, but not packet provenance.
    let kind = cb::get(scope, row, "type").map_err(host_throw_error)?;
    if kind.is_int32() && kind.int32_value(scope) == Some(0) {
        let text = cb::get(scope, row, "text").map_err(host_throw_error)?;
        append_record(scope, state, text).map_err(host_throw_error)?;
    }
    Ok(Some(host_seq))
}

/// Clear history and the posted-host cursor at the ResetSession boundary.
pub(crate) fn reset_session(runtime: &mut Runtime) -> Result<(), String> {
    let state = runtime
        .isolate()
        .get_slot::<Rc<ChatboxState>>()
        .cloned()
        .ok_or_else(|| "GameMessages native state is not installed".to_string())?;
    state.history.borrow_mut().clear_session();
    Ok(())
}

/// Frozen `GameMessages.mark()` read from Rust: the native history's own
/// sequence, the one `sawSince` compares (`saw_since` below). An isolate
/// without the history has the empty history's mark, 0.
pub(crate) fn native_mark(scope: &v8::PinScope) -> f64 {
    state_for_scope(scope).map_or(0.0, |state| state.history.borrow().local_seq)
}

fn state_for_scope(scope: &v8::PinScope) -> Option<Rc<ChatboxState>> {
    scope.get_slot::<Rc<ChatboxState>>().cloned()
}

fn game_messages_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = dispatch(scope, args);
    cb::finish(scope, rv, result);
}

fn dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let opcode = opcode_of(scope, &args)?;
    match opcode {
        OP_RECORD => record_op(scope, args.get(1)),
        OP_MARK => mark(scope),
        OP_SINCE => since(scope, args.get(1)),
        OP_SAW_SINCE => saw_since(scope, args.get(1), args.get(2)),
        OP_FIRST_SINCE => first_since(scope, args.get(1), args.get(2)),
        OP_RECENT => recent(scope, args.get(1)),
        OP_RESET => reset_op(scope),
        _ => Err(cb::type_error(scope, "unknown GameMessages opcode")),
    }
}

/// The int32 opcode in argument 0.
fn opcode_of<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, i32> {
    let opcode = args.get(0);
    if !opcode.is_int32() {
        return Err(cb::type_error(scope, "GameMessages opcode must be int32"));
    }
    opcode
        .int32_value(scope)
        .ok_or_else(|| cb::type_error(scope, "GameMessages opcode must be int32"))
}

fn installed_state<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Rc<ChatboxState>> {
    state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "GameMessages state is not installed"))
}

fn record_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    record: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let state = installed_state(scope)?;
    append_record(scope, &state, record)?;
    Ok(v8::undefined(scope).into())
}

fn reset_op<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let state = installed_state(scope)?;
    state.history.borrow_mut().clear_messages();
    Ok(v8::undefined(scope).into())
}

/// Read `globalThis.__rs2b0t_host || {}`, then its snapshot and chat page,
/// with the shim's short-circuiting truthiness and observable property reads.
fn current_lines<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    let global_this = cb::get(scope, global.into(), "globalThis")?;
    let host = cb::get(scope, global_this, "__rs2b0t_host")?;
    let host = if cb::truthy(scope, host) {
        host
    } else {
        v8::Object::new(scope).into()
    };
    let snapshot = cb::get(scope, host, "snapshot")?;
    let snapshot = if cb::truthy(scope, snapshot) {
        snapshot
    } else {
        v8::Object::new(scope).into()
    };
    let lines = cb::get(scope, snapshot, "chat_lines")?;
    Ok(if cb::truthy(scope, lines) {
        lines
    } else {
        v8::Array::new(scope, 0).into()
    })
}

fn append_record<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ChatboxState,
    text: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    let seq = {
        let mut history = state.history.borrow_mut();
        history.local_seq += 1.0;
        history.local_seq
    };
    let seq = v8::Number::new(scope, seq).into();
    let dto = cb::object(scope, &[("seq", seq), ("text", text)])?;
    let dto = v8::Local::<v8::Object>::try_from(dto)
        .map_err(|_| cb::type_error(scope, "could not create GameMessages record"))?;
    state.history.borrow_mut().push(v8::Global::new(scope, dto));
    Ok(())
}

fn mark<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "GameMessages state is not installed"))?;
    let sequence = state.history.borrow().local_seq;
    Ok(v8::Number::new(scope, sequence).into())
}

fn since<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    mark: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "GameMessages state is not installed"))?;
    let (rows, generation) = history_view(scope, &state)?;
    let filter = cb::get(scope, rows.into(), "filter")?;
    let predicate = v8::Function::builder(history_since_callback)
        .data(mark)
        .length(1)
        .build(scope)
        .ok_or_else(|| cb::type_error(scope, "could not create GameMessages filter callback"))?;
    refresh_view_if_current(scope, &state, rows, generation)?;
    cb::call(
        scope,
        filter,
        rows.into(),
        &[predicate.into()],
        "ring.filter",
    )
}

fn saw_since<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    mark: v8::Local<'s, v8::Value>,
    pattern: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "GameMessages state is not installed"))?;
    let (rows, generation) = history_view(scope, &state)?;
    let some = cb::get(scope, rows.into(), "some")?;
    let data = pair_data(scope, mark, pattern)?;
    let predicate = v8::Function::builder(history_match_callback)
        .data(data.into())
        .length(1)
        .build(scope)
        .ok_or_else(|| cb::type_error(scope, "could not create GameMessages some callback"))?;
    refresh_view_if_current(scope, &state, rows, generation)?;
    cb::call(scope, some, rows.into(), &[predicate.into()], "ring.some")
}

fn first_since<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    mark: v8::Local<'s, v8::Value>,
    pattern: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "GameMessages state is not installed"))?;
    let (rows, generation) = history_view(scope, &state)?;
    let find = cb::get(scope, rows.into(), "find")?;
    let data = pair_data(scope, mark, pattern)?;
    let predicate = v8::Function::builder(history_match_callback)
        .data(data.into())
        .length(1)
        .build(scope)
        .ok_or_else(|| cb::type_error(scope, "could not create GameMessages find callback"))?;
    refresh_view_if_current(scope, &state, rows, generation)?;
    cb::call(scope, find, rows.into(), &[predicate.into()], "ring.find")
}

fn recent<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    limit: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "GameMessages state is not installed"))?;
    let zero = v8::Integer::new(scope, 0).into();
    if cb::le(scope, limit, zero)? {
        return Ok(v8::Array::new(scope, 0).into());
    }
    if state.history.borrow().len == 0 {
        return Ok(v8::Array::new(scope, 0).into());
    }

    let (rows, generation) = history_view(scope, &state)?;
    let slice = cb::get(scope, rows.into(), "slice")?;
    let unary_minus = v8::Local::new(scope, &state.unary_minus);
    let undefined = v8::undefined(scope).into();
    let negative_limit = cb::call(
        scope,
        unary_minus.into(),
        undefined,
        &[limit],
        "unary minus",
    )?;
    refresh_view_if_current(scope, &state, rows, generation)?;
    let sliced = cb::call(scope, slice, rows.into(), &[negative_limit], "ring.slice")?;
    cb::call_method(scope, sliced, "reverse", &[], "sliced.reverse")
}

fn history_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ChatboxState,
) -> JsResult<'s, (v8::Local<'s, v8::Array>, u64)> {
    let history = state.history.borrow();
    let rows = v8::Array::new(scope, history.len as i32);
    for offset in 0..history.len {
        let index = (history.oldest + offset) % CAPACITY;
        let row = v8::Local::new(
            scope,
            history.rows[index]
                .as_ref()
                .expect("occupied GameMessages ring slot"),
        );
        set_array_data(scope, rows, offset, row.into())?;
    }
    Ok((rows, history.generation))
}

fn refresh_view_if_current<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ChatboxState,
    rows: v8::Local<'s, v8::Array>,
    generation: u64,
) -> JsResult<'s, ()> {
    let history = state.history.borrow();
    if history.generation != generation {
        return Ok(());
    }
    let length = v8::String::new(scope, "length").unwrap_or_else(|| v8::String::empty(scope));
    let length_value = v8::Integer::new(scope, history.len as i32);
    let changed = cb::catching(scope, |scope| {
        rows.set(scope, length.into(), length_value.into())
    })?;
    if !changed {
        return Err(cb::type_error(
            scope,
            "could not refresh GameMessages history view",
        ));
    }
    for offset in 0..history.len {
        let index = (history.oldest + offset) % CAPACITY;
        let row = v8::Local::new(
            scope,
            history.rows[index]
                .as_ref()
                .expect("occupied GameMessages ring slot"),
        );
        set_array_data(scope, rows, offset, row.into())?;
    }
    Ok(())
}

fn set_array_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    index: usize,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    let key =
        v8::String::new(scope, ARRAY_INDEXES[index]).unwrap_or_else(|| v8::String::empty(scope));
    let created = cb::catching(scope, |scope| {
        array.create_data_property(scope, key.into(), value)
    })?;
    if created {
        Ok(())
    } else {
        Err(cb::type_error(
            scope,
            "could not materialize GameMessages history",
        ))
    }
}

fn pair_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    first: v8::Local<'s, v8::Value>,
    second: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Array>> {
    let data = v8::Array::new(scope, 2);
    set_array_data(scope, data, 0, first)?;
    set_array_data(scope, data, 1, second)?;
    Ok(data)
}

fn history_since_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let row = args.get(0);
        let seq = cb::get(scope, row, "seq")?;
        let newer = cb::gt(scope, seq, args.data())?;
        Ok(v8::Boolean::new(scope, newer).into())
    })();
    cb::finish(scope, rv, result);
}

fn history_match_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = match history_match(scope, args.get(0), args.data()) {
        Ok(value) => Ok(v8::Boolean::new(scope, value).into()),
        Err(error) => Err(error),
    };
    cb::finish(scope, rv, result);
}

fn history_match<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Value>,
    data: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    let seq = cb::get(scope, row, "seq")?;
    let mark = cb::get_index(scope, data, 0)?;
    if !cb::gt(scope, seq, mark)? {
        return Ok(false);
    }
    let text = cb::get(scope, row, "text")?;
    let pattern = cb::get_index(scope, data, 1)?;
    matches(scope, pattern, text)
}

fn matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pattern: v8::Local<'s, v8::Value>,
    text: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    let zero = v8::Integer::new(scope, 0).into();
    let last_index = cb::string(scope, "lastIndex");
    cb::assign(scope, pattern, last_index, zero)?;
    let test = cb::get(scope, pattern, "test")?;
    let result = cb::call(scope, test, pattern, &[text], "pattern.test")?;
    Ok(cb::truthy(scope, result))
}

fn host_throw_error<'s>(error: Throw<'s>) -> String {
    match error {
        Throw::Value(_) => "GameMessages posted chat access threw".to_string(),
        Throw::Terminated => "GameMessages posted chat access terminated".to_string(),
    }
}
