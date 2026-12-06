//! The bounded interact queue: lineage captured beside each row the JS queue admits.

use super::snapshot::{array_data_index, interaction_data_field, snapshot_interact_row};
use super::{
    interact_capacity, resolve_lineage, state_for_runtime, state_for_scope, CarrierState, Lineage,
    MAX_CAPTURED_INTERACT_ROWS,
};
use crate::machine::CapturedLineage;
use crate::materialize::callback_v8::{self, Throw};
use crate::runtime::v8_runtime::Runtime;
use std::cell::Cell;
use std::rc::Rc;

struct InteractPushGuard<'a>(&'a Cell<bool>);

impl<'a> InteractPushGuard<'a> {
    fn enter(active: &'a Cell<bool>) -> Option<Self> {
        if active.replace(true) {
            None
        } else {
            Some(Self(active))
        }
    }
}

impl Drop for InteractPushGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// The installed carrier, for a callback that runs inside a guarded JS entry.
fn guarded_state<'s>(scope: &mut v8::PinScope<'s, '_>) -> Result<Rc<CarrierState>, Throw<'s>> {
    let Some(state) = state_for_scope(scope) else {
        return Err(callback_v8::type_error(
            scope,
            "lineage carrier is not installed",
        ));
    };
    if state.active_entries.get() == 0 {
        return Err(callback_v8::type_error(
            scope,
            "interact push outside guarded JS entry",
        ));
    }
    Ok(state)
}

/// The lineage every row of one admission carries: the resolved caller's.
fn admitted_lineage<'s>(scope: &mut v8::PinScope<'s, '_>) -> Result<CapturedLineage, Throw<'s>> {
    let lineage = match resolve_lineage(scope) {
        Lineage::Root => CapturedLineage::default(),
        Lineage::Token(handle) => crate::machine::capture_push(Some(handle)),
        Lineage::Foreign => {
            return Err(callback_v8::type_error(
                scope,
                "unresolved foreign interact lineage",
            ));
        }
    };
    if lineage.lineage.is_some() && lineage.lineage == lineage.mirror_owner {
        return Err(callback_v8::type_error(
            scope,
            "interact lineage collides with mirror owner",
        ));
    }
    Ok(lineage)
}

fn capture_interact_lineage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    count: usize,
    dropped: usize,
) -> Result<(), Throw<'s>> {
    let state = guarded_state(scope)?;
    let capacity = interact_capacity(state.interact_gate_enabled);
    let mut captured = state.captured_lineages.borrow_mut();
    if captured
        .len()
        .checked_add(count)
        .is_none_or(|new_len| new_len > capacity)
    {
        return Err(callback_v8::type_error(
            scope,
            "interact lineage capacity exceeded",
        ));
    }
    if count != 0 {
        let lineage = admitted_lineage(scope)?;
        captured.extend(std::iter::repeat_n(lineage, count));
    }
    drop(captured);
    state.interact_overflow_dropped.set(
        state
            .interact_overflow_dropped
            .get()
            .saturating_add(dropped),
    );
    Ok(())
}

/// Where one append began, so a failed append can restore both queues.
#[derive(Clone, Copy)]
struct AppendStart {
    original_len: u32,
    captured_count: usize,
    overflow_before: usize,
}

fn rollback_interact_append(
    scope: &mut v8::PinScope,
    state: &CarrierState,
    rows: v8::Local<v8::Array>,
    start: AppendStart,
) {
    let length_key = v8::Local::new(scope, &state.interact_keys.length);
    let length = v8::Number::new(scope, f64::from(start.original_len));
    let _ = rows.set(scope, length_key.into(), length.into());
    state
        .captured_lineages
        .borrow_mut()
        .truncate(start.captured_count);
    state.interact_overflow_dropped.set(start.overflow_before);
}

/// How one queue item is admitted: skipped as a duplicate, kept, or dropped.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Admission {
    Skip,
    Keep,
    Drop,
}

/// The rows one push admits, with the state it stages until the append lands.
struct StagedInteract {
    rows: [Option<v8::Global<v8::Object>>; MAX_CAPTURED_INTERACT_ROWS],
    accepted: usize,
    dropped: usize,
    gameplay_after: usize,
    release_ids: [Option<v8::Global<v8::Value>>; api::script_contract::MAX_WALK_RELEASES],
    release_count: usize,
}

impl StagedInteract {
    fn new(gameplay_count: usize) -> Self {
        Self {
            rows: std::array::from_fn(|_| None),
            accepted: 0,
            dropped: 0,
            gameplay_after: gameplay_count,
            release_ids: std::array::from_fn(|_| None),
            release_count: 0,
        }
    }
}

fn interact_queue_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    message: &str,
) -> Result<v8::Local<'s, v8::Array>, Throw<'s>> {
    match v8::Local::<v8::Array>::try_from(value) {
        Ok(array) if !array.is_proxy() => Ok(array),
        _ => Err(callback_v8::type_error(scope, message)),
    }
}

/// Snapshot one queue item, or `None` when it is not an own data row.
fn snapshot_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &CarrierState,
    items: v8::Local<'s, v8::Array>,
    index: u32,
) -> Result<Option<v8::Local<'s, v8::Object>>, Throw<'s>> {
    let keys = &state.interact_keys;
    let Some(item) = array_data_index(scope, items, index, &keys.descriptor_value)? else {
        return Ok(None);
    };
    snapshot_interact_row(
        scope,
        item,
        &keys.descriptor_value,
        &keys.descriptor_enumerable,
    )
}

fn is_abort_walk<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &CarrierState,
    item: v8::Local<'s, v8::Object>,
) -> Result<bool, Throw<'s>> {
    if !state.interact_gate_enabled {
        return Ok(false);
    }
    let keys = &state.interact_keys;
    let op = interaction_data_field(scope, item.into(), &keys.op, &keys.descriptor_value)?;
    let abort_walk = v8::Local::new(scope, &keys.abort_walk);
    Ok(op.strict_equals(abort_walk.into()))
}

/// Admit one walk release: skip a repeat id, keep it within the release cap.
fn admit_release<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &CarrierState,
    existing_release_ids: &[v8::Global<v8::Value>],
    staged: &mut StagedInteract,
    item: v8::Local<'s, v8::Object>,
) -> Result<Admission, Throw<'s>> {
    let keys = &state.interact_keys;
    let id = interaction_data_field(scope, item.into(), &keys.request_id, &keys.descriptor_value)?;
    let duplicate = existing_release_ids
        .iter()
        .any(|existing| v8::Local::new(scope, existing).strict_equals(id))
        || staged.release_ids[..staged.release_count]
            .iter()
            .flatten()
            .any(|existing| v8::Local::new(scope, existing).strict_equals(id));
    if duplicate {
        return Ok(Admission::Skip);
    }
    if existing_release_ids.len() + staged.release_count < api::script_contract::MAX_WALK_RELEASES {
        staged.release_ids[staged.release_count] = Some(v8::Global::new(scope, id));
        staged.release_count += 1;
        Ok(Admission::Keep)
    } else {
        Ok(Admission::Drop)
    }
}

/// Admit one gameplay request within the gameplay cap when gated.
fn admit_gameplay(state: &CarrierState, staged: &mut StagedInteract) -> Admission {
    if !state.interact_gate_enabled
        || staged.gameplay_after < api::script_contract::MAX_INTERACT_REQS
    {
        if state.interact_gate_enabled {
            staged.gameplay_after += 1;
        }
        Admission::Keep
    } else {
        Admission::Drop
    }
}

fn stage_interact_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &CarrierState,
    existing_release_ids: &[v8::Global<v8::Value>],
    staged: &mut StagedInteract,
    items: v8::Local<'s, v8::Array>,
    index: u32,
) -> Result<(), Throw<'s>> {
    let Some(item) = snapshot_item(scope, state, items, index)? else {
        staged.dropped += 1;
        return Ok(());
    };
    let admission = if is_abort_walk(scope, state, item)? {
        admit_release(scope, state, existing_release_ids, staged, item)?
    } else {
        admit_gameplay(state, staged)
    };
    match admission {
        Admission::Skip => {}
        Admission::Keep if staged.accepted < staged.rows.len() => {
            staged.rows[staged.accepted] = Some(v8::Global::new(scope, item));
            staged.accepted += 1;
        }
        Admission::Keep | Admission::Drop => staged.dropped += 1,
    }
    Ok(())
}

fn stage_interact_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &CarrierState,
    items: v8::Local<'s, v8::Array>,
    item_count: u32,
) -> Result<StagedInteract, Throw<'s>> {
    let mut staged = StagedInteract::new(state.interact_gameplay_count.get());
    let existing_release_ids = state.interact_walk_release_ids.borrow();
    for index in 0..item_count {
        stage_interact_item(
            scope,
            state,
            &existing_release_ids,
            &mut staged,
            items,
            index,
        )?;
    }
    Ok(staged)
}

/// Define each accepted row as an own array index, bypassing numeric setters.
fn create_rows_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: v8::Local<'s, v8::Array>,
    start: u32,
    accepted: &[Option<v8::Global<v8::Object>>],
) -> Option<bool> {
    for (offset, row) in accepted.iter().enumerate() {
        let index = start + offset as u32;
        // Define an own array index to bypass inherited numeric setters.
        let key = v8::Integer::new_from_unsigned(scope, index).to_string(scope)?;
        let row = v8::Local::new(scope, row.as_ref()?);
        if !rows.create_data_property(scope, key.into(), row.into())? {
            return Some(false);
        }
    }
    Some(true)
}

fn append_staged_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &CarrierState,
    rows: v8::Local<'s, v8::Array>,
    staged: &StagedInteract,
    start: AppendStart,
) -> Result<(), Throw<'s>> {
    let appended = callback_v8::catching(scope, |scope| {
        create_rows_at(
            scope,
            rows,
            start.original_len,
            &staged.rows[..staged.accepted],
        )
    });
    match appended {
        Ok(true) => Ok(()),
        Ok(false) => {
            rollback_interact_append(scope, state, rows, start);
            Err(callback_v8::type_error(
                scope,
                "interact queue append failed",
            ))
        }
        Err(error) => {
            rollback_interact_append(scope, state, rows, start);
            Err(error)
        }
    }
}

/// Publish the staged gameplay count and walk release ids once the append lands.
fn commit_staged(state: &CarrierState, mut staged: StagedInteract) {
    state.interact_gameplay_count.set(staged.gameplay_after);
    let mut release_ids = state.interact_walk_release_ids.borrow_mut();
    for id in staged.release_ids[..staged.release_count].iter_mut() {
        release_ids.push(id.take().expect("staged walk release id"));
    }
}

/// Refuse an ungated append that would overflow the interact request cap.
fn check_ungated_capacity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &CarrierState,
    captured_count: usize,
    item_count: u32,
) -> Result<(), Throw<'s>> {
    if !state.interact_gate_enabled
        && captured_count
            .checked_add(item_count as usize)
            .is_none_or(|count| count > api::script_contract::MAX_INTERACT_REQS)
    {
        return Err(callback_v8::type_error(
            scope,
            "interact lineage capacity exceeded",
        ));
    }
    Ok(())
}

/// The queue length after `accepted` rows are appended, refused on overflow.
fn accepted_queue_len<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    original_len: u32,
    accepted: usize,
) -> Result<u32, Throw<'s>> {
    u32::try_from(accepted)
        .ok()
        .and_then(|accepted| original_len.checked_add(accepted))
        .ok_or_else(|| callback_v8::type_error(scope, "interact queue capacity exceeded"))
}

fn push_interact_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, Throw<'s>> {
    let state = guarded_state(scope)?;
    let Some(_guard) = InteractPushGuard::enter(&state.interact_push_active) else {
        return Err(callback_v8::type_error(
            scope,
            "interact queue append is not reentrant",
        ));
    };
    let rows = interact_queue_array(scope, args.get(0), "invalid interact queue")?;
    let items = interact_queue_array(scope, args.get(1), "invalid interact append items")?;
    let item_count = items.length();
    let captured_count = state.captured_lineages.borrow().len();
    check_ungated_capacity(scope, &state, captured_count, item_count)?;

    let staged = stage_interact_items(scope, &state, items, item_count)?;
    let original_len = rows.length();
    let new_len = accepted_queue_len(scope, original_len, staged.accepted)?;
    let overflow_before = state.interact_overflow_dropped.get();
    capture_interact_lineage(scope, staged.accepted, staged.dropped)?;
    let start = AppendStart {
        original_len,
        captured_count,
        overflow_before,
    };
    append_staged_rows(scope, &state, rows, &staged, start)?;
    commit_staged(&state, staged);
    Ok(v8::Number::new(scope, f64::from(new_len)).into())
}

fn push_interact_rows_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = push_interact_rows(scope, args);
    callback_v8::finish(scope, rv, result);
}

/// Install the private native append used by the host's bounded interact queue.
pub(crate) fn install_interact_capture(runtime: &mut Runtime) -> Result<(), String> {
    callback_v8::install(
        runtime,
        "__rs2b0t_push_interact_rows",
        push_interact_rows_callback,
    )
}

fn reset_interact_admission(state: &CarrierState) {
    state.interact_gameplay_count.set(0);
    state.interact_walk_release_ids.borrow_mut().clear();
}

/// Move the bounded push-time metadata out with the corresponding batch bytes.
pub(crate) fn take_interact_lineages(
    runtime: &mut Runtime,
) -> Result<Vec<CapturedLineage>, String> {
    let state =
        state_for_runtime(runtime).ok_or_else(|| "lineage carrier is not installed".to_string())?;
    let capacity = interact_capacity(state.interact_gate_enabled);
    let captured = std::mem::replace(
        &mut *state.captured_lineages.borrow_mut(),
        Vec::with_capacity(capacity),
    );
    reset_interact_admission(&state);
    Ok(captured)
}

/// Take the number of rows the bounded owner producer dropped before capture.
pub(crate) fn take_interact_overflow(runtime: &mut Runtime) -> Result<usize, String> {
    let state =
        state_for_runtime(runtime).ok_or_else(|| "lineage carrier is not installed".to_string())?;
    Ok(state.interact_overflow_dropped.replace(0))
}

/// Discard metadata when its JS interact batch is intentionally discarded.
pub(crate) fn clear_interact_lineages(runtime: &mut Runtime) {
    if let Some(state) = state_for_runtime(runtime) {
        state.captured_lineages.borrow_mut().clear();
        state.interact_overflow_dropped.set(0);
        reset_interact_admission(&state);
    }
}
