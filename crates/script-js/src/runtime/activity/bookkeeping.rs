use super::*;

/// Local functions of the outer promise. Only the matching run can take the
/// persistent pair, and it releases the state borrow before calling either one.
pub(super) struct OuterResolver<'js> {
    pub(super) resolve: FnVal<'js>,
    pub(super) reject: FnVal<'js>,
}

impl<'js> OuterResolver<'js> {
    pub(super) fn settle(&self, scope: &Scope<'js>, error: Option<Val<'js>>) -> JsResult<'js, ()> {
        match error {
            Some(error) => self.reject.call(scope, scope.undefined(), &[error])?,
            None => self
                .resolve
                .call(scope, scope.undefined(), &[scope.undefined()])?,
        };
        Ok(())
    }
}

pub(super) fn set_pending_resolver<'js>(
    scope: &Scope<'js>,
    state: &ActivityState,
    child_id: u64,
    resolver: &OuterResolver<'js>,
) -> bool {
    let mut pending = state.pending_outer.borrow_mut();
    if pending.is_some() {
        return false;
    }
    *pending = Some(PendingOuter {
        child_id,
        resolve: RootFn::new(scope, resolver.resolve.clone()),
        reject: RootFn::new(scope, resolver.reject.clone()),
    });
    true
}

pub(super) fn clear_pending_resolver(state: &ActivityState, child_id: u64) {
    state
        .pending_outer
        .borrow_mut()
        .take_if(|pending| pending.child_id == child_id);
}

pub(super) fn take_pending_resolver<'js>(
    scope: &Scope<'js>,
    state: &ActivityState,
    child_id: u64,
) -> Option<OuterResolver<'js>> {
    let pending = state
        .pending_outer
        .borrow_mut()
        .take_if(|pending| pending.child_id == child_id)?;
    Some(OuterResolver {
        resolve: pending.resolve.open(scope)?,
        reject: pending.reject.open(scope)?,
    })
}

/// The active child's id, child object and log function.
pub(super) type ActiveChild<'js> = (u64, Val<'js>, Val<'js>);

pub(super) fn active_for_owner<'js>(
    scope: &Scope<'js>,
    state: &ActivityState,
    generation: u64,
    owner: &Obj<'js>,
) -> Option<ActiveChild<'js>> {
    let child_id = active_child_id(scope, state, generation, owner)?;
    let active = state.active.borrow();
    let active = active.as_ref()?;
    Some((child_id, active.child.open(scope), active.log.open(scope)))
}

pub(super) fn active_child_id<'js>(
    scope: &Scope<'js>,
    state: &ActivityState,
    generation: u64,
    owner: &Obj<'js>,
) -> Option<u64> {
    let context = context_for_generation(state, generation)?;
    let active = state.active.borrow();
    let active = active.as_ref()?;
    (active.generation == generation
        && active.owner.open(scope)?.strict_equals(owner)
        && context.owns_activity(active.child_id))
    .then_some(active.child_id)
}

pub(super) fn is_last_owner<'js>(
    scope: &Scope<'js>,
    state: &ActivityState,
    owner: &Obj<'js>,
) -> bool {
    state
        .last_owner
        .borrow()
        .as_ref()
        .and_then(|current| current.open(scope))
        .is_some_and(|current| current.strict_equals(owner))
}

pub(super) fn clear_active<'js>(
    scope: &Scope<'js>,
    state: &ActivityState,
    generation: u64,
    child_id: u64,
    owner: &Obj<'js>,
) {
    state.active.borrow_mut().take_if(|active| {
        active.generation == generation
            && active.child_id == child_id
            && active
                .owner
                .open(scope)
                .is_some_and(|current| current.strict_equals(owner))
    });
}
