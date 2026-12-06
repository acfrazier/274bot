//! The clue machine's isolate rows (fence F09): the thin step-machine host.
//!
//! The gameplay policy — the token, the phases, the clock, the identify, the
//! search, dig, guarded, trio, talk, key, puzzle, shop and Entrana arms, the
//! verbs and the whole Sherlock card — lives in [`script::clue`],
//! surface-neutral. This module runs that machine as the [`crate::machine`]
//! `clue` family: it decodes the start arguments, drives the 3554 duel
//! crossing as its own nested family, maps the machine's callback kinds onto
//! the script's `enabled` / `log` / `setStatus` hooks through [`Cx::ask`],
//! maps each verb onto the row's own step through [`script::clue::verb_req`],
//! and waits out delays in ticks. [`clue_host`] lends this call's echo
//! payload over the isolate's posted scene to the machine as its
//! [`script::clue::scene::Pages`] lens. JavaScript starts the family and
//! awaits one completion.

use crate::compat::clue_host;

/// One machine verb's posted integer field. The compatibility family reads
/// only the small integer fields of the machine's own emitted steps.
fn i32_field(step: &Value, key: &str) -> Option<i32> {
    i32::try_from(step.get(key)?.as_i64()?).ok()
}

use crate::machine::{Begin, Call, Cx, Family, Reply, Step, Thrown};
use crate::scene::selected_data::selected_data;
use script::clue::verb_req;
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) const HOOK_ENABLED: usize = 0;
pub(crate) const HOOK_LOG: usize = 1;
pub(crate) const HOOK_STATUS: usize = 2;

#[derive(Deserialize)]
pub(crate) struct ClueArgs {
    pub(crate) token: u64,
}

/// Execute-loop family over the clue session.
pub struct Clue {
    token: u64,
    last_hook: Option<usize>,
    resume: Option<bool>,
    /// The 3554 Duel Arena crossing, while it runs.
    duel_travel: Option<script::economy::duel::travel::Travel>,
    duel_crossed: bool,
}

impl Clue {
    /// Drive the 3554 crossing and forward its log lines. `None` when no
    /// crossing runs or it just crossed (the trail goes on); else what this
    /// step returns.
    fn drive_travel(&mut self, cx: &mut Cx<'_>) -> Option<Step<Value>> {
        let travel = self.duel_travel.as_mut()?;
        let out = travel.drive(cx);
        while let Some(line) = travel.pop_log() {
            if cx.has(HOOK_LOG) && cx.ask(HOOK_LOG, &[json!(line)]).is_err() {
                return Some(Step::Wait);
            }
        }
        let Some(crossed) = out else {
            return Some(Step::Wait);
        };
        self.duel_travel = None;
        self.duel_crossed = crossed;
        (!crossed).then(|| Step::Done(json!({ "kind": "aborted", "reason": "clue-duel" })))
    }

    /// Records the last hook's reply; a thrown hook fails the step.
    fn absorb_reply(&mut self, reply: Reply) -> Result<(), Thrown> {
        match (self.last_hook.take(), reply) {
            (None, _) => Ok(()),
            (Some(HOOK_ENABLED), Reply::Value(value)) => {
                self.resume = Some(value.as_bool() == Some(true));
                Ok(())
            }
            (Some(_), Reply::Threw(thrown)) => Err(thrown),
            (Some(_), Reply::Value(_)) => Ok(()),
        }
    }

    fn next_payload(&mut self) -> Value {
        let mut payload = json!({ "op": "next", "token": self.token });
        if let Some(resume) = self.resume.take() {
            payload["resume"] = json!(resume);
        }
        if self.duel_crossed {
            payload["duel_crossed"] = json!(true);
        }
        payload
    }

    /// Handles one row the machine posted; `None` asks for the next row.
    fn on_row(&mut self, cx: &mut Cx<'_>, step: Value) -> Option<Step<Value>> {
        let kind = step.get("kind").and_then(Value::as_str).unwrap_or("");
        match kind {
            "callback.enabled" | "callback.log" | "callback.setStatus" => {
                self.on_callback(cx, kind, &step)
            }
            "grind-ready" => None,
            "wait" | "supplies-needed" | "no-shop" => Some(Step::Wait),
            "yield" | "done" | "dead" | "abandon" | "guardian-lost" | "aborted" => {
                Some(Step::Done(step))
            }
            "combat" => Some(Step::Done(
                json!({ "kind": "aborted", "reason": "clue-combat-driver" }),
            )),
            "duel-travel" => self.start_travel(cx, &step),
            _ => {
                if let Some(req) = verb_req(&step) {
                    cx.emit(req);
                    return Some(Step::Wait);
                }
                Some(Step::Done(step))
            }
        }
    }

    /// The machine's three script hooks; a hook the script did not register
    /// is skipped, except `enabled`, which resumes the trail as granted.
    fn on_callback(&mut self, cx: &Cx<'_>, kind: &str, step: &Value) -> Option<Step<Value>> {
        match kind {
            "callback.enabled" if !cx.has(HOOK_ENABLED) => {
                self.resume = Some(true);
                None
            }
            "callback.enabled" => self.callback(HOOK_ENABLED, Vec::new()),
            "callback.log" => self.message_callback(cx, HOOK_LOG, step),
            _ => self.message_callback(cx, HOOK_STATUS, step),
        }
    }

    fn callback(&mut self, hook: usize, args: Vec<Value>) -> Option<Step<Value>> {
        self.last_hook = Some(hook);
        Some(Step::Call(Call { hook, args }))
    }

    /// A message hook runs only when the script registered it.
    fn message_callback(&mut self, cx: &Cx<'_>, hook: usize, step: &Value) -> Option<Step<Value>> {
        if !cx.has(hook) {
            return None;
        }
        self.callback(
            hook,
            vec![step.get("message").cloned().unwrap_or(json!(""))],
        )
    }

    fn start_travel(&mut self, cx: &mut Cx<'_>, step: &Value) -> Option<Step<Value>> {
        let field = |key| i32_field(step, key);
        let (Some(x), Some(z), Some(level), Some(radius)) =
            (field("x"), field("z"), field("level"), field("radius"))
        else {
            return Some(Step::Done(
                json!({ "kind": "aborted", "reason": "clue-duel" }),
            ));
        };
        self.duel_travel = Some(script::economy::duel::travel::Travel::clue(
            x, z, level, radius,
        ));
        self.drive_travel(cx)
    }
}

impl Family for Clue {
    const NAME: &'static str = "clue";
    const EXCLUSIVE: bool = true;
    const KICK_ON_START: bool = true;
    const CALLBACKS: &'static [&'static str] = &["enabled", "log", "setStatus"];
    type Args = ClueArgs;
    type Output = Value;

    fn begin(args: ClueArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        match script::clue::session_live(args.token).then_some(args.token) {
            Some(token) => Begin::Run(Self {
                token,
                last_hook: None,
                resume: None,
                duel_travel: None,
                duel_crossed: false,
            }),
            None => Begin::Refuse("stale".into()),
        }
    }

    /// A superseded trail stops the crossing walk it armed.
    fn release(&self) -> Option<script::interact::InteractReq> {
        self.duel_travel
            .as_ref()
            .and_then(script::economy::duel::travel::Travel::release)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        if let Some(reply) = cx.reply() {
            if let Err(thrown) = self.absorb_reply(reply) {
                return Step::Fail(thrown);
            }
        }
        if let Some(step) = self.drive_travel(cx) {
            return step;
        }
        let selected = selected_data();
        loop {
            let payload = self.next_payload();
            let step = clue_host::dispatch(selected.as_deref(), &payload);
            if let Some(stop) = self.on_row(cx, step) {
                return stop;
            }
        }
    }
}
