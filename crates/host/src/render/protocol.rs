use std::sync::Arc;
use std::time::Instant;

use api::identity::Deadline;

use super::identity::{
    RenderError, RenderFault, RenderFaultKind, RenderRefusal, RequestOutcome, ReservationId,
    ReservationIdentity, SceneHandle,
};
use super::{
    ensure_publication_capacity, entry_is_attached_head, find_entry, lock_unpoisoned,
    publish_entry, require_head, take_next, HeadCell, HeadIdentity, HeadLease, NoticeBatch,
    RequestState, ServiceInner, ServiceState, WorkspaceOwner, RENDER_HEAD_CAP,
    UNREGISTER_NOTICE_CAP,
};

/// The locked service state shared by one protocol transition.
pub(super) struct ProtocolCtx<'a> {
    pub(super) service: &'a ServiceInner,
    pub(super) state: &'a mut ServiceState,
    pub(super) notices: &'a mut NoticeBatch,
}

pub(super) fn request_locked(
    ctx: &mut ProtocolCtx,
    head: &HeadLease,
    due_at: Deadline,
    now: Instant,
) -> Result<RequestOutcome, RenderError> {
    expire_grant(ctx.state, now, ctx.notices)?;
    let index = require_head(ctx.state, head)?;
    let previous_request = ctx.state.heads[index]
        .as_ref()
        .expect("head checked")
        .request;
    if workspace_held_by_head(ctx.state, head.identity) {
        return Err(RenderError::FrameInProgress);
    }
    if is_new_request(previous_request) {
        begin_request(ctx.state, ctx.notices, index, head, due_at)?;
    }
    grant_pending(ctx.service, ctx.state, now, ctx.notices)?;
    let entry = ctx.state.heads[index]
        .as_ref()
        .ok_or(RenderError::StaleHead)?;
    outcome_for(entry.request)
}

fn is_new_request(request: RequestState) -> bool {
    matches!(
        request,
        RequestState::Idle | RequestState::Expired { .. } | RequestState::Cancelled(_)
    )
}

fn workspace_held_by_head(state: &ServiceState, identity: HeadIdentity) -> bool {
    matches!(
        state.workspace,
        Some(WorkspaceOwner::Consumed {
            identity: owner,
            ..
        }) if owner.head == identity
    )
}

fn begin_request(
    state: &mut ServiceState,
    notices: &mut NoticeBatch,
    index: usize,
    head: &HeadLease,
    due_at: Deadline,
) -> Result<(), RenderError> {
    ensure_publication_capacity(state.heads[index].as_ref().expect("head checked"), 1)?;
    let reservation_id = ReservationId(take_next(
        &mut state.next_reservation_id,
        RenderError::ReservationIdExhausted,
    )?);
    let insertion_sequence = take_next(
        &mut state.next_insertion_sequence,
        RenderError::InsertionSequenceExhausted,
    )?;
    let identity = ReservationIdentity {
        head: head.identity,
        reservation_id,
    };
    let request_due_at = match state.heads[index].as_ref().expect("head checked").request {
        RequestState::Expired { expires_at, .. } => {
            Deadline::at(due_at.instant().max(expires_at.instant()))
        }
        _ => due_at,
    };
    let entry = state.heads[index].as_mut().expect("head checked");
    entry.request = RequestState::Pending {
        identity,
        due_at: request_due_at,
        insertion_sequence,
    };
    publish_entry(entry, notices)?;
    Ok(())
}

fn outcome_for(request: RequestState) -> Result<RequestOutcome, RenderError> {
    match request {
        RequestState::Pending { identity, .. } => Ok(RequestOutcome::Busy(identity)),
        RequestState::Granted { identity, .. } => Ok(RequestOutcome::Granted(identity)),
        RequestState::Consumed { .. } => Err(RenderError::FrameInProgress),
        RequestState::Idle => Err(RenderError::NotGranted),
        RequestState::Expired { .. } | RequestState::Cancelled(_) => Err(RenderError::NotGranted),
    }
}

pub(super) fn process_due(
    service: &ServiceInner,
    state: &mut ServiceState,
    now: Instant,
    notices: &mut NoticeBatch,
) -> Result<(), RenderError> {
    expire_grant(state, now, notices)?;
    if let (
        Some(WorkspaceOwner::Consumed {
            identity,
            consumed_at,
            overdue_reported: false,
        }),
        Some(quantum),
    ) = (state.workspace, state.consumed_quantum)
    {
        let overdue_at = consumed_at
            .checked_add(quantum)
            .ok_or(RenderError::DeadlineOverflow)?;
        if now >= overdue_at {
            let fault =
                record_fault_locked(state, identity, RenderFaultKind::ConsumedOverdue, now)?;
            notices.log_fault(fault);
        }
    }
    grant_pending(service, state, now, notices)
}

pub(super) fn record_fault_locked(
    state: &mut ServiceState,
    reservation: ReservationIdentity,
    kind: RenderFaultKind,
    now: Instant,
) -> Result<RenderFault, RenderError> {
    if !matches!(
        state.workspace,
        Some(WorkspaceOwner::Consumed { identity, .. }) if identity == reservation
    ) {
        return Err(RenderError::StaleReservation);
    }
    let sequence = state
        .next_fault_sequence
        .ok_or(RenderError::FaultSequenceExhausted)?;
    state.next_fault_sequence = sequence
        .get()
        .checked_add(1)
        .and_then(std::num::NonZeroU64::new);
    let total = match kind {
        RenderFaultKind::LockContention => &mut state.faults.lock_contention,
        RenderFaultKind::ConsumedOverdue => &mut state.faults.consumed_overdue,
        RenderFaultKind::ResourceLimit => &mut state.faults.resource_limit,
    };
    *total = total.saturating_add(1);
    let fault = RenderFault {
        sequence: sequence.get(),
        reservation,
        kind,
        detected_at: now,
        active: true,
    };
    state.faults.latest = Some(fault);
    if kind == RenderFaultKind::ConsumedOverdue {
        if let Some(WorkspaceOwner::Consumed {
            identity,
            overdue_reported,
            ..
        }) = &mut state.workspace
        {
            if *identity == reservation {
                *overdue_reported = true;
            }
        }
    }
    Ok(fault)
}

pub(super) fn expire_grant(
    state: &mut ServiceState,
    now: Instant,
    notices: &mut NoticeBatch,
) -> Result<(), RenderError> {
    let Some(WorkspaceOwner::Granted(identity)) = state.workspace else {
        return Ok(());
    };
    let Some(index) = find_entry(state, identity.head) else {
        state.workspace = None;
        return Ok(());
    };
    let expired = state.heads[index]
        .as_ref()
        .and_then(|entry| match entry.request {
            RequestState::Granted {
                identity: current,
                granted_at,
                expires_at,
                ..
            } if current == identity && expires_at.expired(now) => Some((granted_at, expires_at)),
            _ => None,
        });
    if let Some((granted_at, expires_at)) = expired {
        let entry = state.heads[index].as_mut().expect("head found");
        ensure_publication_capacity(entry, 1)?;
        let due_at = match entry.request {
            RequestState::Granted { due_at, .. } => due_at,
            _ => unreachable!("grant checked while holding ordering lock"),
        };
        state.workspace = None;
        entry.request = RequestState::Expired {
            identity,
            due_at,
            granted_at,
            expires_at,
        };
        publish_entry(entry, notices)?;
    }
    Ok(())
}

pub(super) fn grant_pending(
    service: &ServiceInner,
    state: &mut ServiceState,
    now: Instant,
    notices: &mut NoticeBatch,
) -> Result<(), RenderError> {
    if state.workspace.is_some() {
        return Ok(());
    }
    let Some(index) = select_pending(state, now) else {
        return Ok(());
    };
    let (identity, due_at) = match state.heads[index]
        .as_ref()
        .expect("selected pending head")
        .request
    {
        RequestState::Pending {
            identity, due_at, ..
        } => (identity, due_at),
        _ => unreachable!("selected pending request while holding ordering lock"),
    };
    let expires_at = Deadline::at(
        now.checked_add(service.grant_ttl)
            .ok_or(RenderError::DeadlineOverflow)?,
    );
    let entry = state.heads[index].as_mut().expect("selected head remains");
    ensure_publication_capacity(entry, 1)?;
    state.workspace = Some(WorkspaceOwner::Granted(identity));
    entry.request = RequestState::Granted {
        identity,
        due_at,
        granted_at: now,
        expires_at,
    };
    publish_entry(entry, notices)?;
    Ok(())
}

fn select_pending(state: &ServiceState, now: Instant) -> Option<usize> {
    let mut best: Option<(usize, Deadline, bool, std::num::NonZeroU64)> = None;
    for (index, entry) in state.heads.iter().enumerate() {
        let Some(entry) = entry else { continue };
        let RequestState::Pending {
            due_at,
            insertion_sequence,
            ..
        } = entry.request
        else {
            continue;
        };
        if !due_at.expired(now) {
            continue;
        }
        let candidate = (index, due_at, entry.focused, insertion_sequence);
        let replace = match best {
            None => true,
            Some((_, best_due, best_focused, best_sequence)) => {
                due_at < best_due
                    || (due_at == best_due
                        && (entry.focused && !best_focused
                            || (entry.focused == best_focused
                                && insertion_sequence < best_sequence)))
            }
        };
        if replace {
            best = Some(candidate);
        }
    }
    best.map(|(index, _, _, _)| index)
}

pub(super) fn consume_locked(
    ctx: &mut ProtocolCtx,
    head: &HeadLease,
    identity: ReservationIdentity,
    now: Instant,
) -> Result<(), RenderError> {
    process_due(ctx.service, ctx.state, now, ctx.notices)?;
    let index = require_head(ctx.state, head)?;
    if identity.head != head.identity {
        return Err(RenderError::StaleReservation);
    }
    let request = ctx.state.heads[index]
        .as_ref()
        .ok_or(RenderError::StaleHead)?
        .request;
    let workspace_granted = ctx.state.workspace == Some(WorkspaceOwner::Granted(identity));
    match request {
        RequestState::Granted {
            identity: current,
            expires_at,
            ..
        } if current == identity && workspace_granted && !expires_at.expired(now) => {
            consume_granted(ctx.state, ctx.notices, index, identity, now)
        }
        other => Err(consume_refusal(other, identity)),
    }
}

fn consume_granted(
    state: &mut ServiceState,
    notices: &mut NoticeBatch,
    index: usize,
    identity: ReservationIdentity,
    now: Instant,
) -> Result<(), RenderError> {
    if state
        .consumed_quantum
        .is_some_and(|quantum| now.checked_add(quantum).is_none())
    {
        return Err(RenderError::DeadlineOverflow);
    }
    let entry = state.heads[index].as_mut().expect("granted arm checked");
    let RequestState::Granted {
        due_at,
        granted_at,
        expires_at,
        ..
    } = entry.request
    else {
        unreachable!("granted arm rechecked");
    };
    ensure_publication_capacity(entry, 2)?;
    entry.request = RequestState::Consumed {
        identity,
        due_at,
        granted_at,
        expires_at,
    };
    state.workspace = Some(WorkspaceOwner::Consumed {
        identity,
        consumed_at: now,
        overdue_reported: false,
    });
    publish_entry(entry, notices)?;
    Ok(())
}

fn consume_refusal(request: RequestState, identity: ReservationIdentity) -> RenderError {
    match request {
        RequestState::Expired {
            identity: current, ..
        } if current == identity => RenderError::Expired,
        RequestState::Cancelled(Some(current)) if current == identity => RenderError::Cancelled,
        RequestState::Consumed {
            identity: current, ..
        } if current == identity => RenderError::AlreadyConsumed,
        RequestState::Pending {
            identity: current, ..
        } if current == identity => RenderError::NotGranted,
        _ => RenderError::StaleReservation,
    }
}

pub(super) fn cancel_locked(
    service: &ServiceInner,
    state: &mut ServiceState,
    head: &HeadLease,
    now: Instant,
    notices: &mut NoticeBatch,
) -> Result<(), RenderError> {
    expire_grant(state, now, notices)?;
    let index = require_head(state, head)?;
    let current = current_reservation(state.heads[index].as_ref().expect("head checked").request);
    if matches!(
        state.heads[index].as_ref().expect("head checked").request,
        RequestState::Cancelled(_)
    ) {
        return grant_pending(service, state, now, notices);
    }
    ensure_publication_capacity(state.heads[index].as_ref().expect("head checked"), 1)?;
    if state.workspace == current.map(WorkspaceOwner::Granted) {
        state.workspace = None;
    }
    let entry = state.heads[index].as_mut().expect("head checked");
    entry.request = RequestState::Cancelled(current);
    publish_entry(entry, notices)?;
    grant_pending(service, state, now, notices)
}

fn current_reservation(request: RequestState) -> Option<ReservationIdentity> {
    match request {
        RequestState::Idle => None,
        RequestState::Pending { identity, .. }
        | RequestState::Granted { identity, .. }
        | RequestState::Consumed { identity, .. }
        | RequestState::Expired { identity, .. } => Some(identity),
        RequestState::Cancelled(identity) => identity,
    }
}

pub(super) fn retire_inner(
    service: &ServiceInner,
    identity: &HeadIdentity,
    cell: &Arc<HeadCell>,
    now: Instant,
) -> Result<(), RenderError> {
    let mut notices = NoticeBatch::new();
    let result = {
        let mut state = lock_unpoisoned(&service.state);
        let mut ctx = ProtocolCtx {
            service,
            state: &mut state,
            notices: &mut notices,
        };
        retire_locked(&mut ctx, identity, cell, now)
    };
    notices.dispatch();
    result
}

fn retire_locked(
    ctx: &mut ProtocolCtx,
    identity: &HeadIdentity,
    cell: &Arc<HeadCell>,
    now: Instant,
) -> Result<(), RenderError> {
    expire_grant(ctx.state, now, ctx.notices)?;
    let index = ctx
        .state
        .heads
        .iter()
        .position(|entry| entry_is_attached_head(entry, *identity, cell))
        .ok_or(RenderError::StaleHead)?;
    let entry = ctx.state.heads[index]
        .as_mut()
        .ok_or(RenderError::StaleHead)?;
    let current = current_reservation(entry.request);
    ensure_publication_capacity(entry, 1)?;
    if ctx.state.workspace == current.map(WorkspaceOwner::Granted) {
        ctx.state.workspace = None;
    }
    entry.fence.revoke();
    entry.request = RequestState::Cancelled(current);
    entry.retained_scene = None;
    publish_entry(entry, ctx.notices)?;
    ctx.state.heads[index] = None;
    grant_pending(ctx.service, ctx.state, now, ctx.notices)
}

pub(super) fn publish_scene_locked(
    state: &mut ServiceState,
    identity: ReservationIdentity,
    cell: &Arc<HeadCell>,
    scene: SceneHandle,
    notices: &mut NoticeBatch,
) -> Result<(), RenderError> {
    let index = state
        .heads
        .iter()
        .position(|entry| entry_is_attached_head(entry, identity.head, cell))
        .ok_or(RenderError::Cancelled)?;
    let owns_workspace = matches!(
        state.workspace,
        Some(WorkspaceOwner::Consumed {
            identity: current,
            ..
        }) if current == identity
    );
    let entry = state.heads[index].as_mut().ok_or(RenderError::Cancelled)?;
    entry
        .fence
        .admit(identity.head)
        .map_err(|_| RenderError::StaleHead)?;
    match entry.request {
        RequestState::Consumed {
            identity: current, ..
        } if current == identity && owns_workspace => {
            ensure_publication_capacity(entry, 2)?;
            entry.retained_scene = Some(scene);
            publish_entry(entry, notices)?;
            entry.resource_fault_logged = false;
            Ok(())
        }
        RequestState::Cancelled(Some(current)) if current == identity => {
            Err(RenderError::Cancelled)
        }
        RequestState::Expired {
            identity: current, ..
        } if current == identity => Err(RenderError::Expired),
        _ => Err(RenderError::StaleReservation),
    }
}

pub(super) fn release_frame(
    service: &ServiceInner,
    identity: ReservationIdentity,
    cell: &Arc<HeadCell>,
    now: Instant,
) -> Result<(), RenderError> {
    let mut notices = NoticeBatch::new();
    let result = {
        let mut state = lock_unpoisoned(&service.state);
        if !matches!(
            state.workspace,
            Some(WorkspaceOwner::Consumed {
                identity: current,
                ..
            }) if current == identity
        ) {
            Ok(())
        } else {
            if let Some(fault) = &mut state.faults.latest {
                if fault.reservation == identity {
                    fault.active = false;
                }
            }
            state.workspace = None;
            let mut ctx = ProtocolCtx {
                service,
                state: &mut state,
                notices: &mut notices,
            };
            release_frame_locked(&mut ctx, identity, cell, now)
        }
    };
    notices.dispatch();
    result
}

fn release_frame_locked(
    ctx: &mut ProtocolCtx,
    identity: ReservationIdentity,
    cell: &Arc<HeadCell>,
    now: Instant,
) -> Result<(), RenderError> {
    if let Some(index) = ctx
        .state
        .heads
        .iter()
        .position(|entry| entry_is_attached_head(entry, identity.head, cell))
    {
        let entry = ctx.state.heads[index].as_mut().expect("head found");
        if matches!(
            entry.request,
            RequestState::Consumed { identity: current, .. } if current == identity
        ) {
            ensure_publication_capacity(entry, 1)?;
            entry.request = RequestState::Idle;
            publish_entry(entry, ctx.notices)?;
        }
    }
    grant_pending(ctx.service, ctx.state, now, ctx.notices)
}

pub(super) fn unregister_pump_inner(service: &ServiceInner) -> Result<(), RenderError> {
    let mut notices = NoticeBatch::<UNREGISTER_NOTICE_CAP>::new();
    let result = {
        let mut state = lock_unpoisoned(&service.state);
        (|| {
            if !state.pump_registered {
                return Err(RenderRefusal::NoLivePump.into());
            }
            for entry in state.heads.iter().flatten() {
                ensure_publication_capacity(entry, 1)?;
            }
            state.pump_registered = false;
            if matches!(state.workspace, Some(WorkspaceOwner::Granted(_))) {
                state.workspace = None;
            }
            for index in 0..RENDER_HEAD_CAP {
                if let Some(entry) = state.heads[index].as_mut() {
                    let identity = current_reservation(entry.request);
                    entry.fence.revoke();
                    entry.request = RequestState::Cancelled(identity);
                    entry.retained_scene = None;
                    publish_entry(entry, &mut notices)?;
                    state.heads[index] = None;
                }
            }
            Ok(())
        })()
    };
    notices.dispatch();
    result
}
