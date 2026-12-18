//! The count hook is synchronous, but each call consumes a separate machine step.

use crate::bank::{compat::js_number, BankCallback};
use crate::compat::phases::run_phases;
use crate::machine::{Begin, Cx, Family, NativeBankChild, Step, Thrown};
use crate::scene::observed::{self, Scene};
use crate::task::posted_tick;
use script::bank::ops::{fixed_chunk, named_counts, next_chunk, Chunk};
use script::bank::request::{BankSeatArgs, BankSeatOperation};
use serde::Deserialize;
use serde_json::{json, Value};

/// Frozen withdraw rounds (`guard < 40`).
const ROUNDS: u32 = 40;
/// Frozen wait for a Withdraw-10/5/1 to land (`delayUntil(…, 2500)`).
pub const LAND_MS: u64 = 2_500;
/// Frozen `closeBankAndConfirmCount` count wait.
pub const CONFIRM_MS: u64 = 3_000;

/// `Inventory.isFull()` from the posted backpack.
fn inventory_full(scene: &Scene) -> bool {
    let session = scene.since_login();
    let size = session.inv_size().unwrap_or(0);
    size > 0 && session.inv_used() >= usize::try_from(size).unwrap_or(usize::MAX)
}

/// The caller's `count` hook in both families.
const COUNT: usize = 0;

enum Phase {
    Start,
    Check,
    Before,
    Await {
        child: NativeBankChild,
        before: f64,
        delta: bool,
    },
    AfterX(f64),
    Land(f64),
    Finish,
}

#[derive(Deserialize)]
pub(crate) struct WithdrawToArgs {
    name: String,
    #[serde(default)]
    target: Value,
}

/// One awaited frozen `withdrawTo(name, target, countInInv)`.
pub(crate) struct WithdrawTo {
    name: String,
    target: f64,
    counter: BankCallback,
    start: f64,
    round: u32,
    phase: Phase,
}

impl Family for WithdrawTo {
    const NAME: &'static str = "bank_withdraw_to";
    const SNAPSHOT_SENSITIVE: bool = true;
    const CALLBACKS: &'static [&'static str] = &["count"];
    /// Frozen `countInInv()` is a synchronous call: a returned promise is a
    /// value (`NaN` once it meets a number).
    const SYNC_HOOKS: &'static [usize] = &[COUNT];
    /// `const start = countInInv()` and the first withdraw join the
    /// caller's tick.
    const KICK_ON_START: bool = true;
    type Args = WithdrawToArgs;
    type Output = Value;

    fn begin(args: WithdrawToArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        if crate::machine::bank_transfer_busy() {
            return Begin::Done(json!(0));
        }
        Begin::Run(Self {
            counter: BankCallback::default(),
            name: args.name,
            target: js_number(&args.target),
            start: 0.0,
            round: 0,
            phase: Phase::Start,
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        run_phases(|| self.advance(cx).err())
    }
}

impl WithdrawTo {
    fn count(&mut self, cx: &mut Cx<'_>) -> Result<f64, Step<Value>> {
        if cx.has(COUNT) {
            return self
                .counter
                .read(cx, COUNT, Vec::new)
                .map(|v| js_number(&v));
        }
        Ok(observed::with(|scene| {
            let session = scene.since_login();
            let rows = session.inv().map_or(&[][..], Vec::as_slice);
            named_counts(rows, &self.name).map(f64::from).sum()
        }))
    }

    fn advance(&mut self, cx: &mut Cx<'_>) -> Result<(), Step<Value>> {
        if matches!(self.phase, Phase::Check) && self.round >= ROUNDS {
            self.phase = Phase::Finish;
        }
        self.phase = match self.phase {
            Phase::Start => {
                self.start = self.count(cx)?;
                Phase::Check
            }
            Phase::Check => {
                if self.count(cx)? < self.target && !observed::with(inventory_full) {
                    Phase::Before
                } else {
                    Phase::Finish
                }
            }
            Phase::Before => {
                let count = self.count(cx)?;
                self.withdraw(cx, count, next_chunk(self.target - count))?
            }
            Phase::Await {
                ref mut child,
                before,
                delta,
            } => {
                let value = child.poll_value(cx)?;
                self.settled(cx, before, delta, value)?
            }
            Phase::AfterX(before) | Phase::Land(before) => self.landing(cx, before)?,
            Phase::Finish => return Err(Step::Done(json!(self.count(cx)? - self.start))),
        };
        Ok(())
    }

    fn settled(
        &self,
        cx: &mut Cx<'_>,
        before: f64,
        delta: bool,
        value: Value,
    ) -> Result<Phase, Step<Value>> {
        if !delta {
            cx.clock().arm(LAND_MS);
            return Ok(Phase::Land(before));
        }
        if value == Value::Bool(true) {
            return Ok(Phase::AfterX(before));
        }
        self.fallback(cx, before)
    }

    fn landing(&mut self, cx: &mut Cx<'_>, before: f64) -> Result<Phase, Step<Value>> {
        if self.count(cx)? > before {
            self.round += 1;
            return Ok(Phase::Check);
        }
        if matches!(self.phase, Phase::AfterX(_)) {
            return self.fallback(cx, before);
        }
        if cx.clock().bound_reached() {
            return Ok(Phase::Finish);
        }
        Err(Step::Wait)
    }

    fn fallback(&self, cx: &Cx<'_>, before: f64) -> Result<Phase, Step<Value>> {
        self.withdraw(
            cx,
            before,
            Some(Chunk::Op(fixed_chunk(self.target - before))),
        )
    }

    fn withdraw(
        &self,
        cx: &Cx<'_>,
        before: f64,
        chunk: Option<Chunk>,
    ) -> Result<Phase, Step<Value>> {
        let Some(chunk) = chunk else {
            return Ok(Phase::Finish);
        };
        let args = BankSeatArgs::withdraw_chunk(self.name.clone(), chunk);
        let delta = args.operation() == BankSeatOperation::WithdrawDelta;
        let child = NativeBankChild::start(args, &[], cx)
            .map_err(|error| Step::Fail(Thrown::new(error)))?;
        Ok(Phase::Await {
            child,
            before,
            delta,
        })
    }
}

#[derive(Deserialize)]
pub(crate) struct CloseConfirmArgs {
    #[serde(default)]
    expected: Value,
}

enum ClosePhase {
    Begin,
    Closing(NativeBankChild),
    /// `delayTicks(1)` after the close, from this posted tick.
    Tick(u64),
    Confirm,
}

/// One awaited frozen `closeBankAndConfirmCount(expected, count)`.
pub(crate) struct CloseConfirm {
    expected: f64,
    counter: BankCallback,
    phase: ClosePhase,
}

impl Family for CloseConfirm {
    const NAME: &'static str = "bank_close_confirm";
    const SNAPSHOT_SENSITIVE: bool = true;
    const CALLBACKS: &'static [&'static str] = &["count"];
    /// Frozen `count()` is a synchronous call.
    const SYNC_HOOKS: &'static [usize] = &[COUNT];
    const KICK_ON_START: bool = true;
    type Args = CloseConfirmArgs;
    type Output = bool;

    fn begin(args: CloseConfirmArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self {
            expected: js_number(&args.expected),
            counter: BankCallback::default(),
            phase: ClosePhase::Begin,
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        run_phases(|| self.advance(cx).err())
    }
}

impl CloseConfirm {
    fn advance(&mut self, cx: &mut Cx<'_>) -> Result<(), Step<bool>> {
        self.phase = match &mut self.phase {
            ClosePhase::Begin
                if observed::with(|scene| scene.since_login().bank_open().unwrap_or(false)) =>
            {
                let child =
                    NativeBankChild::start(BankSeatArgs::new(BankSeatOperation::Close), &[], cx)
                        .map_err(|error| Step::Fail(Thrown::new(error)))?;
                ClosePhase::Closing(child)
            }
            ClosePhase::Begin => ClosePhase::Tick(posted_tick(cx)),
            ClosePhase::Closing(child) => {
                if child.poll_value(cx)? != Value::Bool(true) {
                    return Err(Step::Done(false));
                }
                ClosePhase::Tick(posted_tick(cx))
            }
            ClosePhase::Tick(from) if posted_tick(cx) <= *from => return Err(Step::Wait),
            ClosePhase::Tick(_) => {
                cx.clock().arm(CONFIRM_MS);
                ClosePhase::Confirm
            }
            ClosePhase::Confirm => {
                let count = js_number(&self.counter.read(cx, COUNT, Vec::new)?);
                let confirmed = count >= self.expected;
                if confirmed || cx.clock().bound_reached() {
                    return Err(Step::Done(confirmed));
                }
                return Err(Step::Wait);
            }
        };
        Ok(())
    }
}
