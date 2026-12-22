//! The bounded interact queue: lineage captured beside each row the JS queue admits.

use super::snapshot::Snapshot;
use super::{
    interact_capacity, resolve_lineage, state_for_runtime, state_for_scope, CarrierState, Lineage,
    MAX_CAPTURED_INTERACT_ROWS,
};
use crate::js_engine::{CallArgs, JsResult, RootVal, Scope, Val};
use crate::machine::CapturedLineage;
use crate::materialize::callback_v8 as cb;
use crate::runtime::v8_runtime::Runtime;
use api::script_contract::{MAX_INTERACT_REQS, MAX_WALK_RELEASES};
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
fn guarded_state<'js>(scope: &Scope<'js>) -> JsResult<'js, Rc<CarrierState>> {
    let Some(state) = state_for_scope(scope) else {
        return Err(scope.type_error("lineage carrier is not installed"));
    };
    if state.active_entries.get() == 0 {
        return Err(scope.type_error("interact push outside guarded JS entry"));
    }
    Ok(state)
}

/// The lineage every row of one admission carries: the resolved caller's.
fn admitted_lineage<'js>(scope: &Scope<'js>) -> JsResult<'js, CapturedLineage> {
    let lineage = match resolve_lineage(scope) {
        Lineage::Root => CapturedLineage::default(),
        Lineage::Token(handle) => crate::machine::capture_push(Some(handle)),
        Lineage::Foreign => {
            return Err(scope.type_error("unresolved foreign interact lineage"));
        }
    };
    if lineage.lineage.is_some() && lineage.lineage == lineage.mirror_owner {
        return Err(scope.type_error("interact lineage collides with mirror owner"));
    }
    Ok(lineage)
}

/// A real array has an own, non-configurable data property for its length.
/// Reject a proxy before even testing whether the value is an array.
fn queue_len<'js>(scope: &Scope<'js>, value: &Val<'js>, message: &str) -> JsResult<'js, u32> {
    if value.is_proxy() || !value.is_array() {
        return Err(scope.type_error(message));
    }
    let length = scope.to_object(value)?.get(scope, "length")?;
    length
        .as_f64()
        .map(|n| n as u32)
        .ok_or_else(|| scope.type_error(message))
}

/// The rows one push admits. Only release ids that survive the append need
/// persistent roots; all other values live for just the callback's scope.
struct StagedInteract<'js> {
    rows: [Option<Val<'js>>; MAX_CAPTURED_INTERACT_ROWS],
    accepted: usize,
    dropped: usize,
    gameplay_after: usize,
    release_ids: [Option<Val<'js>>; MAX_WALK_RELEASES],
    release_count: usize,
}

impl<'js> StagedInteract<'js> {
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

    /// A repeated walk release does not count as overflow. Check duplicates
    /// across both earlier pushes and the accepted prefix of this push.
    fn admit_release(&mut self, scope: &Scope<'js>, existing: &[RootVal], id: Val<'js>) -> bool {
        if existing
            .iter()
            .any(|root| root.open(scope).strict_equals(&id))
            || self.release_ids[..self.release_count]
                .iter()
                .flatten()
                .any(|other| other.strict_equals(&id))
        {
            return false;
        }
        if existing.len() + self.release_count >= MAX_WALK_RELEASES {
            self.dropped += 1;
            return false;
        }
        self.release_ids[self.release_count] = Some(id);
        self.release_count += 1;
        true
    }

    fn stage(
        scope: &Scope<'js>,
        state: &CarrierState,
        snapshot: &Snapshot<'js>,
        items: &Val<'js>,
        item_count: u32,
    ) -> JsResult<'js, Self> {
        let mut staged = Self::new(state.interact_gameplay_count.get());
        let existing = state.interact_walk_release_ids.borrow();
        let poll = cb::Poll::default();
        for index in 0..item_count {
            poll.check(scope)?;
            let Some(item) = snapshot.item(scope, items, index)? else {
                staged.dropped += 1;
                continue;
            };
            if state.interact_gate_enabled {
                if let Some(id) = snapshot.release_id(scope, &item)? {
                    if !staged.admit_release(scope, &existing, id) {
                        continue;
                    }
                } else if staged.gameplay_after < MAX_INTERACT_REQS {
                    staged.gameplay_after += 1;
                } else {
                    staged.dropped += 1;
                    continue;
                }
            }
            // Ungated pushes are bounded up front; gated pushes are bounded
            // by the independent gameplay and release caps above.
            staged.rows[staged.accepted] = Some(item);
            staged.accepted += 1;
        }
        Ok(staged)
    }

    /// Define own indices to bypass numeric setters. Rust metadata is not
    /// published until every definition succeeds, so rollback only needs to
    /// truncate the JS queue to its original length.
    fn append(
        &mut self,
        scope: &Scope<'js>,
        snapshot: &Snapshot<'js>,
        rows: &Val<'js>,
        start: u32,
    ) -> JsResult<'js, ()> {
        for (offset, row) in self.rows[..self.accepted].iter_mut().enumerate() {
            let row = row.take().expect("staged interact row");
            if let Err(error) = snapshot.define_index(scope, rows, start + offset as u32, row) {
                if offset != 0 {
                    let _ =
                        scope
                            .to_object(rows)?
                            .set(scope, "length", scope.num(f64::from(start)));
                }
                return Err(error);
            }
        }
        Ok(())
    }

    fn commit(&mut self, scope: &Scope<'js>, state: &CarrierState, lineage: CapturedLineage) {
        state
            .captured_lineages
            .borrow_mut()
            .extend(std::iter::repeat_n(lineage, self.accepted));
        state.interact_overflow_dropped.set(
            state
                .interact_overflow_dropped
                .get()
                .saturating_add(self.dropped),
        );
        state.interact_gameplay_count.set(self.gameplay_after);
        let mut release_ids = state.interact_walk_release_ids.borrow_mut();
        for id in self.release_ids[..self.release_count].iter_mut() {
            let id = id.take().expect("staged walk release id");
            release_ids.push(RootVal::new(scope, id));
        }
    }
}

fn push_interact_rows<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let state = guarded_state(scope)?;
    let Some(_guard) = InteractPushGuard::enter(&state.interact_push_active) else {
        return Err(scope.type_error("interact queue append is not reentrant"));
    };
    let rows = args.get(scope, 0);
    let items = args.get(scope, 1);
    let original_len = queue_len(scope, &rows, "invalid interact queue")?;
    let item_count = queue_len(scope, &items, "invalid interact append items")?;
    let captured_count = state.captured_lineages.borrow().len();
    let remaining = interact_capacity(state.interact_gate_enabled) - captured_count;
    if !state.interact_gate_enabled && item_count as usize > remaining {
        return Err(scope.type_error("interact lineage capacity exceeded"));
    }

    let snapshot = state.snapshot.open(scope)?;
    let mut staged = StagedInteract::stage(scope, &state, &snapshot, &items, item_count)?;
    if staged.accepted > remaining {
        return Err(scope.type_error("interact lineage capacity exceeded"));
    }
    let new_len = original_len
        .checked_add(staged.accepted as u32)
        .ok_or_else(|| scope.type_error("interact queue capacity exceeded"))?;
    let lineage = if staged.accepted == 0 {
        CapturedLineage::default()
    } else {
        admitted_lineage(scope)?
    };
    staged.append(scope, &snapshot, &rows, original_len)?;
    staged.commit(scope, &state, lineage);
    Ok(scope.num(f64::from(new_len)))
}

/// Install the private native append used by the host's bounded interact queue.
pub(crate) fn install_interact_capture(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_push_interact_rows", push_interact_rows)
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
