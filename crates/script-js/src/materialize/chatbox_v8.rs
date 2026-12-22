//! Native ownership for the v1 GameMessages API.
//!
//! All readers use the bounded native history. The ring retains original JS
//! message DTOs in recording order and fixed metadata, without copying text.

use super::callback_v8::{self as cb, CallArgs, JsResult, RootVal, Scope, Throw, Val};
use crate::js_engine::{RootFn, RootObj};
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

struct History {
    rows: [Option<RootObj>; CAPACITY],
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

    fn push(&mut self, row: RootObj) {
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
    unary_minus: RootFn,
}

/// Register the single private dispatcher and initialize context-owned state.
pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    let unary_minus = runtime.with_scope(|scope| {
        let function = scope
            .eval(NEGATE_SOURCE)
            .map_err(|_| "GameMessages unary operator run".to_string())?
            .as_fn()
            .ok_or_else(|| "GameMessages unary operator function".to_string())?;
        Ok::<_, String>(RootFn::new(scope, function))
    })?;
    let state = Rc::new(ChatboxState {
        history: RefCell::new(History::default()),
        unary_minus,
    });
    if !runtime.set_slot(state) {
        return Err("GameMessages state already installed".to_string());
    }
    cb::install(runtime, NAME, game_messages_callback)
}

/// Ingest the newly materialized posted page. The caller invokes this only
/// after a successful snapshot materialization that included chat rows.
pub(crate) fn ingest_posted(runtime: &mut Runtime) -> Result<(), String> {
    runtime.with_scope(|scope| {
        let state = state_for_scope(scope)
            .ok_or_else(|| "GameMessages native state is not installed".to_string())?;
        let page = current_lines(scope).map_err(host_throw_error)?;
        let page = page
            .as_arr()
            .ok_or_else(|| "GameMessages posted chat page is not an array".to_string())?;
        let mut cursor = state.history.borrow().host_cursor;
        let poll = cb::Poll::default();

        for index in (0..page.len()).rev() {
            poll.check(scope).map_err(host_throw_error)?;
            let row = page.get(scope, index).map_err(host_throw_error)?;
            if let Some(host_seq) = ingest_row(scope, &state, &row, cursor)? {
                cursor = Some(host_seq);
                state.history.borrow_mut().host_cursor = cursor;
            }
        }
        Ok(())
    })
}

/// `value` as an int32 (V8's `IsInt32`): an integral number in range, not `-0`.
fn int32_of(value: &Val<'_>) -> Option<i32> {
    value
        .as_small_integer()
        .and_then(|number| i32::try_from(number).ok())
}

/// Ingest one posted chat row whose sequence is newer than `cursor`, returning
/// that sequence; an older or equal row returns `None` and records nothing.
fn ingest_row<'js>(
    scope: &Scope<'js>,
    state: &Rc<ChatboxState>,
    row: &Val<'js>,
    cursor: Option<i32>,
) -> Result<Option<i32>, String> {
    let seq = cb::get(scope, row, "seq").map_err(host_throw_error)?;
    let host_seq = int32_of(&seq)
        .ok_or_else(|| "GameMessages posted chat sequence is not int32".to_string())?;
    if cursor.is_some_and(|seen| host_seq <= seen) {
        return Ok(None);
    }
    // Frozen BotHost.ts:81-84 records MESSAGE_GAME lines only when type === 0.
    // The posted ChatLine carries its numeric type, but not packet provenance.
    let kind = cb::get(scope, row, "type").map_err(host_throw_error)?;
    if int32_of(&kind) == Some(0) {
        let text = cb::get(scope, row, "text").map_err(host_throw_error)?;
        append_record(scope, state, text).map_err(host_throw_error)?;
    }
    Ok(Some(host_seq))
}

/// Clear history and the posted-host cursor at the ResetSession boundary.
pub(crate) fn reset_session(runtime: &mut Runtime) -> Result<(), String> {
    let state = runtime
        .slot::<ChatboxState>()
        .ok_or_else(|| "GameMessages native state is not installed".to_string())?;
    state.history.borrow_mut().clear_session();
    Ok(())
}

/// Frozen `GameMessages.mark()` read from Rust: the native history's own
/// sequence, the one `sawSince` compares (`saw_since` below). A context
/// without the history has the empty history's mark, 0.
pub(crate) fn native_mark(scope: &Scope<'_>) -> f64 {
    state_for_scope(scope).map_or(0.0, |state| state.history.borrow().local_seq)
}

fn state_for_scope(scope: &Scope<'_>) -> Option<Rc<ChatboxState>> {
    crate::runtime::v8_runtime::slot::<ChatboxState>(scope)
}

fn game_messages_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let opcode = opcode_of(scope, &args)?;
    match opcode {
        OP_RECORD => record_op(scope, args.get(scope, 1)),
        OP_MARK => mark(scope),
        OP_SINCE => since(scope, args.get(scope, 1)),
        OP_SAW_SINCE => saw_since(scope, args.get(scope, 1), args.get(scope, 2)),
        OP_FIRST_SINCE => first_since(scope, args.get(scope, 1), args.get(scope, 2)),
        OP_RECENT => recent(scope, args.get(scope, 1)),
        OP_RESET => reset_op(scope),
        _ => Err(cb::type_error(scope, "unknown GameMessages opcode")),
    }
}

/// The int32 opcode in argument 0.
fn opcode_of<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, i32> {
    int32_of(&args.get(scope, 0))
        .ok_or_else(|| cb::type_error(scope, "GameMessages opcode must be int32"))
}

fn installed_state<'js>(scope: &Scope<'js>) -> JsResult<'js, Rc<ChatboxState>> {
    state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "GameMessages state is not installed"))
}

fn record_op<'js>(scope: &Scope<'js>, record: Val<'js>) -> JsResult<'js, Val<'js>> {
    let state = installed_state(scope)?;
    append_record(scope, &state, record)?;
    Ok(scope.undefined())
}

fn reset_op<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let state = installed_state(scope)?;
    state.history.borrow_mut().clear_messages();
    Ok(scope.undefined())
}

/// Read `globalThis.__rs2b0t_host || {}`, then its snapshot and chat page,
/// with the shim's short-circuiting truthiness and observable property reads.
fn current_lines<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let global_this = scope.global().get(scope, "globalThis")?;
    let host = cb::get(scope, &global_this, "__rs2b0t_host")?;
    let host = if cb::truthy(&host) {
        host
    } else {
        scope.new_object()?.into_val()
    };
    let snapshot = cb::get(scope, &host, "snapshot")?;
    let snapshot = if cb::truthy(&snapshot) {
        snapshot
    } else {
        scope.new_object()?.into_val()
    };
    let lines = cb::get(scope, &snapshot, "chat_lines")?;
    Ok(if cb::truthy(&lines) {
        lines
    } else {
        scope.new_array()?.into_val()
    })
}

fn append_record<'js>(
    scope: &Scope<'js>,
    state: &ChatboxState,
    text: Val<'js>,
) -> JsResult<'js, ()> {
    let seq = {
        let mut history = state.history.borrow_mut();
        history.local_seq += 1.0;
        history.local_seq
    };
    let seq = scope.num(seq);
    let dto = cb::object(scope, &[("seq", seq), ("text", text)])?
        .as_obj()
        .ok_or_else(|| cb::type_error(scope, "could not create GameMessages record"))?;
    state.history.borrow_mut().push(RootObj::new(scope, dto));
    Ok(())
}

fn mark<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let state = installed_state(scope)?;
    let sequence = state.history.borrow().local_seq;
    Ok(scope.num(sequence))
}

fn since<'js>(scope: &Scope<'js>, mark: Val<'js>) -> JsResult<'js, Val<'js>> {
    let state = installed_state(scope)?;
    let (rows, generation) = history_view(scope, &state)?;
    let filter = cb::get(scope, &rows, "filter")?;
    let mark = RootVal::new(scope, mark);
    let predicate = scope
        .new_fn(move |scope, args| history_since_callback(scope, &args, &mark))?
        .into_val();
    refresh_view_if_current(scope, &state, &rows, generation)?;
    cb::call(scope, &filter, rows, &[predicate], "ring.filter")
}

fn saw_since<'js>(
    scope: &Scope<'js>,
    mark: Val<'js>,
    pattern: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let state = installed_state(scope)?;
    let (rows, generation) = history_view(scope, &state)?;
    let some = cb::get(scope, &rows, "some")?;
    let predicate = match_predicate(scope, mark, pattern)?;
    refresh_view_if_current(scope, &state, &rows, generation)?;
    cb::call(scope, &some, rows, &[predicate], "ring.some")
}

fn first_since<'js>(
    scope: &Scope<'js>,
    mark: Val<'js>,
    pattern: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let state = installed_state(scope)?;
    let (rows, generation) = history_view(scope, &state)?;
    let find = cb::get(scope, &rows, "find")?;
    let predicate = match_predicate(scope, mark, pattern)?;
    refresh_view_if_current(scope, &state, &rows, generation)?;
    cb::call(scope, &find, rows, &[predicate], "ring.find")
}

/// `row => row.seq > mark && pattern.test(row.text)`.
fn match_predicate<'js>(
    scope: &Scope<'js>,
    mark: Val<'js>,
    pattern: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let mark = RootVal::new(scope, mark);
    let pattern = RootVal::new(scope, pattern);
    Ok(scope
        .new_fn(move |scope, args| history_match_callback(scope, &args, &mark, &pattern))?
        .into_val())
}

fn recent<'js>(scope: &Scope<'js>, limit: Val<'js>) -> JsResult<'js, Val<'js>> {
    let state = installed_state(scope)?;
    let zero = scope.int(0);
    if cb::le(scope, limit.clone(), zero)? {
        return Ok(scope.new_array()?.into_val());
    }
    if state.history.borrow().len == 0 {
        return Ok(scope.new_array()?.into_val());
    }

    let (rows, generation) = history_view(scope, &state)?;
    let slice = cb::get(scope, &rows, "slice")?;
    let unary_minus = state
        .unary_minus
        .open(scope)
        .ok_or_else(|| cb::type_error(scope, "GameMessages unary operator is unavailable"))?;
    let negative_limit = unary_minus.call(scope, scope.undefined(), &[limit])?;
    refresh_view_if_current(scope, &state, &rows, generation)?;
    let sliced = cb::call(scope, &slice, rows, &[negative_limit], "ring.slice")?;
    cb::call_method(scope, &sliced, "reverse", &[], "sliced.reverse")
}

fn ring_row<'js>(scope: &Scope<'js>, history: &History, offset: usize) -> JsResult<'js, Val<'js>> {
    let index = (history.oldest + offset) % CAPACITY;
    history.rows[index]
        .as_ref()
        .and_then(|row| row.open(scope))
        .map(|row| row.into_val())
        .ok_or_else(|| cb::type_error(scope, "GameMessages ring slot is empty"))
}

fn history_view<'js>(scope: &Scope<'js>, state: &ChatboxState) -> JsResult<'js, (Val<'js>, u64)> {
    let history = state.history.borrow();
    let rows = scope.new_array()?;
    for offset in 0..history.len {
        rows.set(scope, offset, ring_row(scope, &history, offset)?)?;
    }
    Ok((rows.into_val(), history.generation))
}

fn refresh_view_if_current<'js>(
    scope: &Scope<'js>,
    state: &ChatboxState,
    rows: &Val<'js>,
    generation: u64,
) -> JsResult<'js, ()> {
    let history = state.history.borrow();
    if history.generation != generation {
        return Ok(());
    }
    let array = rows
        .as_arr()
        .ok_or_else(|| cb::type_error(scope, "could not refresh GameMessages history view"))?;
    if let Some(object) = rows.as_obj() {
        object.set(scope, "length", scope.num(history.len as f64))?;
    }
    for offset in 0..history.len {
        array.set(scope, offset, ring_row(scope, &history, offset)?)?;
    }
    Ok(())
}

fn history_since_callback<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    mark: &RootVal,
) -> JsResult<'js, Val<'js>> {
    let seq = cb::get(scope, &args.get(scope, 0), "seq")?;
    let newer = cb::gt(scope, seq, mark.open(scope))?;
    Ok(scope.bool(newer))
}

fn history_match_callback<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    mark: &RootVal,
    pattern: &RootVal,
) -> JsResult<'js, Val<'js>> {
    let row = args.get(scope, 0);
    let seq = cb::get(scope, &row, "seq")?;
    if !cb::gt(scope, seq, mark.open(scope))? {
        return Ok(scope.bool(false));
    }
    let text = cb::get(scope, &row, "text")?;
    Ok(scope.bool(matches(scope, pattern.open(scope), text)?))
}

fn matches<'js>(scope: &Scope<'js>, pattern: Val<'js>, text: Val<'js>) -> JsResult<'js, bool> {
    let zero = scope.int(0);
    let last_index = cb::string(scope, "lastIndex");
    cb::assign(scope, pattern.clone(), last_index, zero)?;
    let test = cb::get(scope, &pattern, "test")?;
    let result = cb::call(scope, &test, pattern, &[text], "pattern.test")?;
    Ok(cb::truthy(&result))
}

fn host_throw_error(error: Throw<'_>) -> String {
    match error {
        Throw::Value(_) => "GameMessages posted chat access threw".to_string(),
        Throw::Terminated => "GameMessages posted chat access terminated".to_string(),
    }
}
