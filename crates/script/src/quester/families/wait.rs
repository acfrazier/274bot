//! The `wait` step: hold until a predicate holds, or until its tick budget runs out.

use super::predicates::compile_predicate;
use super::reach;
use crate::native::{ActionError, NativeActions};
use crate::quester::compile::{
    CompileContext, CompileError, PredicateContext, PredicatePlan, StepContext, StepOutcome,
    StepPlan, StepRun,
};
use crate::quester::path::PredicateDocument;
use api::selected::Truth;
use serde::Deserialize;
use std::sync::Arc;
use std::task::Poll;

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct WaitArgs {
    /// Predicate evaluated against the latest cached evidence.
    pub(super) until: PredicateDocument,
    /// Maximum ticks to wait; must be at least 1.
    #[cfg_attr(feature = "path-schema", schemars(range(min = 1)))]
    pub(super) max_ticks: u64,
    /// Park immediately on expiry instead of retrying the step.
    #[serde(default)]
    pub(super) park_on_timeout: bool,
}

pub(super) fn compile_wait(
    arg: WaitArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    if arg.max_ticks == 0 {
        return Err(CompileError::code("invalid-args"));
    }
    Ok(Arc::new(WaitPlan {
        until: compile_predicate(&arg.until, cx)?,
        max_ticks: arg.max_ticks,
        park_on_timeout: arg.park_on_timeout,
    }))
}

pub(super) struct WaitPlan {
    pub(super) until: Arc<dyn PredicatePlan>,
    pub(super) max_ticks: u64,
    pub(super) park_on_timeout: bool,
}

impl StepPlan for WaitPlan {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        Ok(Box::new(WaitRun {
            until: Arc::clone(&self.until),
            deadline_tick: cx.tick.cx.evidence().tick.saturating_add(self.max_ticks),
            chat_since: reach::last_chat_seq(&cx.tick.cx),
            park_on_timeout: self.park_on_timeout,
        }))
    }
}

pub(super) struct WaitRun {
    pub(super) until: Arc<dyn PredicatePlan>,
    pub(super) deadline_tick: u64,
    pub(super) chat_since: i32,
    pub(super) park_on_timeout: bool,
}

impl StepRun for WaitRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        if cx.tick.cx.evidence().tick >= self.deadline_tick {
            let message = Arc::from("wait exhausted");
            return Poll::Ready(Err(if self.park_on_timeout {
                ActionError::Blocked(message)
            } else {
                ActionError::Failed(message)
            }));
        }
        let pred = PredicateContext {
            cx: &cx.tick.cx,
            pairs: cx.tick.pairs,
            quests: cx.quests,
            progress: cx.progress,
            required_after: cx.required_after,
            chat_since: self.chat_since,
            outcome: None,
        };
        if self.until.evaluate(&pred) != Truth::True {
            return Poll::Pending;
        }
        Poll::Ready(Ok(StepOutcome {
            progress: None,
            evidence: cx.tick.cx.evidence(),
            receipt: None,
        }))
    }

    fn cancel(&mut self, _actions: &mut NativeActions) {}
}
