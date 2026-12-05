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

use crate::machine::{Begin, Call, Cx, Family, Reply, Step};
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
            match self.last_hook.take() {
                Some(HOOK_ENABLED) => match reply {
                    Reply::Value(value) => self.resume = Some(value.as_bool() == Some(true)),
                    Reply::Threw(thrown) => return Step::Fail(thrown),
                },
                Some(_) => {
                    if let Reply::Threw(thrown) = reply {
                        return Step::Fail(thrown);
                    }
                }
                None => {}
            }
        }
        if let Some(step) = self.drive_travel(cx) {
            return step;
        }
        let selected = selected_data();
        loop {
            let mut payload = json!({ "op": "next", "token": self.token });
            if let Some(resume) = self.resume.take() {
                payload["resume"] = json!(resume);
            }
            if self.duel_crossed {
                payload["duel_crossed"] = json!(true);
            }
            let step = clue_host::dispatch(selected.as_deref(), &payload);
            let kind = step.get("kind").and_then(Value::as_str).unwrap_or("");
            match kind {
                "callback.enabled" => {
                    if !cx.has(HOOK_ENABLED) {
                        self.resume = Some(true);
                        continue;
                    }
                    self.last_hook = Some(HOOK_ENABLED);
                    return Step::Call(Call {
                        hook: HOOK_ENABLED,
                        args: Vec::new(),
                    });
                }
                "callback.log" => {
                    if !cx.has(HOOK_LOG) {
                        continue;
                    }
                    self.last_hook = Some(HOOK_LOG);
                    return Step::Call(Call {
                        hook: HOOK_LOG,
                        args: vec![step.get("message").cloned().unwrap_or(json!(""))],
                    });
                }
                "callback.setStatus" => {
                    if !cx.has(HOOK_STATUS) {
                        continue;
                    }
                    self.last_hook = Some(HOOK_STATUS);
                    return Step::Call(Call {
                        hook: HOOK_STATUS,
                        args: vec![step.get("message").cloned().unwrap_or(json!(""))],
                    });
                }
                "grind-ready" => {}
                "wait" | "supplies-needed" | "no-shop" => return Step::Wait,
                "yield" => return Step::Done(step),
                "done" | "dead" | "abandon" | "guardian-lost" | "aborted" => {
                    return Step::Done(step)
                }
                "combat" => {
                    return Step::Done(
                        json!({ "kind": "aborted", "reason": "clue-combat-driver" }),
                    );
                }
                "duel-travel" => {
                    let field = |key| i32_field(&step, key);
                    let (Some(x), Some(z), Some(level), Some(radius)) =
                        (field("x"), field("z"), field("level"), field("radius"))
                    else {
                        return Step::Done(json!({ "kind": "aborted", "reason": "clue-duel" }));
                    };
                    self.duel_travel = Some(script::economy::duel::travel::Travel::clue(
                        x, z, level, radius,
                    ));
                    if let Some(step) = self.drive_travel(cx) {
                        return step;
                    }
                }
                _ => {
                    if let Some(req) = verb_req(&step) {
                        cx.emit(req);
                        return Step::Wait;
                    }
                    return Step::Done(step);
                }
            }
        }
    }
}
