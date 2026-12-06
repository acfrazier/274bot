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
    Clearing { clear: Clear, cant_reach: bool },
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
    after: Option<Next>,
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
            after: None,
        })
    }

    /// A superseded reach stops the door approach it armed.
    fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            Phase::Clearing { clear, .. } => clear.release(),
            _ => None,
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<&'static str> {
        let mut reply = match cx.reply() {
            Some(Reply::Threw(thrown)) => return Step::Fail(thrown),
            Some(Reply::Value(value)) => Some(value),
            None => None,
        };
        if std::mem::take(&mut self.logger.writing) {
            reply = None;
        }
        loop {
            if let Some(call) = self.next_log(cx) {
                return Step::Call(call);
            }
            let next = self.decide(&mut reply, cx);
            if !self.logger.lines.is_empty() && !matches!(next, Next::Continue) {
                self.after = Some(next);
                continue;
            }
            if let Some(step) = into_step(next) {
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

    /// The next queued log line as a `log` call. Lines without a `log` hook
    /// are dropped, as the frozen log writes nothing without one.
    fn next_log(&mut self, cx: &mut Cx<'_>) -> Option<Call> {
        while let Some(line) = self.logger.lines.pop_front() {
            if cx.has(LOG) {
                self.logger.writing = true;
                return Some(Call {
                    hook: LOG,
                    args: vec![json!(line)],
                });
            }
        }
        None
    }

    fn decide(&mut self, reply: &mut Option<Value>, cx: &mut Cx<'_>) -> Next {
        match self.after.take() {
            Some(next) => next,
            None => self.advance(reply.take(), cx),
        }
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
            Phase::Clearing { clear, cant_reach } => self.clearing(clear, cant_reach, cx),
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
        let blocked = tile_of(value).filter(|blocked| Self::blocked_near_here(*blocked));
        match blocked {
            Some(blocked) => {
                self.phase = Phase::Clearing {
                    clear: Clear::new(blocked),
                    cant_reach: false,
                };
                Next::Continue
            }
            None => self.attempt(),
        }
    }

    /// A probed tile within [`PROBE_RADIUS`] of the player that no stand reaches.
    fn blocked_near_here(blocked: Tile) -> bool {
        match here() {
            Some(here) => {
                blocked.level == here.level
                    && here.cheb(blocked) <= PROBE_RADIUS
                    && has_no_stand(blocked, 1)
            }
            None => false,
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
        // Not dispatched: one tick, then the caller decides.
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
                self.phase = Phase::Clearing {
                    clear: Clear::new(toward),
                    cant_reach: true,
                };
                Next::Continue
            }
            None => self.unreachable(None),
        }
    }

    fn clearing(&mut self, mut clear: Clear, cant_reach: bool, cx: &mut Cx<'_>) -> Next {
        match clear.step(cx, &mut self.logger.lines) {
            None => {
                self.phase = Phase::Clearing { clear, cant_reach };
                Next::Wait
            }
            Some(true) => {
                self.round += 1;
                Next::Continue
            }
            Some(false) if cant_reach => self.unreachable(Some(clear.toward)),
            Some(false) => self.attempt(),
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

    fn unreachable(&mut self, toward: Option<Tile>) -> Next {
        self.logger
            .lines
            .push_back(unreachable_line(&self.what, toward));
        Next::Done("unreachable")
    }
}

/// The step's answer for a decided [`Next`]; `None` goes round the loop again.
fn into_step(next: Next) -> Option<Step<&'static str>> {
    match next {
        Next::Continue => None,
        Next::Wait => Some(Step::Wait),
        Next::Done(status) => Some(Step::Done(status)),
        Next::Call(hook, args) => Some(Step::Call(Call { hook, args })),
    }
}
