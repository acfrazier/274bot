use super::*;
pub(super) fn set_pending_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    child_id: u64,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) -> bool {
    let mut pending = state.pending_outer.borrow_mut();
    if pending.is_some() {
        return false;
    }
    *pending = Some(PendingOuter {
        child_id,
        resolver: v8::Global::new(scope, resolver),
    });
    true
}

pub(super) fn clear_pending_resolver(state: &ActivityState, child_id: u64) {
    let mut pending = state.pending_outer.borrow_mut();
    if pending
        .as_ref()
        .is_some_and(|pending| pending.child_id == child_id)
    {
        pending.take();
    }
}

pub(super) fn take_pending_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    child_id: u64,
) -> Option<v8::Local<'s, v8::PromiseResolver>> {
    let pending = {
        let mut pending = state.pending_outer.borrow_mut();
        if pending
            .as_ref()
            .is_some_and(|pending| pending.child_id == child_id)
        {
            pending.take()
        } else {
            None
        }
    }?;
    Some(v8::Local::new(scope, &pending.resolver))
}

/// The active child's id, child object, log function and meta object.
pub(super) type ActiveChild<'s> = (
    u64,
    v8::Local<'s, v8::Value>,
    v8::Local<'s, v8::Value>,
    v8::Local<'s, v8::Value>,
);

pub(super) fn active_for_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    generation: u64,
    owner: v8::Local<'s, v8::Object>,
) -> Option<ActiveChild<'s>> {
    let context = context_for_generation(state, generation)?;
    let active = state.active.borrow();
    let active = active.as_ref()?;
    if active.generation != generation
        || !v8::Local::new(scope, &active.owner).strict_equals(owner.into())
        || !context.owns_activity(active.child_id)
    {
        return None;
    }
    Some((
        active.child_id,
        v8::Local::new(scope, &active.child),
        v8::Local::new(scope, &active.log),
        v8::Local::new(scope, &active.meta),
    ))
}

pub(super) fn active_child_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    generation: u64,
    owner: v8::Local<'s, v8::Object>,
) -> Option<u64> {
    active_for_owner(scope, state, generation, owner).map(|active| active.0)
}

pub(super) fn is_active_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    generation: u64,
    owner: v8::Local<'s, v8::Object>,
) -> bool {
    active_child_id(scope, state, generation, owner).is_some()
}

pub(super) fn is_last_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    owner: v8::Local<'s, v8::Object>,
) -> bool {
    state
        .last_owner
        .borrow()
        .as_ref()
        .is_some_and(|current| v8::Local::new(scope, current).strict_equals(owner.into()))
}

pub(super) fn clear_active(
    scope: &mut v8::PinScope,
    state: &ActivityState,
    generation: u64,
    child_id: u64,
    owner: v8::Local<v8::Object>,
) {
    let matches = state.active.borrow().as_ref().is_some_and(|active| {
        active.generation == generation
            && active.child_id == child_id
            && v8::Local::new(scope, &active.owner).strict_equals(owner.into())
    });
    if matches {
        state.active.borrow_mut().take();
    }
}
