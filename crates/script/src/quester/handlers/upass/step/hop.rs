//! The exact-tile walk of the step: one walk at a time, with the shared
//! bounded recovery.
use super::*;

/// One exact-tile walk with the shared bounded recovery of the `walk` step.
#[derive(Default)]
pub(super) struct Hop {
    walk: Option<PrereqWalk>,
    recovery: ApproachRecovery,
}

impl Hop {
    pub(super) fn poll(
        &mut self,
        target: WorldTile,
        radius: u16,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<(), ActionError>> {
        if let Some(walk) = self.walk.as_mut() {
            match walk.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => {
                    self.walk = None;
                    return Poll::Ready(Err(error));
                }
                Poll::Ready(Ok(receipt)) => {
                    self.walk = None;
                    return settle_approach_walk(&mut self.recovery, receipt, &cx.tick.cx)
                        .map(unit_result);
                }
            }
        }
        let request = reach::walk_request(target, radius, None, cx.required_after);
        self.walk = Some(std::task::ready!(begin_approach_walk(
            &mut self.recovery,
            request,
            cx,
        ))?);
        Poll::Pending
    }

    pub(super) fn cancel(&mut self) {
        if let Some(walk) = self.walk.as_mut() {
            walk.cancel();
        }
        self.walk = None;
        self.recovery.reset();
    }
}
/// Discards an arrived walk's value: the hop only needs to know it arrived.
fn unit_result<T>(arrived: Result<T, ActionError>) -> Result<(), ActionError> {
    arrived.map(|_| ())
}
