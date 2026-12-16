//! How the Sherlock iteration reads one callback answer from the clue machine.

use super::*;

impl Sherlock {
    /// How one typed step moves the iteration on: the resume hand-off, an
    /// observed callback, or a step that ends this iteration.
    pub(super) fn answer_turn(
        &mut self,
        tick: &mut NativeTick<'_>,
        sink: &mut Vec<InteractReq>,
        step: NativeStep,
    ) -> Turn {
        match step {
            NativeStep::CallbackEnabled => Turn::Resume,
            NativeStep::Log(message) => {
                if !message.is_empty() {
                    tick.output.log(api::hostlog::Level::Info, &message);
                }
                Turn::Continue
            }
            NativeStep::Status(message) => {
                if !message.is_empty() && self.status.as_deref() != Some(message.as_str()) {
                    self.status = Some(Arc::from(message));
                    self.dirty = true;
                }
                Turn::Continue
            }
            NativeStep::GrindReady => Turn::Continue,
            other => {
                self.end_or_hand_off(tick, sink, other);
                Turn::Stop
            }
        }
    }

    /// The step that ends this iteration: a wait, a finished or aborted run,
    /// a walk or fight to start, or an interaction to send.
    fn end_or_hand_off(
        &mut self,
        tick: &mut NativeTick<'_>,
        sink: &mut Vec<InteractReq>,
        step: NativeStep,
    ) {
        match step {
            NativeStep::Wait | NativeStep::Yield | NativeStep::SuppliesNeeded => {}
            NativeStep::Done => self.end(DONE),
            NativeStep::Dead => self.end("dead"),
            NativeStep::Abandon => self.end("abandon"),
            NativeStep::GuardianLost => self.end("guardian-lost"),
            NativeStep::Aborted(reason) => self.aborted_answer(&reason),
            NativeStep::WalkNear {
                target,
                radius,
                loc_id,
            } => self.begin_clue_walk(tick, (target, radius, loc_id)),
            NativeStep::Combat(delegation) => self.begin_combat(tick, delegation),
            NativeStep::Interact(req) => sink.push(req),
            NativeStep::CallbackEnabled
            | NativeStep::Log(_)
            | NativeStep::Status(_)
            | NativeStep::GrindReady => {}
        }
    }

    /// The run ended on the answered reason; a combat or bank failure is
    /// recorded as the block.
    fn aborted_answer(&mut self, reason: &str) {
        self.end(reason);
        let bank_failure = reason == BANK_APPROACH_FAILED;
        if reason.starts_with("combat-") || bank_failure || reason == "clue-walk-invalid" {
            self.blocked = Some(ScriptFailure {
                code: Arc::from(reason),
                message: Arc::from(if bank_failure {
                    "bank approach/open did not reach a ready bank before its deadline"
                } else if reason == "clue-walk-invalid" {
                    "clue walk target is malformed"
                } else {
                    reason
                }),
            });
        }
    }
}

/// How one callback answer moves the iteration on.
pub(super) enum Turn {
    /// The answer is `callback.enabled`: the next hand-off carries `resume`.
    Resume,
    /// The answer is observed and the iteration reads the next one.
    Continue,
    /// The answer ends this iteration.
    Stop,
}
