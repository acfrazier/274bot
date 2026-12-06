//! Host-level tests for the step-machine host.

use script::interact::InteractReq;
use serde_json::Value;

use super::cx::{Cx, Ended};
use super::family::{AbortReason, Begin, Call, Family, Reply, Step};
use super::start::start_with_parent;

use serde::Deserialize;
use serde_json::json;

/// Test family: emits `if-button {button}` at begin, one `if-button`
/// per step for `steps` steps, then completes with the step count.
/// `deadline_ms` arms the clock at begin; a reached bound completes
/// with `"timeout"`.
pub(crate) struct Probe {
    left: u32,
    done: u32,
    button: i32,
    deadline: bool,
}

#[derive(Deserialize)]
pub(crate) struct ProbeArgs {
    button: i32,
    steps: u32,
    #[serde(default)]
    refuse: bool,
    #[serde(default)]
    deadline_ms: Option<u64>,
}

impl Family for Probe {
    const NAME: &'static str = "probe";
    const SNAPSHOT_SENSITIVE: bool = true;
    type Args = ProbeArgs;
    type Output = Value;

    fn begin(args: ProbeArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        cx.emit(InteractReq::IfButton {
            component_id: args.button,
        });
        if args.refuse {
            return Begin::Refuse("probe refused".into());
        }
        if args.steps == 0 {
            return Begin::Done(json!(0));
        }
        if let Some(ms) = args.deadline_ms {
            cx.clock().arm(ms);
        }
        Begin::Run(Self {
            left: args.steps,
            done: 0,
            button: args.button,
            deadline: args.deadline_ms.is_some(),
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        if self.deadline {
            return if cx.clock().bound_reached() {
                Step::Done(json!("timeout"))
            } else {
                Step::Wait
            };
        }
        if self.left == 0 {
            return Step::Done(json!(self.done));
        }
        self.left -= 1;
        self.done += 1;
        cx.emit(InteractReq::IfButton {
            component_id: self.button + self.done as i32,
        });
        Step::Wait
    }
}

/// [`Probe`] as an exclusive family; records its abort reason.
pub(crate) struct Solo(Probe);

thread_local! {
    static SOLO_ABORTS: std::cell::Cell<Option<AbortReason>> =
        const { std::cell::Cell::new(None) };
}

impl Family for Solo {
    const NAME: &'static str = "solo";
    const EXCLUSIVE: bool = true;
    type Args = ProbeArgs;
    type Output = Value;

    fn begin(args: ProbeArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        match Probe::begin(args, cx) {
            Begin::Run(probe) => Begin::Run(Self(probe)),
            Begin::Done(out) => Begin::Done(out),
            Begin::Refuse(reason) => Begin::Refuse(reason),
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        Family::step(&mut self.0, cx)
    }

    fn abort(&mut self, why: AbortReason) {
        SOLO_ABORTS.with(|cell| cell.set(Some(why)));
    }
}

/// An exclusive probe whose host work is a walk: its release is the
/// walk's AbortWalk, request id = its button.
pub(crate) struct Walker(Probe, u64);

impl Family for Walker {
    const NAME: &'static str = "walker";
    const EXCLUSIVE: bool = true;
    const WALKING_OPERATION: bool = true;
    type Args = ProbeArgs;
    type Output = Value;

    fn begin(args: ProbeArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        let id = u64::try_from(args.button).unwrap_or(0);
        match Probe::begin(args, cx) {
            Begin::Run(probe) => Begin::Run(Self(probe, id)),
            Begin::Done(out) => Begin::Done(out),
            Begin::Refuse(reason) => Begin::Refuse(reason),
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        Family::step(&mut self.0, cx)
    }

    fn release(&self) -> Option<InteractReq> {
        Some(InteractReq::AbortWalk { request_id: self.1 })
    }
}

/// Test family over two script callbacks: `sync(1, 'a')`, then
/// `later(<sync reply>)` (typically async), then `mark()` once
/// `after_ticks` more steps passed, completing with every reply. A
/// throwing callback fails the machine with its message.
pub(crate) struct Hooked {
    replies: Vec<Value>,
    after_ticks: u32,
    emit: i32,
}

#[derive(Deserialize)]
pub(crate) struct HookedArgs {
    #[serde(default)]
    after_ticks: u32,
    #[serde(default)]
    emit: i32,
}

impl Family for Hooked {
    const NAME: &'static str = "hooked";
    const CALLBACKS: &'static [&'static str] = &["sync", "later", "mark"];
    const SYNC_HOOKS: &'static [usize] = &[0];
    type Args = HookedArgs;
    type Output = Value;

    fn begin(args: HookedArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self {
            replies: Vec::new(),
            after_ticks: args.after_ticks,
            emit: args.emit,
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        match cx.reply() {
            Some(Reply::Threw(message)) => return Step::Fail(message),
            Some(Reply::Value(value)) => {
                self.replies.push(value);
                if self.emit != 0 {
                    cx.emit(InteractReq::IfButton {
                        component_id: self.emit + self.replies.len() as i32,
                    });
                }
            }
            None => {}
        }
        match self.replies.len() {
            0 => Step::Call(Call {
                hook: 0,
                args: vec![json!(1), json!("a")],
            }),
            1 => Step::Call(Call {
                hook: 1,
                args: vec![self.replies[0].clone()],
            }),
            2 if self.after_ticks > 0 => {
                self.after_ticks -= 1;
                Step::Wait
            }
            2 => Step::Call(Call {
                hook: 2,
                args: Vec::new(),
            }),
            _ => Step::Done(Value::Array(std::mem::take(&mut self.replies))),
        }
    }
}

/// Calls `each(i)` for i in 0..calls, then completes with the replies.
/// A throw fails the machine, unless `keep` records its message.
pub(crate) struct Burst {
    calls: usize,
    keep: bool,
    replies: Vec<Value>,
}

#[derive(Deserialize)]
pub(crate) struct BurstArgs {
    calls: usize,
    #[serde(default)]
    keep: bool,
}

impl Family for Burst {
    const NAME: &'static str = "burst";
    const SNAPSHOT_SENSITIVE: bool = true;
    const CALLBACKS: &'static [&'static str] = &["each"];
    type Args = BurstArgs;
    type Output = Value;

    fn begin(args: BurstArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self {
            calls: args.calls,
            keep: args.keep,
            replies: Vec::new(),
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        match cx.reply() {
            Some(Reply::Threw(thrown)) if self.keep => {
                self.replies.push(json!(thrown.message()));
            }
            Some(Reply::Threw(thrown)) => return Step::Fail(thrown),
            Some(Reply::Value(value)) => self.replies.push(value),
            None => {}
        }
        if self.replies.len() == self.calls {
            return Step::Done(Value::Array(std::mem::take(&mut self.replies)));
        }
        Step::Call(Call {
            hook: 0,
            args: vec![json!(self.replies.len())],
        })
    }
}

/// Settles at begin with which of `a`, `b`, `c` were present.
pub(crate) struct Present;

impl Family for Present {
    const NAME: &'static str = "present";
    const CALLBACKS: &'static [&'static str] = &["a", "b", "c"];
    type Args = Value;
    type Output = Value;

    fn begin(_args: Value, cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Done(json!([cx.has(0), cx.has(1), cx.has(2), cx.has(3)]))
    }

    fn step(&mut self, _cx: &mut Cx<'_>) -> Step<Value> {
        Step::Wait
    }
}

/// A begin that (wrongly) starts another machine; settles with what
/// that start returned.
pub(crate) struct Nested;

impl Family for Nested {
    const NAME: &'static str = "nested";
    type Args = Value;
    type Output = Value;

    fn begin(_args: Value, _cx: &mut Cx<'_>) -> Begin<Self> {
        let inner = start_with_parent(
            "probe",
            json!({ "button": 1, "steps": 1 }),
            Vec::new(),
            0,
            None,
        );
        Begin::Done(json!(format!("{inner:?}")))
    }

    fn step(&mut self, _cx: &mut Cx<'_>) -> Step<Value> {
        Step::Wait
    }
}

/// Exclusive: calls `again()` once, then emits `if-button 999` each
/// step; `quiet` rows only wait.
pub(crate) struct SoloHooked {
    quiet: bool,
    called: bool,
}

#[derive(Deserialize)]
pub(crate) struct SoloHookedArgs {
    #[serde(default)]
    quiet: bool,
}

impl Family for SoloHooked {
    const NAME: &'static str = "solo-hooked";
    const EXCLUSIVE: bool = true;
    const CALLBACKS: &'static [&'static str] = &["again"];
    type Args = SoloHookedArgs;
    type Output = Value;

    fn begin(args: SoloHookedArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self {
            quiet: args.quiet,
            called: false,
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        if self.quiet {
            return Step::Wait;
        }
        if !self.called {
            self.called = true;
            return Step::Call(Call {
                hook: 0,
                args: Vec::new(),
            });
        }
        cx.emit(InteractReq::IfButton { component_id: 999 });
        Step::Wait
    }
}

/// Asks `hooks.get(i)` inline `asks` times in one step, emitting
/// `if-button i` after each answer, then completes with the answers.
/// Keeps stepping after a failed ask, to prove the host ends the row.
pub(crate) struct Inline {
    asks: usize,
}

#[derive(Deserialize)]
pub(crate) struct InlineArgs {
    asks: usize,
}

impl Family for Inline {
    const NAME: &'static str = "inline";
    const CALLBACKS: &'static [&'static str] = &["get"];
    type Args = InlineArgs;
    type Output = Value;

    fn begin(args: InlineArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        assert_eq!(
            cx.ask(0, &[json!(0)]),
            Err(Ended),
            "begin has no script side"
        );
        Begin::Run(Self { asks: args.asks })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        let mut answers = Vec::new();
        for i in 0..self.asks {
            if let Ok(value) = cx.ask(0, &[json!(i)]) {
                answers.push(value);
            }
            cx.emit(InteractReq::IfButton {
                component_id: i as i32,
            });
        }
        Step::Done(Value::Array(answers))
    }
}

/// Exclusive: asks `get()` once per step, then emits `if-button 5`.
pub(crate) struct SoloAsker;

impl Family for SoloAsker {
    const NAME: &'static str = "solo-asker";
    const EXCLUSIVE: bool = true;
    const CALLBACKS: &'static [&'static str] = &["get"];
    type Args = Value;
    type Output = Value;

    fn begin(_args: Value, _cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        if cx.ask(0, &[json!(0)]).is_err() {
            return Step::Wait;
        }
        cx.emit(InteractReq::IfButton { component_id: 5 });
        Step::Wait
    }
}

/// Calls `ask()` once and completes with its reply. Used to start
/// another machine from inside a callback.
pub(crate) struct Ask;

impl Family for Ask {
    const NAME: &'static str = "ask";
    const CALLBACKS: &'static [&'static str] = &["ask"];
    type Args = Value;
    type Output = Value;

    fn begin(_args: Value, _cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        match cx.reply() {
            Some(Reply::Threw(thrown)) => Step::Fail(thrown),
            Some(Reply::Value(value)) => Step::Done(value),
            None => Step::Call(Call {
                hook: 0,
                args: Vec::new(),
            }),
        }
    }
}

/// Feeds a fixture effect through Hunt's real notification/decision
/// consumer, without duplicating its notes loop or callback mapping.
pub(crate) struct NotificationOrder {
    started: bool,
}

impl Family for NotificationOrder {
    const NAME: &'static str = "notification-order";
    const CALLBACKS: &'static [&'static str] = script::hunt::HOOKS;
    const KICK_ON_START: bool = true;
    type Args = Value;
    type Output = Value;

    fn begin(_args: Value, _cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self { started: false })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        if self.started {
            return match cx.reply() {
                Some(Reply::Value(value)) => Step::Done(value),
                Some(Reply::Threw(thrown)) => Step::Fail(thrown),
                None => Step::Wait,
            };
        }
        self.started = true;
        let effect = json!({
            "kind": "eat",
            "notes": [{"kind": "count-kill"}, {"kind": "count-kill"}],
        });
        match crate::compat::hunt::characterize_effect(&effect, cx) {
            Ok(Some(step)) => step,
            Ok(None) | Err(_) => Step::Wait,
        }
    }
}

/// KICK_ON_START: calls `each(0)`, `each(1)`, emits `if-button 60`,
/// then completes with the replies (at once when `done`, else on the
/// next step).
pub(crate) struct Kicked {
    done: bool,
    replies: Vec<Value>,
}

#[derive(Deserialize)]
pub(crate) struct KickedArgs {
    done: bool,
}

impl Family for Kicked {
    const NAME: &'static str = "kicked";
    const CALLBACKS: &'static [&'static str] = &["each"];
    const KICK_ON_START: bool = true;
    type Args = KickedArgs;
    type Output = Value;

    fn begin(args: KickedArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self {
            done: args.done,
            replies: Vec::new(),
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        if let Some(Reply::Value(value)) = cx.reply() {
            self.replies.push(value);
            if self.replies.len() == 2 {
                cx.emit(InteractReq::IfButton { component_id: 60 });
                if !self.done {
                    return Step::Wait;
                }
            }
        }
        if self.replies.len() < 2 {
            return Step::Call(Call {
                hook: 0,
                args: vec![json!(self.replies.len())],
            });
        }
        Step::Done(Value::Array(self.replies.clone()))
    }
}
