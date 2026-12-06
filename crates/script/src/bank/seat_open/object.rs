//! Object-access opening: the phase machine for bank objects and their opener objects.

use super::access::ObjectAccess;
use super::booth::{BoothMode, BoothOpen};
use super::dialog::{native_chat, DialogPress, NativeChat};
use super::loc::{live_loc, loc_with_action, pick_action, usable_loc, AccessLoc};
use super::log::LogCall;
use super::timing::{
    access_walk_options, bank_state, resume_walk, walk_arrived, walk_request, OpeningWalk,
    TickBound, TimeBound,
};
use super::*;
use crate::reach_rules::Target;

pub(super) enum AfterContinue {
    Approach(AccessLoc),
    Next,
}

pub(super) enum ObjectPhase {
    Start,
    BoothWalk {
        walk: OpeningWalk,
        target: WorldTile,
        deadline: TimeBound,
    },
    Booth(Box<BoothOpen>),
    Opener(OpenerPhase),
    Near(NearPhase),
    Dialog(DialogPhase),
    Ready(Option<TickBound>),
    Finish(bool),
}

pub(super) enum OpenerPhase {
    Find(u8),
    Wait { attempt: u8, deadline: TimeBound },
    Delay { attempt: u8, until: u64 },
    Gate,
}

pub(super) enum NearPhase {
    Find(u32),
    Wait {
        attempt: u32,
        loc: AccessLoc,
        first: bool,
        deadline: TimeBound,
    },
    Approach {
        attempt: u32,
        loc: AccessLoc,
    },
    Retry {
        attempt: u32,
        loc: AccessLoc,
    },
    Walk {
        walk: OpeningWalk,
        attempt: u32,
        loc: AccessLoc,
        target: WorldTile,
        deadline: TimeBound,
    },
}

pub(super) enum DialogPhase {
    Continue {
        attempt: u32,
        press: DialogPress,
        after: AfterContinue,
    },
    Open {
        attempt: u32,
        after: AfterContinue,
        deadline: TickBound,
    },
}

pub(super) fn object_start_phase(args: &ObjectAccess, target_present: bool) -> ObjectPhase {
    if args.open_first.is_some() && !target_present {
        ObjectPhase::Opener(OpenerPhase::Find(0))
    } else {
        ObjectPhase::Near(NearPhase::Find(0))
    }
}

pub(super) struct ObjectOpen {
    args: ObjectAccess,
    phase: ObjectPhase,
}

impl ObjectOpen {
    pub(super) fn new(args: ObjectAccess) -> Self {
        Self {
            args,
            phase: ObjectPhase::Start,
        }
    }

    pub(super) fn default_booth(&self) -> bool {
        self.args.open_first.is_none()
            && self.args.name.eq_ignore_ascii_case("bank booth")
            && self.args.op.eq_ignore_ascii_case("use-quickly")
    }

    pub(super) fn poll(
        &mut self,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Poll<Result<bool, ActionError>> {
        loop {
            let phase = std::mem::replace(&mut self.phase, ObjectPhase::Finish(false));
            match self.step(phase, cx, log, log_enabled) {
                Flow::Again => {}
                Flow::Wait => return Poll::Pending,
                Flow::Done(result) => return Poll::Ready(result),
            }
        }
    }

    fn step(
        &mut self,
        phase: ObjectPhase,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        match phase {
            ObjectPhase::Start => self.step_start(cx, log, log_enabled),
            ObjectPhase::BoothWalk {
                walk,
                target,
                deadline,
            } => self.step_booth_walk(walk, target, deadline, cx),
            ObjectPhase::Booth(open) => self.step_booth(open, cx, log, log_enabled),
            ObjectPhase::Opener(phase) => self.step_opener(phase, cx, log, log_enabled),
            ObjectPhase::Near(phase) => self.step_near(phase, cx, log, log_enabled),
            ObjectPhase::Dialog(phase) => self.step_dialog(phase, cx, log, log_enabled),
            ObjectPhase::Ready(deadline) => self.step_ready(deadline, cx, log, log_enabled),
            ObjectPhase::Finish(value) => Flow::Done(Ok(value)),
        }
    }

    fn queue_log(&mut self, line: String, next: ObjectPhase, log: &mut LogCall, log_enabled: bool) {
        self.phase = next;
        log.queue(line, log_enabled);
    }

    fn queue_flow(
        &mut self,
        line: String,
        next: ObjectPhase,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        self.queue_log(line, next, log, log_enabled);
        if log_enabled {
            Flow::Wait
        } else {
            Flow::Again
        }
    }

    fn step_start(
        &mut self,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        if bank_state(cx).0 {
            self.phase = ObjectPhase::Ready(None);
            return Flow::Again;
        }
        if self.default_booth() {
            return self.start_default_booth(cx, log, log_enabled);
        }
        // The opener's presence does not mean its bank target is usable.
        // 289 duel chest content opens Closed chest before Open chest/Bank.
        let target_present = loc_with_action(cx, &self.args.name, &self.args.op).is_some();
        self.phase = object_start_phase(&self.args, target_present);
        Flow::Again
    }

    fn start_default_booth(
        &mut self,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        let Some(booth) = BoothOpen::new(BoothMode::Booth, None, None).select(cx) else {
            return self.queue_flow(
                format!("no usable '{}' in the scene", self.args.name),
                ObjectPhase::Finish(false),
                log,
                log_enabled,
            );
        };
        if walk_arrived(cx, booth.tile, 1) {
            self.phase = ObjectPhase::Booth(Box::new(BoothOpen::new(BoothMode::Booth, None, None)));
            return Flow::Again;
        }
        match cx.walk(walk_request(cx, booth.tile, 1, access_walk_options())) {
            Ok(request_id) => {
                self.phase = ObjectPhase::BoothWalk {
                    walk: OpeningWalk::new(cx, request_id),
                    target: booth.tile,
                    deadline: TimeBound::new(cx, WALK_BOUND_MS),
                };
                Flow::Wait
            }
            Err(ActionError::BudgetExhausted) => {
                self.phase = ObjectPhase::Start;
                Flow::Wait
            }
            Err(error) => Flow::Done(Err(error)),
        }
    }

    fn step_booth_walk(
        &mut self,
        mut walk: OpeningWalk,
        target: WorldTile,
        deadline: TimeBound,
        cx: &mut ActionContext<'_>,
    ) -> Flow {
        if walk_arrived(cx, target, 1) {
            self.phase = ObjectPhase::Booth(Box::new(BoothOpen::new(BoothMode::Booth, None, None)));
            return Flow::Again;
        }
        if deadline.reached(cx) {
            return Flow::Done(Ok(false));
        }
        if let Err(error) = resume_walk(&mut walk, cx, target, 1) {
            return Flow::Done(Err(error));
        }
        self.phase = ObjectPhase::BoothWalk {
            walk,
            target,
            deadline,
        };
        Flow::Wait
    }

    fn step_booth(
        &mut self,
        mut open: Box<BoothOpen>,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        match open.poll(cx, log, log_enabled) {
            Poll::Pending => {
                self.phase = ObjectPhase::Booth(open);
                Flow::Wait
            }
            Poll::Ready(result) => Flow::Done(result),
        }
    }

    fn step_opener(
        &mut self,
        phase: OpenerPhase,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        match phase {
            OpenerPhase::Find(attempt) => self.opener_find(attempt, cx, log, log_enabled),
            OpenerPhase::Wait { attempt, deadline } => self.opener_wait(attempt, deadline, cx),
            OpenerPhase::Delay { attempt, until } => self.opener_delay(attempt, until, cx),
            OpenerPhase::Gate => self.opener_gate(cx, log, log_enabled),
        }
    }

    fn opener_find(
        &mut self,
        attempt: u8,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        if attempt >= 3 || bank_state(cx).0 {
            self.phase = ObjectPhase::Opener(OpenerPhase::Gate);
            return Flow::Again;
        }
        let (name, op) = self.args.open_first.as_ref().expect("opener phase");
        let Some(loc) = loc_with_action(cx, name, op) else {
            let until = cx.evidence().tick.saturating_add(1);
            return self.queue_flow(
                format!("no '{name}' with '{op}' in the scene"),
                ObjectPhase::Opener(OpenerPhase::Delay { attempt, until }),
                log,
                log_enabled,
            );
        };
        let action = pick_action(&loc.actions, op).unwrap_or_else(|| op.clone());
        match cx.emit(loc.interact(&action)) {
            Ok(_) => self.queue_flow(
                format!("opening '{name}' before banking"),
                ObjectPhase::Opener(OpenerPhase::Wait {
                    attempt,
                    deadline: TimeBound::new(cx, OPENER_INTERACT_TIMEOUT_MS),
                }),
                log,
                log_enabled,
            ),
            Err(ActionError::BudgetExhausted) => {
                self.phase = ObjectPhase::Opener(OpenerPhase::Find(attempt));
                Flow::Wait
            }
            Err(error) => Flow::Done(Err(error)),
        }
    }

    fn opener_wait(&mut self, attempt: u8, deadline: TimeBound, cx: &ActionContext<'_>) -> Flow {
        if bank_state(cx).0 || loc_with_action(cx, &self.args.name, &self.args.op).is_some() {
            self.phase = ObjectPhase::Opener(OpenerPhase::Gate);
        } else if deadline.reached(cx) {
            self.phase = ObjectPhase::Opener(OpenerPhase::Find(attempt.saturating_add(1)));
        } else {
            self.phase = ObjectPhase::Opener(OpenerPhase::Wait { attempt, deadline });
            return Flow::Wait;
        }
        Flow::Again
    }

    fn opener_delay(&mut self, attempt: u8, until: u64, cx: &ActionContext<'_>) -> Flow {
        if cx.evidence().tick < until {
            self.phase = ObjectPhase::Opener(OpenerPhase::Delay { attempt, until });
            return Flow::Wait;
        }
        self.phase = ObjectPhase::Opener(OpenerPhase::Find(attempt.saturating_add(1)));
        Flow::Again
    }

    fn opener_gate(
        &mut self,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        if bank_state(cx).0 {
            self.phase = ObjectPhase::Ready(None);
            return Flow::Again;
        }
        if loc_with_action(cx, &self.args.name, &self.args.op).is_none() {
            return self.queue_flow(
                format!("'{}' never became usable", self.args.name),
                ObjectPhase::Finish(false),
                log,
                log_enabled,
            );
        }
        self.phase = ObjectPhase::Near(NearPhase::Find(0));
        Flow::Again
    }

    fn step_near(
        &mut self,
        phase: NearPhase,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        match phase {
            NearPhase::Find(attempt) => self.near_find(attempt, cx, log, log_enabled),
            NearPhase::Wait {
                attempt,
                loc,
                first,
                deadline,
            } => self.near_wait(attempt, loc, first, deadline, cx),
            NearPhase::Approach { attempt, loc } => {
                self.near_approach(attempt, loc, cx, log, log_enabled)
            }
            NearPhase::Retry { attempt, loc } => {
                self.retry_beside(attempt, Some(loc), cx);
                // A spent action budget leaves the phase at `NearRetry`.
                // It resets only with the next observed tick, so wait for
                // that tick. Looping here would never end: nothing inside
                // this poll can restore the budget.
                if matches!(self.phase, ObjectPhase::Near(NearPhase::Retry { .. })) {
                    Flow::Wait
                } else {
                    Flow::Again
                }
            }
            NearPhase::Walk {
                walk,
                attempt,
                loc,
                target,
                deadline,
            } => self.near_walk(walk, attempt, loc, target, deadline, cx),
        }
    }

    fn near_find(
        &mut self,
        attempt: u32,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        if attempt >= 6 || bank_state(cx).0 {
            self.phase = ObjectPhase::Ready(None);
            return Flow::Again;
        }
        let Some(loc) = usable_loc(cx, &self.args.name, false) else {
            return self.queue_flow(
                format!("no usable '{}' in the scene", self.args.name),
                ObjectPhase::Finish(false),
                log,
                log_enabled,
            );
        };
        let Some(action) = pick_action(&loc.actions, &self.args.op) else {
            self.phase = ObjectPhase::Near(NearPhase::Approach { attempt, loc });
            return Flow::Again;
        };
        match cx.emit(loc.interact(&action)) {
            Ok(_) => {
                self.phase = ObjectPhase::Near(NearPhase::Wait {
                    attempt,
                    loc,
                    first: true,
                    deadline: TimeBound::new(cx, OBJECT_INTERACT_TIMEOUT_MS),
                });
                Flow::Wait
            }
            Err(ActionError::BudgetExhausted) => {
                self.phase = ObjectPhase::Near(NearPhase::Find(attempt));
                Flow::Wait
            }
            Err(error) => Flow::Done(Err(error)),
        }
    }

    fn near_wait(
        &mut self,
        attempt: u32,
        loc: AccessLoc,
        first: bool,
        deadline: TimeBound,
        cx: &mut ActionContext<'_>,
    ) -> Flow {
        let (open, _, _) = bank_state(cx);
        let chat = native_chat(cx);
        if chat.can_continue {
            return self.near_continue(attempt, loc, first, deadline, chat, cx);
        }
        if open {
            self.phase = ObjectPhase::Ready(None);
        } else if deadline.reached(cx) {
            self.phase = if first {
                ObjectPhase::Near(NearPhase::Approach { attempt, loc })
            } else {
                ObjectPhase::Near(NearPhase::Find(attempt.saturating_add(1)))
            };
        } else {
            self.phase = ObjectPhase::Near(NearPhase::Wait {
                attempt,
                loc,
                first,
                deadline,
            });
            return Flow::Wait;
        }
        Flow::Again
    }

    fn near_continue(
        &mut self,
        attempt: u32,
        loc: AccessLoc,
        first: bool,
        deadline: TimeBound,
        chat: NativeChat,
        cx: &mut ActionContext<'_>,
    ) -> Flow {
        match DialogPress::send(cx, false, chat) {
            Ok(press) => {
                let after = if first {
                    AfterContinue::Approach(loc)
                } else {
                    AfterContinue::Next
                };
                self.phase = ObjectPhase::Dialog(DialogPhase::Continue {
                    attempt,
                    press,
                    after,
                });
                Flow::Wait
            }
            Err(ActionError::BudgetExhausted) => {
                self.phase = ObjectPhase::Near(NearPhase::Wait {
                    attempt,
                    loc,
                    first,
                    deadline,
                });
                Flow::Wait
            }
            Err(error) => Flow::Done(Err(error)),
        }
    }

    fn near_approach(
        &mut self,
        attempt: u32,
        loc: AccessLoc,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        if live_loc(cx, &loc).is_some_and(|row| Target::loc(row).operable(cx.snapshot())) {
            self.retry_beside(attempt, Some(loc), cx);
            return Flow::Again;
        }
        let (line, target) = self.approach_line(&loc, cx);
        match cx.walk(walk_request(cx, target, 1, access_walk_options())) {
            Ok(request_id) => {
                let deadline = TimeBound::new(cx, NEAR_WALK_TIMEOUT_MS);
                self.queue_flow(
                    line,
                    ObjectPhase::Near(NearPhase::Walk {
                        walk: OpeningWalk::new(cx, request_id),
                        attempt,
                        loc,
                        target,
                        deadline,
                    }),
                    log,
                    log_enabled,
                )
            }
            Err(ActionError::BudgetExhausted) => {
                self.phase = ObjectPhase::Near(NearPhase::Approach { attempt, loc });
                Flow::Wait
            }
            Err(error) => Flow::Done(Err(error)),
        }
    }

    /// The log line and walk target for stepping toward a located booth.
    fn approach_line(&self, loc: &AccessLoc, cx: &ActionContext<'_>) -> (String, WorldTile) {
        match live_loc(cx, loc).and_then(|row| Target::loc(row).stand(cx.snapshot())) {
            Some(stand) => (
                format!(
                    "booth didn't open — stepping to the bank counter at ({}, {})",
                    stand.x, stand.z
                ),
                stand,
            ),
            None => (
                format!(
                    "no reachable tile beside '{}' yet — closing in",
                    self.args.name
                ),
                loc.tile,
            ),
        }
    }

    fn near_walk(
        &mut self,
        mut walk: OpeningWalk,
        attempt: u32,
        loc: AccessLoc,
        target: WorldTile,
        deadline: TimeBound,
        cx: &mut ActionContext<'_>,
    ) -> Flow {
        if walk_arrived(cx, target, 1) || deadline.reached(cx) {
            self.retry_beside(attempt, Some(loc), cx);
            return Flow::Again;
        }
        if let Err(error) = resume_walk(&mut walk, cx, target, 1) {
            return Flow::Done(Err(error));
        }
        self.phase = ObjectPhase::Near(NearPhase::Walk {
            walk,
            attempt,
            loc,
            target,
            deadline,
        });
        Flow::Wait
    }

    fn step_dialog(
        &mut self,
        phase: DialogPhase,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        match phase {
            DialogPhase::Continue {
                attempt,
                press,
                after,
            } => self.dialog_continue(attempt, press, after, cx, log, log_enabled),
            DialogPhase::Open {
                attempt,
                after,
                deadline,
            } => self.dialog_open(attempt, after, deadline, cx, log, log_enabled),
        }
    }

    fn dialog_continue(
        &mut self,
        attempt: u32,
        mut press: DialogPress,
        after: AfterContinue,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        match press.poll(cx) {
            None => {
                self.phase = ObjectPhase::Dialog(DialogPhase::Continue {
                    attempt,
                    press,
                    after,
                });
                Flow::Wait
            }
            Some(true) => {
                self.phase = ObjectPhase::Dialog(DialogPhase::Open {
                    attempt,
                    after,
                    deadline: TickBound::new(cx, DIALOG_OPEN_TIMEOUT_MS),
                });
                Flow::Again
            }
            Some(false) => {
                let next = after_continue(attempt, after);
                self.queue_flow(
                    "bank: failed to Continue the object dialogue".into(),
                    next,
                    log,
                    log_enabled,
                )
            }
        }
    }

    fn dialog_open(
        &mut self,
        attempt: u32,
        after: AfterContinue,
        deadline: TickBound,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        if bank_state(cx).0 {
            self.phase = ObjectPhase::Ready(None);
            return Flow::Again;
        }
        if !deadline.reached(cx) {
            self.phase = ObjectPhase::Dialog(DialogPhase::Open {
                attempt,
                after,
                deadline,
            });
            return Flow::Wait;
        }
        let next = after_continue(attempt, after);
        self.queue_flow(
            "bank: object dialogue completed without opening the bank".into(),
            next,
            log,
            log_enabled,
        )
    }

    fn step_ready(
        &mut self,
        deadline: Option<TickBound>,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Flow {
        let (open, loaded, _) = bank_state(cx);
        if !open {
            return Flow::Done(Ok(false));
        }
        if loaded {
            return Flow::Done(Ok(true));
        }
        let deadline = deadline.unwrap_or_else(|| TickBound::new(cx, READY_TIMEOUT_MS));
        if !deadline.reached(cx) {
            self.phase = ObjectPhase::Ready(Some(deadline));
            return Flow::Wait;
        }
        self.queue_flow(
            "bank: opened but the item list never arrived".into(),
            ObjectPhase::Finish(true),
            log,
            log_enabled,
        )
    }

    fn retry_beside(&mut self, attempt: u32, found: Option<AccessLoc>, cx: &mut ActionContext<'_>) {
        let Some(loc) = usable_loc(cx, &self.args.name, true).or(found) else {
            self.phase = ObjectPhase::Near(NearPhase::Find(attempt.saturating_add(1)));
            return;
        };
        let Some(action) = pick_action(&loc.actions, &self.args.op) else {
            self.phase = ObjectPhase::Near(NearPhase::Find(attempt.saturating_add(1)));
            return;
        };
        match cx.emit(loc.interact(&action)) {
            Ok(_) => {
                self.phase = ObjectPhase::Near(NearPhase::Wait {
                    attempt,
                    loc,
                    first: false,
                    deadline: TimeBound::new(cx, ADJACENT_INTERACT_TIMEOUT_MS),
                });
            }
            Err(ActionError::BudgetExhausted) => {
                self.phase = ObjectPhase::Near(NearPhase::Retry { attempt, loc });
            }
            Err(_) => self.phase = ObjectPhase::Finish(false),
        }
    }
}

pub(super) fn after_continue(attempt: u32, after: AfterContinue) -> ObjectPhase {
    match after {
        AfterContinue::Approach(loc) => ObjectPhase::Near(NearPhase::Approach { attempt, loc }),
        AfterContinue::Next => ObjectPhase::Near(NearPhase::Find(attempt.saturating_add(1))),
    }
}
