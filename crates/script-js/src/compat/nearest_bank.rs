//! Nearest-bank production setup. Selection, walk, and access stay native.

use crate::compat::phases::run_phases;
use crate::machine::{Begin, Cx, Family, NativeBankChild, Step, Thrown};
use crate::scene::bank_select;
use crate::travel::walk::{here, Resilient};
use api::named_banks::NamedBank;
use script::bank::ops::bank_near;
use script::bank::request::BankSeatArgs;
use script::interact::InteractReq;
use script::native_bank::bank_value;
use serde::Deserialize;
use serde_json::{json, Value};

const STATUS: usize = 0;
const LOG: usize = 1;
const ACCESS_LOG: usize = 2;

#[derive(Deserialize)]
pub(crate) struct Args {
    status: Option<String>,
}

pub(crate) struct OpenNearestBank {
    status: Option<String>,
    bank: Option<NamedBank>,
    phase: Phase,
}

enum Phase {
    Select,
    Walk(Box<Resilient>),
    Access,
    Open(NativeBankChild),
}

impl Family for OpenNearestBank {
    const NAME: &'static str = "open-nearest-bank";
    const CALLBACKS: &'static [&'static str] = &["status", "log", "accessLog"];
    const KICK_ON_START: bool = true;
    type Args = Args;
    type Output = Value;

    fn begin(args: Args, _: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self {
            status: args.status,
            bank: None,
            phase: Phase::Select,
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        run_phases(|| self.advance(cx))
    }

    fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            Phase::Walk(walk) => walk.release(),
            _ => None,
        }
    }
}

impl OpenNearestBank {
    /// Runs one phase; `Some` returns that step, `None` runs the next phase.
    fn advance(&mut self, cx: &mut Cx<'_>) -> Option<Step<Value>> {
        match self.phase {
            Phase::Select => self.select(cx),
            Phase::Walk(_) => self.walk_step(cx),
            Phase::Access => self.access(cx),
            Phase::Open(_) => self.open_step(cx),
        }
    }

    fn select(&mut self, cx: &mut Cx<'_>) -> Option<Step<Value>> {
        let Some((here, Some(bank))) = here().map(|tile| (tile, bank_select::nearest_bank(tile)))
        else {
            return Some(failed(cx, "no reachable bank"));
        };
        let status = self
            .status
            .take()
            .unwrap_or_else(|| format!("banking at {}", bank.name));
        if cx.ask(STATUS, &[json!(status)]).is_err() {
            return Some(Step::Wait);
        }
        self.bank = Some(bank);
        self.phase = Phase::Access;
        // Banking.ts:72–77 requires a radius-3 walk from outside
        // four tiles on the same level; use the existing native ladder.
        if !bank_near(Some(here), bank.tile, 4) {
            match Resilient::new(bank.tile, 3, 180_000, Some(4), false).start(cx) {
                Ok(walk) => self.phase = Phase::Walk(Box::new(walk)),
                Err(true) => {}
                Err(false) => return Some(failed(cx, "walk to the bank failed — retrying")),
            }
        }
        None
    }

    fn walk_step(&mut self, cx: &mut Cx<'_>) -> Option<Step<Value>> {
        let Phase::Walk(walk) = &mut self.phase else {
            return None;
        };
        let settled = walk.step(cx);
        while let Some(line) = walk.pop_log() {
            if cx.ask(ACCESS_LOG, &[json!(line)]).is_err() {
                return Some(Step::Wait);
            }
        }
        match settled {
            Some(true) => {
                self.phase = Phase::Access;
                None
            }
            Some(false) => Some(failed(cx, "walk to the bank failed — retrying")),
            None => Some(Step::Wait),
        }
    }

    fn access(&mut self, cx: &mut Cx<'_>) -> Option<Step<Value>> {
        let Some(bank) = self.bank else {
            return Some(failed(cx, "no reachable bank"));
        };
        let args = BankSeatArgs::open_access(bank);
        match NativeBankChild::start(args, &[("log", ACCESS_LOG)], cx) {
            Ok(child) => {
                self.phase = Phase::Open(child);
                None
            }
            Err(error) => Some(Step::Fail(Thrown::new(error))),
        }
    }

    fn open_step(&mut self, cx: &mut Cx<'_>) -> Option<Step<Value>> {
        let Phase::Open(child) = &mut self.phase else {
            return None;
        };
        match child.poll_value(cx) {
            Ok(Value::Bool(true)) => Some(Step::Done(
                self.bank.as_ref().map_or(Value::Null, bank_value),
            )),
            Ok(_) => Some(failed(cx, "could not open the bank — retrying")),
            Err(step) => Some(step),
        }
    }
}

fn failed(cx: &mut Cx<'_>, message: &str) -> Step<Value> {
    if cx.ask(LOG, &[json!(message)]).is_err() {
        return Step::Wait;
    }
    Step::Done(Value::Null)
}
