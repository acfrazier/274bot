//! Begin a family row, native seat identities and row capture.

use api::identity::RequestId;
use script::hunt::InstantTaskClock;
use script::interact::InteractReq;
use script::native;
use serde_json::Value;
use std::cell::Cell;
use std::rc::Rc;

use super::bank_family::{bank_family_descriptor, SHOP_BUY_BY_ID_FAMILY};
use super::cx::{Cx, Hook};
use super::family::{
    AbortReason, Begin, Family, Handle, Machine, Outcome, Started, MAX_PENDING_SEAT_STARTS,
};
use super::host::{Host, HOST, IN_BEGIN, START_CONTEXT, WALK_BASELINE};
use super::row::Row;
use super::seat_start::{CapturedLineage, PendingSeatStart, SeatStartPayload, StartContext};
use super::walking::{observed_user_move_intent_seq, with_walk_baseline};

pub(crate) fn capture_push(parent: Option<Handle>) -> CapturedLineage {
    HOST.with(|host| host.borrow().capture_push(parent))
}

pub(super) fn native_kind_for_family(family: &str) -> Option<native::request::NativeKind> {
    if let Some(descriptor) = bank_family_descriptor(family) {
        return Some(descriptor.kind);
    }
    use native::request::NativeKind;
    Some(match family {
        "quest-progress" => NativeKind::QuestProgress,
        "cast-npc" => NativeKind::CastNpc,
        SHOP_BUY_BY_ID_FAMILY => NativeKind::Shop,
        "hunt-fight" | "hunt-hold" | "hunt-retreat" | "hunt-walkspot" | "hunt-enter" => {
            NativeKind::Hunt
        }
        _ => return None,
    })
}

pub(super) fn seat_start_payload(
    kind: native::request::NativeKind,
    id: RequestId,
    ops: &mut Vec<InteractReq>,
) -> Result<SeatStartPayload, String> {
    let position = ops.iter().position(|request| match (kind, request) {
        (
            native::request::NativeKind::QuestProgress,
            InteractReq::ProgressRead { request_id, .. },
        ) => *request_id == id.get(),
        (native::request::NativeKind::CastNpc, InteractReq::CastNpc { request_id, .. }) => {
            *request_id == id.get()
        }
        _ => false,
    });
    match kind {
        native::request::NativeKind::QuestProgress => {
            let Some(position) = position else {
                return Err("native QuestProgress start is missing its quest name".into());
            };
            let InteractReq::ProgressRead {
                name, journal_only, ..
            } = ops.remove(position)
            else {
                unreachable!("matched ProgressRead")
            };
            Ok(SeatStartPayload::QuestProgress {
                name: std::sync::Arc::from(name),
                journal_only,
            })
        }
        native::request::NativeKind::CastNpc => {
            let Some(position) = position else {
                return Err("native CastNpc start is missing typed cast arguments".into());
            };
            let InteractReq::CastNpc { request, .. } = ops.remove(position) else {
                unreachable!("matched CastNpc")
            };
            Ok(SeatStartPayload::CastNpc(request))
        }
        _ => Ok(SeatStartPayload::Empty),
    }
}

pub(super) fn begin_row<F: Family>(
    handle: Handle,
    args: Value,
    hooks: Vec<Hook>,
    at: usize,
) -> Started {
    let args: F::Args = match serde_json::from_value(args) {
        Ok(args) => args,
        Err(e) => return Started::Refused(format!("{} arguments: {e}", F::NAME)),
    };
    let hooks = hooks.into_iter().map(Rc::new).collect::<Vec<_>>();
    let context = START_CONTEXT.with(Cell::get).unwrap_or_default();
    let row_context = row_start_context::<F>(handle, &context);
    let inherited_baseline = WALK_BASELINE.with(Cell::get);
    let intent_baseline = inherited_baseline.unwrap_or_else(observed_user_move_intent_seq);
    let carries_walk_baseline = inherited_baseline.is_some() || F::WALKING_OPERATION;
    let mut clock = HOST.with(|host| host.borrow().fresh_clock());
    let mut ops = Vec::new();
    IN_BEGIN.with(|flag| flag.set(true));
    let _begun = BeginGuard;
    let begun = with_walk_baseline(carries_walk_baseline.then_some(intent_baseline), || {
        F::begin(
            args,
            &mut Cx {
                ops: &mut ops,
                clock: &mut clock,
                reply: None,
                hooks: &hooks,
                handle,
                context: row_context,
                js: None,
                intent_baseline,
                asks: 0,
                ending: None,
                callback_path: None,
            },
        )
    });
    drop(_begun);
    let parts = BegunParts {
        handle,
        at,
        ops,
        hooks,
        clock,
        context,
        intent_baseline,
        carries_walk_baseline,
    };
    HOST.with(|host| settle_begin::<F>(&mut host.borrow_mut(), begun, parts))
}

/// What a family's begin leaves behind for its row: the row's handle and op position, its hooks
/// and clock, the lineage it started under, and its walk baseline.
struct BegunParts {
    handle: Handle,
    at: usize,
    ops: Vec<InteractReq>,
    hooks: Vec<Rc<Hook>>,
    clock: InstantTaskClock,
    context: StartContext,
    intent_baseline: u64,
    carries_walk_baseline: bool,
}

/// The context a begun row's own children see: the row is its parent, and a native row is also
/// its seat's parent.
fn row_start_context<F: Family>(handle: Handle, context: &StartContext) -> StartContext {
    let native_owner = HOST.with(|host| host.borrow().execution.is_some())
        && native_kind_for_family(F::NAME).is_some();
    StartContext {
        parent_row: Some(handle),
        seat_parent: if native_owner {
            RequestId::isolate(handle).ok()
        } else {
            context.seat_parent
        },
        local_parent: if native_owner {
            None
        } else {
            RequestId::isolate(handle).ok()
        },
        ..StartContext::default()
    }
}

/// Settle a begin's result into the host: a refusal, a settled `Done`, or a running row.
fn settle_begin<F: Family>(host: &mut Host, begun: Begin<F>, parts: BegunParts) -> Started {
    match begun {
        Begin::Refuse(reason) => Started::Refused(reason),
        Begin::Done(out) => {
            host.place(
                parts.at,
                parts.ops,
                CapturedLineage {
                    lineage: parts.context.seat_parent,
                    mirror_owner: parts.context.local_parent,
                    dropped: false,
                },
            );
            Started::Settled(Outcome::Done(out.into()))
        }
        Begin::Run(machine) => enter_run::<F>(host, machine, parts),
    }
}

/// Push a begun running row into the host, after its native seat request (if any) is started.
fn enter_run<F: Family>(host: &mut Host, mut machine: F, parts: BegunParts) -> Started {
    let BegunParts {
        handle,
        at,
        mut ops,
        hooks,
        clock,
        context,
        intent_baseline,
        carries_walk_baseline,
    } = parts;
    let native_kind = host
        .execution
        .is_some()
        .then(|| native_kind_for_family(F::NAME))
        .flatten();
    if native_kind.is_some() && host.pending_starts.len() >= MAX_PENDING_SEAT_STARTS {
        machine.abort(AbortReason::Reset);
        return Started::Refused("native seat start carry is full".into());
    }
    let lineage = match native_lineage(host, &mut machine, handle, &context, &mut ops, native_kind)
    {
        Ok(lineage) => lineage,
        Err(started) => return started,
    };
    if F::EXCLUSIVE {
        host.newest
            .retain(|(group, _)| *group != F::EXCLUSIVE_GROUP);
        host.newest.push((F::EXCLUSIVE_GROUP, handle));
        host.abort_superseded(at);
    }
    host.place(at, ops, lineage);
    let walking_operation = machine.walking_operation();
    host.rows.push(Row {
        handle,
        family: F::NAME,
        exclusive: F::EXCLUSIVE.then_some(F::EXCLUSIVE_GROUP),
        sync_hooks: F::SYNC_HOOKS,
        clock,
        hooks,
        calls: 0,
        last_snapshot: None,
        reply: None,
        pending: None,
        machine: Box::new(machine),
        seat_parent: context.seat_parent,
        parent_row: context.parent_row,
        native_kind,
        admitted: native_kind.is_none(),
        awaiting_seat_terminal: false,
        authority_revoked: false,
        phase: native::NativePhase::Preparing,
        manual_walk_event_sent: false,
        intent_baseline,
        carries_walk_baseline,
        walking_operation,
        rebaseline_on_resume: false,
        seat_changed: false,
    });
    host.publish_walking();
    Started::Running(handle)
}

/// The lineage a running row's ops carry: a native row's own seat request, which the host starts
/// as a pending start; an in-isolate row carries its parent's lineage.
fn native_lineage<F: Family>(
    host: &mut Host,
    machine: &mut F,
    handle: Handle,
    context: &StartContext,
    ops: &mut Vec<InteractReq>,
    native_kind: Option<native::request::NativeKind>,
) -> Result<CapturedLineage, Started> {
    let Some(kind) = native_kind else {
        return Ok(CapturedLineage {
            lineage: context.seat_parent,
            mirror_owner: context.local_parent,
            dropped: false,
        });
    };
    let Some(id) = RequestId::isolate(handle).ok() else {
        machine.abort(AbortReason::Reset);
        return Err(Started::Refused(
            "native seat request identity exhausted".into(),
        ));
    };
    let payload = match seat_start_payload(kind, id, ops) {
        Ok(payload) => payload,
        Err(reason) => {
            machine.abort(AbortReason::Reset);
            return Err(Started::Refused(reason));
        }
    };
    host.pending_starts.push(PendingSeatStart {
        id,
        parent: context.seat_parent,
        local_parent: context.local_parent,
        kind,
        args: payload,
    });
    Ok(CapturedLineage {
        lineage: Some(id),
        mirror_owner: None,
        dropped: false,
    })
}

/// Clears [`IN_BEGIN`] however the begin returns.
pub(super) struct BeginGuard;

impl Drop for BeginGuard {
    fn drop(&mut self) {
        IN_BEGIN.with(|flag| flag.set(false));
    }
}

pub(super) fn native_seat_start_context(
    parent: Option<Handle>,
    family: &str,
) -> Result<StartContext, Started> {
    let context = HOST.with(|host| host.borrow().start_context_for(parent));
    if context.history_expired {
        return Err(Started::Refused("history expired".into()));
    }
    if context.parent_revoked {
        return Err(Started::Refused("parent not live".into()));
    }
    if !HOST.with(|host| host.borrow().execution.is_some()) {
        return Err(Started::Refused(format!(
            "native {family} seat requires an active execution"
        )));
    }
    Ok(context)
}

pub(super) fn ensure_native_seat_start_capacity() -> Result<(), Started> {
    if HOST.with(|host| host.borrow().pending_starts.len() >= MAX_PENDING_SEAT_STARTS) {
        Err(Started::Refused("native seat start carry is full".into()))
    } else {
        Ok(())
    }
}

pub(super) fn allocate_native_seat_identity(family: &str) -> Result<(Handle, RequestId), Started> {
    let Some(handle) = HOST.with(|host| host.borrow_mut().allocate_handle()) else {
        return Err(Started::Refused("machine handle exhausted".into()));
    };
    let id = RequestId::isolate(handle)
        .map_err(|_| Started::Refused(format!("native {family} seat identity exhausted")))?;
    Ok((handle, id))
}

pub(super) struct NativeSeatRowStart {
    pub(super) family: &'static str,
    pub(super) exclusive_group: Option<&'static str>,
    pub(super) handle: Handle,
    pub(super) context: StartContext,
    pub(super) kind: native::request::NativeKind,
    pub(super) hooks: Vec<Hook>,
    pub(super) machine: Box<dyn Machine>,
    pub(super) at: usize,
}

pub(super) fn start_native_seat_row(start: NativeSeatRowStart) -> Started {
    let NativeSeatRowStart {
        family,
        exclusive_group,
        handle,
        context,
        kind,
        hooks,
        machine,
        at,
    } = start;
    let hooks = hooks.into_iter().map(Rc::new).collect();
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        if let Some(group) = exclusive_group {
            claim_exclusive_group(&mut host, group, handle, at);
        }
        let clock = host.fresh_clock();
        let inherited_baseline = WALK_BASELINE.with(Cell::get);
        let intent_baseline = inherited_baseline.unwrap_or_else(observed_user_move_intent_seq);
        let carries_walk_baseline = inherited_baseline.is_some();
        host.rows.push(Row {
            handle,
            family,
            exclusive: exclusive_group,
            sync_hooks: &[],
            clock,
            hooks,
            calls: 0,
            last_snapshot: None,
            reply: None,
            pending: None,
            machine,
            seat_parent: context.seat_parent,
            parent_row: context.parent_row,
            native_kind: Some(kind),
            admitted: false,
            awaiting_seat_terminal: false,
            authority_revoked: false,
            phase: native::NativePhase::Preparing,
            manual_walk_event_sent: false,
            intent_baseline,
            carries_walk_baseline,
            walking_operation: false,
            rebaseline_on_resume: false,
            seat_changed: false,
        });
        host.publish_walking();
        Started::Running(handle)
    })
}

/// A native row takes its exclusive group's newest slot, superseding the older rows of that group.
fn claim_exclusive_group(host: &mut Host, group: &'static str, handle: Handle, at: usize) {
    host.newest.retain(|(newest, _)| *newest != group);
    host.newest.push((group, handle));
    host.abort_superseded(at);
}
