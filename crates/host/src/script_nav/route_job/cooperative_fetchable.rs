use super::*;
use super::{failed, spend_unit, RouteStepContext, RouteStepOutcome};

impl RouteJob {
    pub(super) fn step_fetchable_stage(
        &mut self,
        ctx: &mut RouteStepContext<'_>,
    ) -> Option<RouteStepOutcome> {
        match self.stage {
            RouteJobStage::FetchableEdges => self.step_fetchable_edges(ctx),
            RouteJobStage::FetchableState => self.step_fetchable_state(ctx),
            _ => self.step_restore_fetchable(ctx),
        }
    }

    fn step_fetchable_edges(&mut self, ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
        if !self.fetchable_overlay_ready {
            let captured = {
                let Some(edges) = self.fetchable_edges.as_mut() else {
                    return failed(RouteJobError::ResultShape);
                };
                edges.capture_strict(&self.request.world.graph, &self.state)
            };
            if captured {
                self.stage = RouteJobStage::FetchableState;
            }
        } else {
            let opened = {
                let Some(edges) = self.fetchable_edges.as_mut() else {
                    return failed(RouteJobError::ResultShape);
                };
                edges.opens_next(&self.request.world.graph, &self.state)
            };
            match opened {
                Some(true) => {
                    if let Err(error) = self.prepare_goal_copy(
                        RouteGoalCopy::Fetchable,
                        RouteSearchPurpose::FetchableFirst,
                    ) {
                        return failed(error);
                    }
                }
                Some(false) => {
                    let next = if let Some(route) = self.strict_fallback.take() {
                        self.outcome = Some(RouteJobOutcome::Route(Box::new(route)));
                        RouteRestoreNext::AssessRoute
                    } else {
                        RouteRestoreNext::Diagnostics
                    };
                    if let Err(error) = self.start_restore_fetchable(next) {
                        return failed(error);
                    }
                }
                None => {}
            }
        }
        spend_unit(ctx)
    }

    fn step_fetchable_state(&mut self, ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
        let Some(cursor) = self.fetchable_cursor.as_mut() else {
            return failed(RouteJobError::ResultShape);
        };
        let Some(state) = Arc::get_mut(&mut self.state) else {
            return failed(RouteJobError::ResultShape);
        };
        match cursor.advance(state) {
            Ok(true) => {
                self.fetchable_overlay_ready = true;
                self.stage = RouteJobStage::FetchableEdges;
            }
            Ok(false) => {}
            Err(_) => return failed(RouteJobError::Allocation),
        }
        spend_unit(ctx)
    }

    fn step_restore_fetchable(
        &mut self,
        ctx: &mut RouteStepContext<'_>,
    ) -> Option<RouteStepOutcome> {
        let Some(cursor) = self.fetchable_cursor.as_mut() else {
            return failed(RouteJobError::ResultShape);
        };
        let Some(state) = Arc::get_mut(&mut self.state) else {
            return failed(RouteJobError::ResultShape);
        };
        let restored = cursor.restore_next(state);
        if restored {
            if let Err(error) = self.finish_fetchable_restore() {
                return failed(error);
            }
        }
        spend_unit(ctx)
    }
}
