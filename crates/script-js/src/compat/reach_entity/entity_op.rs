use super::*;

const EXPECT: usize = 0;
const INTERACT: usize = 1;
const TARGET: usize = 2;
const LOG: usize = 3;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EntityOpArgs {
    #[serde(default)]
    expect_ms: Option<u64>,
    #[serde(default)]
    what: String,
    #[serde(default)]
    open_when_unreachable: bool,
}

enum Phase {
    Top,
    ProbeExpect,
    ProbeTarget,
    AttemptExpect,
    AttemptInteract,
    Watch,
    WatchExpect,
    AfterExpect,
    CantReachTarget,
    Clearing(Clear),
    RetryTick,
}

/// One frozen `Reach.entityOp` (`reachThroughDoors` with
/// `retryAfterTimeout` false).
pub(crate) struct EntityOp {
    phase: Phase,
    round: u32,
    mark: i32,
    expect_ms: u64,
    what: String,
    probe: bool,
    logger: Logger,
}

impl Family for EntityOp {
    const NAME: &'static str = "reach-entity-op";
    const CALLBACKS: &'static [&'static str] = &["expect", "interact", "target", "log"];
    /// Frozen calls `expect()`, the target closure and `log` without
    /// `await` (a promise from `expect` is truthy); only
    /// `await entity.interact(op)` is awaited.
    const SYNC_HOOKS: &'static [usize] = &[EXPECT, TARGET, LOG];
    /// The first `expect()` and click run in the caller's turn.
    const KICK_ON_START: bool = true;
    type Args = EntityOpArgs;
    /// `done`, `retry` or `unreachable`.
    type Output = &'static str;

    fn begin(args: EntityOpArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self {
            phase: Phase::Top,
            round: 0,
            mark: 0,
            expect_ms: args.expect_ms.unwrap_or(5_000),
            what: args.what,
            probe: args.open_when_unreachable,
            logger: Logger::default(),
        })
    }

    /// A superseded reach stops the door approach it armed.
    fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            Phase::Clearing(clear) => clear.release(),
            _ => None,
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<&'static str> {
        let mut reply = match self.logger.reply(cx) {
            Ok(reply) => reply,
            Err(fail) => return fail,
        };
        loop {
            if let Some(call) = self.logger.next_call(cx, LOG) {
                return Step::Call(call);
            }
            let next = match self.logger.held.take() {
                Some(next) => next,
                None => self.advance(reply.take(), cx),
            };
            if let Some(step) = self.logger.hold(next).and_then(into_step) {
                return step;
            }
        }
    }
}

impl EntityOp {
    fn call(&mut self, phase: Phase, hook: usize) -> Next {
        self.phase = phase;
        Next::Call(hook, Vec::new())
    }

    fn advance(&mut self, reply: Option<Value>, cx: &mut Cx<'_>) -> Next {
        let value = reply.unwrap_or(Value::Null);
        let phase = std::mem::replace(&mut self.phase, Phase::Top);
        match phase {
            Phase::Top => self.top(),
            Phase::ProbeExpect | Phase::ProbeTarget => self.probe(&phase, &value),
            Phase::AttemptExpect => self.attempt_expect(&value, cx),
            Phase::AttemptInteract => self.attempt_interact(&value, cx),
            Phase::Watch => self.call(Phase::WatchExpect, EXPECT),
            Phase::WatchExpect => self.watch_expect(&value, cx),
            Phase::AfterExpect => self.after_expect(&value),
            Phase::CantReachTarget => self.cant_reach_target(&value),
            Phase::Clearing(clear) => self.clearing(clear, cx),
            Phase::RetryTick => Next::Done("retry"),
        }
    }

    fn probe(&mut self, phase: &Phase, value: &Value) -> Next {
        if matches!(phase, Phase::ProbeExpect) {
            return self.probe_expect(value);
        }
        self.probe_target(value)
    }

    fn top(&mut self) -> Next {
        if self.round >= DOOR_ATTEMPTS {
            return Next::Done("retry");
        }
        if self.probe {
            return self.call(Phase::ProbeExpect, EXPECT);
        }
        self.attempt()
    }

    fn probe_expect(&mut self, value: &Value) -> Next {
        if truthy(value) {
            return self.attempt();
        }
        self.call(Phase::ProbeTarget, TARGET)
    }

    fn probe_target(&mut self, value: &Value) -> Next {
        match tile_of(value).and_then(|tile| probe_blocked(tile, 1)) {
            Some(blocked) => {
                self.phase = Phase::Clearing(Clear::new(blocked, false));
                Next::Continue
            }
            None => self.attempt(),
        }
    }

    fn attempt_expect(&mut self, value: &Value, cx: &mut Cx<'_>) -> Next {
        if truthy(value) {
            return self.dispatched(cx);
        }
        self.call(Phase::AttemptInteract, INTERACT)
    }

    fn attempt_interact(&mut self, value: &Value, cx: &mut Cx<'_>) -> Next {
        if truthy(value) {
            return self.dispatched(cx);
        }
        self.phase = Phase::RetryTick;
        Next::Wait
    }

    fn watch_expect(&mut self, value: &Value, cx: &mut Cx<'_>) -> Next {
        if truthy(value) || saw_cant_reach(self.mark) || cx.clock().bound_reached() {
            return self.call(Phase::AfterExpect, EXPECT);
        }
        self.phase = Phase::Watch;
        Next::Wait
    }

    fn after_expect(&mut self, value: &Value) -> Next {
        if truthy(value) {
            return Next::Done("done");
        }
        if saw_cant_reach(self.mark) {
            return self.call(Phase::CantReachTarget, TARGET);
        }
        Next::Done("retry")
    }

    fn cant_reach_target(&mut self, value: &Value) -> Next {
        match tile_of(value) {
            Some(toward) => {
                self.phase = Phase::Clearing(Clear::new(toward, true));
                Next::Continue
            }
            None => {
                self.logger
                    .lines
                    .push_back(unreachable_line(&self.what, None));
                Next::Done("unreachable")
            }
        }
    }

    fn clearing(&mut self, mut clear: Clear, cx: &mut Cx<'_>) -> Next {
        match clear.advance(cx, &mut self.logger.lines, &self.what) {
            Cleared::Walking => {
                self.phase = Phase::Clearing(clear);
                Next::Wait
            }
            Cleared::Through => {
                self.round += 1;
                Next::Continue
            }
            Cleared::Unreachable => Next::Done("unreachable"),
            Cleared::Skipped => self.attempt(),
        }
    }

    fn attempt(&mut self) -> Next {
        self.mark = chat_mark();
        self.call(Phase::AttemptExpect, EXPECT)
    }

    fn dispatched(&mut self, cx: &mut Cx<'_>) -> Next {
        cx.clock().arm(self.expect_ms);
        self.phase = Phase::Watch;
        Next::Wait
    }
}
