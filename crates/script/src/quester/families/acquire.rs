//! The `acquire` step: a recipe's child steps in order, restarted until the recipe's goal holds.

use super::acquire_run::AcquireRun;
use super::reach;
use crate::combat::RaisedPrayers;
use crate::native::ActionError;
use crate::quester::compile::{
    CompileContext, CompileError, PredicatePlan, StepContext, StepGoal, StepPlan, StepRun,
};
use api::selected::FactKey;
use serde::Deserialize;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct AcquireArgs {
    /// Name of a recipe in the quest header's `acquire` table.
    pub(super) recipe: String,
    /// Optional finite restart bound after all children settle while the step's goal is still
    /// false; omitted means unbounded retries while each pass executes work.
    #[serde(default)]
    pub(super) max_restarts: Option<u8>,
}

pub(super) fn compile_acquire(
    arg: AcquireArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    let steps = cx
        .recipes
        .get(&arg.recipe)
        .cloned()
        .ok_or_else(|| CompileError::code("unresolved-recipe"))?;
    Ok(Arc::new(AcquirePlan {
        recipe: Arc::from(arg.recipe),
        steps,
        goal: None,
        max_restarts: arg.max_restarts,
    }))
}

/// Filled by the compiler with the recipe's compiled steps.
pub struct AcquirePlan {
    pub recipe: Arc<str>,
    pub steps: Arc<[CompiledAcquireStep]>,
    /// The acquire step's own `skip_if` and `settle`; when the last child settles and both are
    /// false, the recipe restarts from its first child.
    pub goal: Option<StepGoal>,
    pub max_restarts: Option<u8>,
}

#[derive(Clone)]
pub struct CompiledAcquireStep {
    pub id: FactKey,
    pub advances: bool,
    pub skip_if: Arc<dyn PredicatePlan>,
    pub skip_if_summary: Arc<str>,
    pub settle: Arc<dyn PredicatePlan>,
    pub plan: Arc<dyn StepPlan>,
    pub(crate) incoming: Option<Arc<crate::quester::compile::incoming::StepIncoming>>,
}

impl Default for AcquirePlan {
    fn default() -> Self {
        Self {
            recipe: Arc::from(""),
            steps: Arc::from([]),
            goal: None,
            max_restarts: None,
        }
    }
}

impl StepPlan for AcquirePlan {
    fn anchor(&self) -> Option<api::WorldTile> {
        self.steps.iter().find_map(|step| step.plan.anchor())
    }

    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        Ok(Box::new(AcquireRun {
            recipe: Arc::clone(&self.recipe),
            steps: Arc::clone(&self.steps),
            goal: self.goal.clone(),
            max_restarts: self.max_restarts,
            restarts: 0,
            pass_began_child: false,
            goal_chat_since: reach::last_chat_seq(&cx.tick.cx),
            current: None,
            child_outcome: None,
            index: 0,
            chat_since: 0,
            settling: false,
            settle_deadline: Duration::ZERO,
            waiting_for_read: false,
            selection_since: None,
            capacity_pending: false,
            prayer_cleanup_owned: RaisedPrayers::empty(),
            clear_prayers: None,
            trace_events: VecDeque::new(),
        }))
    }

    fn with_goal(&self, goal: StepGoal) -> Option<Arc<dyn StepPlan>> {
        Some(Arc::new(AcquirePlan {
            recipe: Arc::clone(&self.recipe),
            steps: Arc::clone(&self.steps),
            goal: Some(goal),
            max_restarts: self.max_restarts,
        }))
    }
}
