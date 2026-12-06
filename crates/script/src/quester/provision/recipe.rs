//! Recipe acquisition: the active recipe's run and its incoming-capacity check.
use super::slots::count_safe_slots;
use super::{PrepareDispatchInput, PrepareFitContext, ProvisionEvent, Provisioner, RecipeNeed};
use crate::acquire::plan::Planner;
use crate::acquire::WorldFacts;
use crate::native::ActionError;
use crate::quester::compile::{CompiledAcquireRecipe, CompiledProvisioning, StepContext};
use std::sync::Arc;
use std::task::Poll;

/// The recipe that the planned child acquires, from the compiled plan.
pub(super) fn resolve_recipe_need(
    needs: &Planner<'_>,
    plan: &CompiledProvisioning,
) -> Result<Option<RecipeNeed>, ActionError> {
    let Some(need) = needs.child_detail() else {
        return Ok(None);
    };
    let recipe = plan
        .items
        .iter()
        .find(|item| item.id == need.id && item.acquire.is_some())
        .and_then(|item| item.acquire.as_ref())
        .ok_or_else(|| {
            ActionError::Unavailable(Arc::from("compiled acquisition recipe missing"))
        })?;
    Ok(Some(RecipeNeed {
        need: need.clone(),
        recipe: Arc::clone(recipe),
    }))
}

/// The compiled recipe of the active need. `None` when no recipe is active.
pub(super) fn resolve_active_recipe<'a>(
    plan: &'a CompiledProvisioning,
    active_need: Option<&RecipeNeed>,
) -> Result<Option<&'a CompiledAcquireRecipe>, ActionError> {
    let Some(need) = active_need else {
        return Ok(None);
    };
    plan.recipes
        .get(need.recipe.as_ref())
        .map(Some)
        .ok_or_else(|| ActionError::Unavailable(Arc::from("compiled acquisition recipe missing")))
}

impl Provisioner {
    pub(super) fn poll_acquire(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
    ) -> Poll<Result<ProvisionEvent, ActionError>> {
        let incoming = self
            .acquire_run
            .as_ref()
            .and_then(|run| run.incoming_capacity())
            .map(Arc::clone);
        if let Some(incoming) = incoming {
            match self.poll_recipe_capacity(cx, plan, &incoming) {
                Poll::Ready(Ok(ProvisionEvent::Ready)) => {}
                other => return other,
            }
        }
        let result = self
            .acquire_run
            .as_mut()
            .expect("acquire poll has a run")
            .poll(cx);
        // Keep the finished run until the caller drains its final trace events.
        // The next poll drops it before starting any other preparation work.
        self.acquire_finished = result.is_ready();
        match result {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(_)) => Poll::Ready(Ok(ProvisionEvent::Acquired)),
        }
    }

    /// Prepare only the selected child, without recursively selecting the
    /// provisioning need whose recipe is already running.
    pub(super) fn poll_recipe_capacity(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        incoming: &crate::quester::compile::incoming::StepIncoming,
    ) -> Poll<Result<ProvisionEvent, ActionError>> {
        let snapshot = cx.tick.cx.snapshot();
        let Some((inventory, capacity)) = snapshot.inventory().zip(snapshot.inventory_capacity())
        else {
            return Poll::Pending;
        };
        let stock = snapshot.stock();
        let base_keep = if plan.owns_inventory {
            &plan.managed_items
        } else {
            &plan.base_spillover_keep
        };
        let keep = if let Some(survival) = plan.survival.as_ref() {
            crate::quester::compile::inventory::capacity_keep_with_held_foods(
                stock,
                base_keep,
                |id| survival.tables().food(id).is_some(),
            )
        } else {
            Arc::clone(base_keep)
        };
        let fit = PrepareFitContext {
            inventory: inventory.value,
            capacity: i32::from(capacity.value),
            safe_slots: count_safe_slots(inventory.value, &keep, plan, None),
            current: None,
            active_need: None,
            active_recipe: None,
            incoming: Some(incoming),
        };
        let mut needs = Planner::new(&stock, WorldFacts::default());
        match self.dispatch_prepare_action(
            cx,
            plan,
            &mut needs,
            PrepareDispatchInput {
                survival: None,
                fit: &fit,
                recipe_need: None,
                spillover_keep: &keep,
                return_to: None,
            },
        ) {
            Ok(Some(poll)) => poll,
            Err(error) => Poll::Ready(Err(error)),
            Ok(None) => self
                .end_session(cx)
                .unwrap_or(Poll::Ready(Ok(ProvisionEvent::Ready))),
        }
    }
}
