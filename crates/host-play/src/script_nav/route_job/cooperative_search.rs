use super::*;
use super::{failed, spend_unit, RouteStepContext, RouteStepOutcome};
use api::work::Checkpoint;
use api::work::StepOutcome;
use nav_planner::router::CursorStep;
use nav_planner::router::MissingReqView;
use std::task::Context;
use std::task::Poll;
use std::task::Waker;

impl RouteJob {
    pub(super) fn step_search_stage(
        &mut self,
        ctx: &mut RouteStepContext<'_>,
    ) -> Option<RouteStepOutcome> {
        match self.stage {
            RouteJobStage::BeginDiagnostics => self.step_begin_diagnostics(),
            RouteJobStage::Diagnostics => self.step_diagnostics(ctx),
            RouteJobStage::Search => self.step_search(ctx),
            RouteJobStage::Assess => self.step_assess(ctx),
            _ => Some(self.step_complete(ctx)),
        }
    }

    fn step_begin_diagnostics(&mut self) -> Option<RouteStepOutcome> {
        // A concrete item shortfall is the most actionable cause.
        // Look for it before mainland-wide policy checks.
        if let Err(error) = self.schedule_carry_diagnostics() {
            return failed(error);
        }
        None
    }

    fn step_diagnostics(&mut self, ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
        let Some(missing) = self.missing_requirements.as_ref() else {
            self.stage = RouteJobStage::Assess;
            return None;
        };
        match missing.requirement_at(self.missing_diag_index) {
            Some(MissingReqView::Carry { id, count }) => {
                if let Err(error) = self.record_missing_carry(MissingCarry { id, count }) {
                    return failed(error);
                }
                self.missing_diag_index += 1;
            }
            // A worn alternative is not a carry row; the refusal
            // text reads it, and later carry rows still need
            // recording.
            Some(MissingReqView::WearAny { .. }) => self.missing_diag_index += 1,
            None => {
                self.stage = RouteJobStage::Assess;
                return None;
            }
        }
        spend_unit(ctx)
    }

    fn step_search(&mut self, ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
        if self.search_cursor.is_none() {
            if let Err(error) = self.start_search() {
                return failed(error);
            }
            return None;
        }
        let step = self
            .search_cursor
            .as_mut()
            .expect("search cursor is present")
            .advance(ctx);
        match step {
            CursorStep::Yielded => self.step_search_yielded(),
            CursorStep::Cancelled(_) => Some(StepOutcome::Yielded),
            CursorStep::Failed(_) => failed(RouteJobError::Search),
            CursorStep::Complete(completion) => self.step_search_complete(completion),
        }
    }

    /// Ends diagnosis once its shared node allowance is spent mid-search.
    fn step_search_yielded(&mut self) -> Option<RouteStepOutcome> {
        if self.search_budget_reached() {
            self.finish_diagnostics_at_budget();
            return None;
        }
        Some(StepOutcome::Yielded)
    }

    fn search_budget_reached(&self) -> bool {
        self.diagnostics_started
            && self.diagnostic_settled.saturating_add(
                self.search_cursor
                    .as_ref()
                    .expect("search cursor is present")
                    .forward_settled(),
            ) >= self.diagnostic_budget()
    }

    fn step_search_complete(
        &mut self,
        completion: nav_planner::router::SearchCompletion,
    ) -> Option<RouteStepOutcome> {
        if self.diagnostics_started {
            self.diagnostic_settled = self
                .diagnostic_settled
                .saturating_add(completion.forward_settled());
        }
        self.search_cursor = None;
        let settled = completion.forward_settled();
        let (search, _state) = completion.into_parts();
        if let Err(error) = self.handle_search(search, settled) {
            return failed(error);
        }
        if self.diagnostics_started
            && self.diagnostic_settled >= self.diagnostic_budget()
            && self.stage != RouteJobStage::Diagnostics
        {
            self.finish_diagnostics_at_budget();
        }
        self.boundary_ready = true;
        Some(StepOutcome::Yielded)
    }

    fn step_assess(&mut self, ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
        if self.assessment_future.is_none() {
            if let Err(error) = self.start_assessment() {
                return failed(error);
            }
        }
        let Some(future) = self.assessment_future.as_mut() else {
            return failed(RouteJobError::ResultShape);
        };
        let mut poll_context = Context::from_waker(Waker::noop());
        match future.as_mut().poll(&mut poll_context) {
            Poll::Ready(Ok((outcome, assessment, permitted))) => {
                self.adopt_assessment(outcome, assessment, permitted);
                None
            }
            Poll::Ready(Err(error)) => failed(error),
            Poll::Pending => spend_unit(ctx),
        }
    }

    fn adopt_assessment(
        &mut self,
        outcome: RouteJobOutcome,
        assessment: Option<Arc<script::combat::risk::RouteAssessment>>,
        permitted: bool,
    ) {
        self.assessment_future = None;
        self.outcome = Some(if permitted {
            outcome
        } else {
            RouteJobOutcome::NoPath
        });
        self.assessment = assessment;
        if !permitted {
            self.refusal = Some(if let Some(assessment) = self.assessment.as_ref() {
                crate::admission::verdict_refusal(assessment.verdict)
            } else {
                script::native::WalkRefusal::NoRouteWithinBounds {
                    tried: 0,
                    last: None,
                }
            });
        }
        self.stage = RouteJobStage::Complete;
    }

    fn step_complete(&mut self, ctx: &mut RouteStepContext<'_>) -> RouteStepOutcome {
        match ctx.checkpoint() {
            Checkpoint::Continue => StepOutcome::Completed(self.finish()),
            Checkpoint::Yield | Checkpoint::Cancel(_) => StepOutcome::Yielded,
        }
    }
}
