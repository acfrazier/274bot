use super::runtime::{Phase, RUNTIME};
use crate::machine::{AbortReason, Begin, Cx, Family, Step};
use script::interact::InteractReq;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
pub(crate) struct QuestJournalArgs {
    token: u64,
}

/// Drives one admitted journal token from its click through the observed close.
pub struct QuestJournal {
    token: u64,
}

impl QuestJournal {
    fn stale(&self) -> Value {
        json!({ "kind": "aborted", "token": self.token, "reason": "stale" })
    }

    /// The runtime's phase while this token is live.
    fn live_phase(&self) -> Option<Phase> {
        RUNTIME.with(|rt| {
            let rt = rt.borrow();
            (rt.phase != Phase::Idle && rt.token == self.token).then_some(rt.phase)
        })
    }

    /// The click: one `if-button` for the live token.
    fn click_step(&self, cx: &mut Cx<'_>) -> Step<Value> {
        let component_id = RUNTIME.with(|rt| rt.borrow_mut().click());
        let component_id = match component_id {
            Ok(Some(component_id)) => component_id,
            Ok(None) => return Step::Wait,
            Err(done) => return Step::Done(done),
        };
        // The click's seat row carries this row's identity as its
        // `mirror_owner`: the host's drain finds it by that.
        RUNTIME.with(|rt| rt.borrow().note_owner(cx.request_id()));
        cx.emit(InteractReq::IfButton { component_id });
        Step::Wait
    }

    /// The paired post's acquisition. `None` when it reports done and the
    /// step loop goes on.
    fn acquire_step(&self) -> Option<Step<Value>> {
        let step = RUNTIME.with(|rt| {
            let mut rt = rt.borrow_mut();
            let generation = rt.generation;
            rt.next(self.token, generation)
        });
        match step.get("kind").and_then(Value::as_str) {
            Some("wait") => Some(Step::Wait),
            Some("done") => None,
            _ => Some(Step::Done(step)),
        }
    }

    /// The close: one `close-modal` for the live token.
    fn close_step(&self, cx: &mut Cx<'_>) -> Step<Value> {
        let step = RUNTIME.with(|rt| {
            let mut rt = rt.borrow_mut();
            let generation = rt.generation;
            rt.close(self.token, generation)
        });
        match step.get("kind").and_then(Value::as_str) {
            Some("close-modal") => {
                RUNTIME.with(|rt| rt.borrow().note_owner(cx.request_id()));
                cx.emit(InteractReq::CloseModal);
                Step::Wait
            }
            Some("wait") => Step::Wait,
            _ => Step::Done(step),
        }
    }
}

impl Family for QuestJournal {
    const NAME: &'static str = "quest-journal";
    const EXCLUSIVE: bool = true;
    const KICK_ON_START: bool = true;
    type Args = QuestJournalArgs;
    type Output = Value;

    fn begin(args: QuestJournalArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        let live = RUNTIME.with(|rt| {
            let rt = rt.borrow();
            rt.phase != Phase::Idle && rt.token == args.token
        });
        if live {
            Begin::Run(Self { token: args.token })
        } else {
            Begin::Refuse("stale".into())
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        loop {
            let Some(phase) = self.live_phase() else {
                return Step::Done(self.stale());
            };
            match phase {
                Phase::Idle => return Step::Done(self.stale()),
                Phase::Ready => return self.click_step(cx),
                Phase::AwaitingAcquire => {
                    if let Some(step) = self.acquire_step() {
                        return step;
                    }
                }
                Phase::Acquired | Phase::Closing => return self.close_step(cx),
            }
        }
    }

    fn abort(&mut self, why: AbortReason) {
        // A newer run continues the same owned token. Reset and termination
        // kill it; a newer begin already changed the runtime token.
        if why == AbortReason::Superseded {
            return;
        }
        RUNTIME.with(|rt| {
            let mut rt = rt.borrow_mut();
            if rt.phase != Phase::Idle && rt.token == self.token {
                rt.abort();
            }
        });
    }
}
