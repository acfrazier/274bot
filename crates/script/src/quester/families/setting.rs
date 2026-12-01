//! Non-combat option changes and their observed-state predicates.

use super::super::compile::{
    CompileContext, CompileError, PredicateContext, PredicatePlan, StepContext, StepOutcome,
    StepPlan, StepRun,
};
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError, ActionHandle, NativeActions, NativeMachine};
use api::quest_progress::EvidenceStamp;
use api::selected::Truth;
use serde::Deserialize;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

/// Required non-combat auto-retaliate state.
#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct SettingArgs {
    /// The required auto-retaliate state. True enables auto-retaliate.
    retaliate: bool,
}

pub(super) fn compile_setting(
    args: SettingArgs,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    Ok(Arc::new(SettingPlan {
        retaliate: args.retaliate,
    }))
}

pub(super) fn compile_predicate(
    args: SettingArgs,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(SettingPredicate {
        retaliate: args.retaliate,
    }))
}

fn observed_retaliate(cx: &ActionContext<'_>) -> Option<bool> {
    let row = cx
        .snapshot()
        .varps()?
        .value
        .iter()
        .find(|row| row.index == crate::combat::OPTION_NODEF)?;
    match row.value {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

struct SettingPredicate {
    retaliate: bool,
}
impl PredicatePlan for SettingPredicate {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match observed_retaliate(cx.cx) {
            Some(value) if value == self.retaliate => Truth::True,
            Some(_) => Truth::False,
            None => Truth::Unknown,
        }
    }
}

struct SettingPlan {
    retaliate: bool,
}
impl StepPlan for SettingPlan {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        Ok(Box::new(SettingRun {
            action: Some(
                cx.tick
                    .actions
                    .begin::<SetRetaliate>(self.retaliate, &mut cx.tick.cx)?,
            ),
        }))
    }
}

struct SettingRun {
    action: Option<ActionHandle<SetRetaliate>>,
}
impl StepRun for SettingRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        let Some(handle) = &self.action else {
            return Poll::Ready(Err(ActionError::Cancelled));
        };
        cx.tick.actions.poll(handle, &mut cx.tick.cx).map(|result| {
            result.map(|evidence| StepOutcome {
                progress: None,
                evidence,
                receipt: None,
            })
        })
    }
    fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some(handle) = self.action.take() {
            actions.cancel(handle);
        }
    }
}

struct SetRetaliate {
    retaliate: bool,
    request: Option<u64>,
    deadline: Duration,
}
impl NativeMachine for SetRetaliate {
    type Args = bool;
    type Output = EvidenceStamp;

    fn begin(retaliate: bool, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let request = if observed_retaliate(cx) == Some(retaliate) {
            None
        } else {
            Some(cx.emit(InteractReq::SetRetaliate { on: retaliate })?)
        };
        Ok(Self {
            retaliate,
            request,
            deadline: cx.active_now() + Duration::from_secs(8),
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<EvidenceStamp, ActionError>> {
        if cx.active_now() >= self.deadline {
            return Poll::Ready(Err(ActionError::Failed(Arc::from(
                "auto-retaliate setting timeout",
            ))));
        }
        if let Some(request) = self.request {
            match cx.interaction_receipt(request) {
                None => return Poll::Pending,
                Some(receipt) if !receipt.accepted => {
                    return Poll::Ready(Err(ActionError::Failed(Arc::from(
                        "auto-retaliate setting rejected",
                    ))));
                }
                Some(_) => self.request = None,
            }
        }
        if observed_retaliate(cx) == Some(self.retaliate) {
            Poll::Ready(Ok(cx.evidence()))
        } else {
            Poll::Pending
        }
    }

    fn cancel(&mut self) {}
}
