//! How the Sherlock iteration reads one callback answer from the clue machine.

use super::*;

impl Sherlock {
    /// How one callback answer moves the iteration on: the resume hand-off, an
    /// observed callback, or an answer that ends this iteration.
    pub(super) fn answer_turn(
        &mut self,
        tick: &mut NativeTick<'_>,
        sink: &mut Vec<InteractReq>,
        answer: &Value,
    ) -> Turn {
        let kind = answer.get("kind").and_then(Value::as_str).unwrap_or("");
        match kind {
            "callback.enabled" => Turn::Resume,
            "callback.log" | "callback.setStatus" | "grind-ready" => {
                self.observe_answer(tick, kind, answer);
                Turn::Continue
            }
            _ => {
                self.end_or_hand_off(tick, sink, kind, answer);
                Turn::Stop
            }
        }
    }

    /// A callback the iteration reads on and continues past: a log line, a
    /// status line, or a grind tick that needs no action.
    fn observe_answer(&mut self, tick: &mut NativeTick<'_>, kind: &str, answer: &Value) {
        match kind {
            "callback.log" => {
                if let Some(message) = answer.get("message").and_then(Value::as_str) {
                    tick.output.log(api::hostlog::Level::Info, message);
                }
            }
            "callback.setStatus" => {
                if let Some(message) = answer.get("message").and_then(Value::as_str) {
                    if self.status.as_deref() != Some(message) {
                        self.status = Some(Arc::from(message));
                        self.dirty = true;
                    }
                }
            }
            _ => {}
        }
    }

    /// The answer that ends this iteration: a wait, a finished or aborted run,
    /// a walk or fight to start, or a verb to send.
    fn end_or_hand_off(
        &mut self,
        tick: &mut NativeTick<'_>,
        sink: &mut Vec<InteractReq>,
        kind: &str,
        answer: &Value,
    ) {
        match kind {
            "wait" | "yield" | "supplies-needed" => {}
            "done" | "dead" | "abandon" | "guardian-lost" => self.end(kind),
            "aborted" => self.aborted_answer(answer),
            "walk-near" => self.begin_clue_walk(tick, answer),
            "combat" => self.begin_combat(tick, answer),
            kind => enqueue(sink, kind, answer),
        }
    }

    /// The run ended on the answered reason; a combat or bank failure is
    /// recorded as the block.
    fn aborted_answer(&mut self, answer: &Value) {
        let reason = answer.get("reason").and_then(Value::as_str).unwrap_or("");
        self.end(reason);
        let bank_failure = reason == BANK_APPROACH_FAILED;
        if reason.starts_with("combat-") || bank_failure {
            self.blocked = Some(ScriptFailure {
                code: Arc::from(reason),
                message: Arc::from(if bank_failure {
                    "bank approach/open did not reach a ready bank before its deadline"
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
