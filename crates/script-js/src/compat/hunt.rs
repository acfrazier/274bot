//! The hunt families (fence F09) on the step-machine host: the thin rows.
//!
//! The gameplay policy — the fight, hold, retreat, walk-spot, lair, leave,
//! key, cell and bank steppers, the catalog helpers and the hook table —
//! lives in [`script::hunt`], surface-neutral. This module runs those
//! steppers as [`crate::machine`] families: it decodes the start arguments,
//! reads the script's getters and the site's own `inArea` predicate through
//! [`Cx::ask`], maps each stepper effect onto the row's own step (emitting
//! the game ops and walks itself, calling the script's async hooks —
//! `eatOnce`, `armSpecial`, `sustain`, a bank run's own `leave` — through
//! [`Step::Call`], waiting out delays in ticks), and runs a nested hunt
//! (leave, key), teleport or bank open as a child in the same row.
//! [`hunt_host`] lends the isolate scene, the selected content and the
//! walk-wait table to the steppers through [`script::hunt`]'s lens.
//! JavaScript starts a family and awaits one completion.
//!
//! - **Sessions** (`hunt-fight`, `hunt-hold`, `hunt-retreat`,
//!   `hunt-walkspot`, `hunt-enter`): the Task classes. The site crosses
//!   once, at [`script::hunt::begin_session`], and the class keeps the
//!   token; `validate` is a synchronous helper and each `execute` is one
//!   machine run on the token. After ResetSession the token's policy state
//!   starts fresh on its next use (no JS re-bind); a run the stepper
//!   aborts leaves a fresh token behind the same way.
//! - **Runs** (`hunt-leave`, `hunt-key`, `hunt-cell`, `hunt-bank`): one
//!   token per run, ended with it.
//!
//! Every hunt family holds the same [`HOOKS`], so a child calls the
//! script by the parent's hook indices.

#[path = "hunt/acquire.rs"]
mod acquire;
#[path = "hunt/teleport_out.rs"]
mod teleport_out;
#[path = "hunt/wait.rs"]
mod wait;

pub(crate) use acquire::Acquire;
pub(crate) use teleport_out::TeleportOut;
pub(crate) use wait::WaitFed;

use crate::machine::{AbortReason, Begin, Call, Cx, Ended, Family, Reply, Step, Thrown};
use crate::scene::observed;
use script::hunt::{self as hunt_core, Ended as HuntEnded, Host, Kind, Tile, HOOKS};
use script::interact::InteractReq;
use serde::Deserialize;
use serde_json::{json, Value};

use hunt_core::{hook, truthy};

/// Start arguments: a session's token, or a run's site (and bank opts).
#[derive(Deserialize)]
pub(crate) struct HuntArgs {
    #[serde(default)]
    token: Option<u64>,
    #[serde(default)]
    site: Option<Value>,
}

/// What a [`Step::Call`] this row made is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Waiting {
    Nothing,
    /// `eatOnce()`: the stepper reads `{ eatOk }`.
    Eat,
    /// `armSpecial()` / `sustain()`: awaited, the value unused.
    Plain,
    /// A bank run's own `leave()`: `{ left }`.
    Leave,
}

/// A nested machine the row runs before its stepper resumes.
enum Child {
    Leave(Box<Hunt<hunt_core::leave::Leave>>),
    Key(Box<Hunt<hunt_core::key::Key>>),
    Bank(Box<Hunt<hunt_core::bank::Bank>>),
    Cell(Box<Hunt<hunt_core::cell::Cell>>),
    Teleport(crate::compat::teleport::Teleport),
    BankOpen(crate::machine::NativeBankChild),
}

/// One hunt row.
pub(crate) struct Hunt<K: Kind> {
    token: u64,
    proj: Option<K::Proj>,
    /// The run's site, for a child hunt to parse.
    site: Value,
    reply: Option<Value>,
    /// Ticks still to wait before the next effect.
    sleep: u32,
    waiting: Waiting,
    child: Option<Child>,
    ended: bool,
}

/// The isolate step as the stepper core's [`Host`]: the machine row's
/// synchronous callback path, with the row's own end marker.
struct CxHost<'c, 'a>(&'c mut Cx<'a>);

impl Host for CxHost<'_, '_> {
    fn has(&mut self, hook: usize) -> bool {
        self.0.has(hook)
    }

    fn ask(&mut self, hook: usize, args: &[Value]) -> Result<Value, HuntEnded> {
        self.0.ask(hook, args).map_err(|_| HuntEnded)
    }
}

impl<K: Kind> Family for Hunt<K> {
    const NAME: &'static str = K::NAME;
    const CALLBACKS: &'static [&'static str] = HOOKS;
    /// The first effects join the caller's tick, as the awaited JS loop's did.
    const KICK_ON_START: bool = true;
    const WALKING_OPERATION: bool = K::WORLD_WALK;
    type Args = HuntArgs;
    type Output = Value;

    fn begin(args: HuntArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        if K::SESSION {
            let Some(token) = args.token else {
                return Begin::Refuse("missing token".into());
            };
            let Some(proj) = hunt_core::take_site::<K>(token) else {
                return Begin::Refuse("unknown token".into());
            };
            K::ensure(token);
            return Begin::Run(Self::new(token, proj, Value::Null));
        }
        let Some(site) = args.site.filter(Value::is_object) else {
            return Begin::Refuse("missing site".into());
        };
        Begin::Run(Self::run(site))
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        match self.drive(cx) {
            Ok(step) => step,
            // The host ends the row; the stepper's state goes with it.
            Err(Ended) => {
                self.abort(AbortReason::Terminated);
                Step::Wait
            }
        }
    }

    fn abort(&mut self, why: AbortReason) {
        if let Some(child) = self.child.as_mut() {
            match child {
                Child::Leave(hunt) => hunt.abort(why),
                Child::Key(hunt) => hunt.abort(why),
                Child::Bank(hunt) => hunt.abort(why),
                Child::Cell(hunt) => hunt.abort(why),
                Child::Teleport(_) | Child::BankOpen(_) => {}
            }
        }
        self.finish();
    }
}

impl<K: Kind> Hunt<K> {
    fn new(token: u64, proj: K::Proj, site: Value) -> Self {
        Self {
            token,
            proj: Some(proj),
            site,
            reply: None,
            sleep: 0,
            waiting: Waiting::Nothing,
            child: None,
            ended: false,
        }
    }

    /// A one-token run over `site`.
    fn run(site: Value) -> Self {
        let proj = K::parse(&site);
        Self::new(K::mint(), proj, site)
    }

    /// End the token (a run) or hand the site back (a session), once.
    fn finish(&mut self) {
        if std::mem::replace(&mut self.ended, true) {
            return;
        }
        if K::SESSION {
            if let Some(proj) = self.proj.take() {
                hunt_core::put_site::<K>(self.token, proj);
            }
        } else {
            K::end(self.token);
        }
    }

    fn done(&mut self, value: Option<bool>) -> Step<Value> {
        self.finish();
        Step::Done(if K::BOOLEAN {
            Value::Bool(value.unwrap_or(false))
        } else {
            Value::Null
        })
    }

    fn fail(&mut self, thrown: Thrown) -> Step<Value> {
        self.finish();
        Step::Fail(thrown)
    }

    fn drive(&mut self, cx: &mut Cx<'_>) -> Result<Step<Value>, Ended> {
        if let Some(step) = self.preempt(cx)? {
            return Ok(step);
        }
        if let Some(step) = self.take_reply(cx) {
            return Ok(step);
        }
        if self.sleep > 0 {
            self.sleep -= 1;
            return Ok(Step::Wait);
        }
        for _ in 0..hunt_core::EFFECTS_PER_STEP {
            if let Some(step) = self.run_effect(cx)? {
                return Ok(step);
            }
        }
        Ok(Step::Wait)
    }

    /// The world-walk interrupt, then the running child; `Some` ends the step.
    fn preempt(&mut self, cx: &mut Cx<'_>) -> Result<Option<Step<Value>>, Ended> {
        if K::WORLD_WALK && cx.user_move_intent_interrupted() {
            if K::SESSION {
                K::renew(self.token);
            }
            self.abort(AbortReason::Terminated);
            return Ok(Some(self.done(Some(false))));
        }
        self.step_child(cx)
    }

    /// Consumes the reply to the last hook; a thrown reply fails the step.
    fn take_reply(&mut self, cx: &mut Cx<'_>) -> Option<Step<Value>> {
        match std::mem::replace(&mut self.waiting, Waiting::Nothing) {
            Waiting::Nothing => None,
            waiting => match cx.reply() {
                Some(Reply::Threw(thrown)) => Some(self.fail(thrown)),
                Some(Reply::Value(value)) => {
                    match waiting {
                        Waiting::Eat => self.reply = Some(json!({ "eatOk": truthy(&value) })),
                        Waiting::Leave => {
                            self.reply = Some(json!({ "left": value == Value::Bool(true) }));
                        }
                        Waiting::Plain | Waiting::Nothing => {}
                    }
                    None
                }
                None => None,
            },
        }
    }

    /// Runs one effect of the stepper; `Some` ends this step.
    fn run_effect(&mut self, cx: &mut Cx<'_>) -> Result<Option<Step<Value>>, Ended> {
        if let Some(step) = self.step_child(cx)? {
            return Ok(Some(step));
        }
        let proj = self.proj.as_mut().expect("a live hunt row holds its site");
        hunt_core::prepare::<K>(proj, &mut CxHost(cx)).map_err(|_| Ended)?;
        if K::WORLD_WALK {
            K::set_user_move_intent_baseline(self.token, cx.user_move_intent_baseline());
        }
        let effect = K::next(self.token, proj, self.reply.take().as_ref());
        self.apply(&effect, cx)
    }

    /// Step the running child; `Some` when this step is its.
    fn step_child(&mut self, cx: &mut Cx<'_>) -> Result<Option<Step<Value>>, Ended> {
        let Some(child) = self.child.as_mut() else {
            return Ok(None);
        };
        let (step, key) = match child {
            Child::Leave(hunt) => (hunt.drive(cx)?, "left"),
            Child::Key(hunt) => (hunt.drive(cx)?, "held"),
            Child::Bank(hunt) => (hunt.drive(cx)?, "banked"),
            Child::Cell(hunt) => (hunt.drive(cx)?, "celled"),
            Child::Teleport(teleport) => (map_bool(teleport.step(cx)), "teleported"),
            Child::BankOpen(open) => (open.step(cx), "opened"),
        };
        match step {
            Step::Done(value) => {
                self.child = None;
                self.reply = Some(json!({ key: value == Value::Bool(true) }));
                Ok(None)
            }
            Step::Fail(thrown) => {
                self.child = None;
                Ok(Some(self.fail(thrown)))
            }
            step => Ok(Some(step)),
        }
    }

    /// Carry out one effect; `Some` ends this step.
    fn apply(&mut self, effect: &Value, cx: &mut Cx<'_>) -> Result<Option<Step<Value>>, Ended> {
        notes(effect, cx)?;
        let kind = effect.get("kind").and_then(Value::as_str).unwrap_or("");
        match kind {
            "log" | "vlog" | "status" | "set-safespot" | "set-target" | "count-burial"
            | "count-bank-trip" | "park" | "pick-weapon" => {
                notify_effect(cx, kind, effect)?;
                Ok(None)
            }
            _ => Ok(self.apply_kind(kind, effect, cx)),
        }
    }

    /// The effects that end the step or act on the row; `None` goes on.
    fn apply_kind(&mut self, kind: &str, effect: &Value, cx: &mut Cx<'_>) -> Option<Step<Value>> {
        match kind {
            "yield" | "aborted" | "failed" | "wait" | "delay-ticks" => {
                Some(self.flow(kind, effect))
            }
            // Frozen `await host.eatOnce()`: a host without it throws.
            "eat" => Some(self.call(hook::EAT_ONCE, Waiting::Eat)),
            "arm-special" if cx.has(hook::ARM_SPECIAL) => {
                Some(self.call(hook::ARM_SPECIAL, Waiting::Plain))
            }
            "sustain" if cx.has(hook::SUSTAIN) => Some(self.call(hook::SUSTAIN, Waiting::Plain)),
            "arm-special" | "sustain" => None,
            // A bank run's own `opts.leave`, else the leave family.
            "leave" if cx.has(hook::LEAVE) => Some(self.call(hook::LEAVE, Waiting::Leave)),
            "bury" | "walk-to" | "walk" | "walk-near" | "continue" | "if-button" | "answer"
            | "close-modal" => {
                self.act(kind, effect, cx);
                None
            }
            "teleport" | "bank-open" | "leave" | "key" => self.child_effect(kind, effect, cx),
            _ => self.game_effect(kind, effect, cx),
        }
    }

    /// The effects that end the step or settle a row's own state.
    fn flow(&mut self, kind: &str, effect: &Value) -> Step<Value> {
        match kind {
            "yield" => {
                let value = effect.get("value").and_then(Value::as_bool) == Some(true);
                self.done(Some(value))
            }
            "aborted" | "failed" => {
                // The stepper will not run this token again: a session
                // continues on a fresh one, as the old JS re-bind did.
                if K::SESSION {
                    K::renew(self.token);
                }
                if kind == "failed" {
                    return self.fail(Thrown::new(string(effect, "reason")));
                }
                self.done(None)
            }
            "delay-ticks" => {
                let n = effect.get("n").and_then(Value::as_u64).unwrap_or(1).max(1);
                self.sleep = u32::try_from(n - 1).unwrap_or(u32::MAX);
                Step::Wait
            }
            _ => Step::Wait,
        }
    }

    /// The one-effect actions: a host call, a walk or a dialog answer.
    fn act(&mut self, kind: &str, effect: &Value, cx: &mut Cx<'_>) {
        match kind {
            "bury" => {
                cx.emit(InteractReq::Held {
                    name: string(effect, "name"),
                    action: "Bury".into(),
                    slot: None,
                    target_item_id: None,
                });
                self.reply = Some(json!({ "buried": true }));
            }
            "walk-to" => {
                cx.emit(InteractReq::WalkTo {
                    x: int(effect, "x"),
                    z: int(effect, "z"),
                    level: int(effect, "level"),
                });
                if K::WALK_TO_ACK {
                    self.reply = Some(json!({ "queued": true }));
                }
            }
            "walk" | "walk-near" => {
                let radius = if kind == "walk" {
                    0
                } else {
                    int(effect, "radius")
                };
                self.walk(effect, kind == "walk", radius, cx);
            }
            "continue" => cx.emit(InteractReq::ContinueDialog { component_id: None }),
            "if-button" => {
                cx.emit(InteractReq::IfButton {
                    component_id: int(effect, "component_id"),
                });
                self.reply = Some(json!({ "queued": true }));
            }
            "answer" => cx.emit(InteractReq::Answer {
                option: int(effect, "option"),
            }),
            "close-modal" => cx.emit(InteractReq::CloseModal),
            _ => {}
        }
    }

    /// The effects that start a child row; `Some` when the step waits on it.
    fn child_effect(&mut self, kind: &str, effect: &Value, cx: &mut Cx<'_>) -> Option<Step<Value>> {
        match kind {
            "teleport" => {
                let name = string(effect, "name");
                let args = serde_json::from_value(json!({ "name": name }))
                    .expect("teleport arguments are a name");
                match <crate::compat::teleport::Teleport as Family>::begin(args, cx) {
                    Begin::Run(teleport) => {
                        self.child = Some(Child::Teleport(teleport));
                        Some(Step::Wait)
                    }
                    Begin::Done(ok) => {
                        self.reply = Some(json!({ "teleported": ok }));
                        None
                    }
                    Begin::Refuse(_) => {
                        self.reply = Some(json!({ "teleported": false }));
                        None
                    }
                }
            }
            "bank-open" => {
                let args = script::bank::request::BankSeatArgs::new(
                    script::bank::request::BankSeatOperation::OpenBooth,
                );
                match crate::machine::NativeBankChild::start(args, &[], cx) {
                    Ok(open) => {
                        self.child = Some(Child::BankOpen(open));
                        Some(Step::Wait)
                    }
                    Err(_) => {
                        self.reply = Some(json!({ "opened": false }));
                        None
                    }
                }
            }
            "leave" => {
                self.child = Some(Child::Leave(Box::new(
                    Hunt::<hunt_core::leave::Leave>::run(self.site.clone()),
                )));
                None
            }
            "key" => {
                self.child = Some(Child::Key(Box::new(Hunt::<hunt_core::key::Key>::run(
                    self.site.clone(),
                ))));
                None
            }
            _ => None,
        }
    }

    /// A game operation the steppers acknowledge; an unknown kind fails.
    fn game_effect(&mut self, kind: &str, effect: &Value, cx: &mut Cx<'_>) -> Option<Step<Value>> {
        match game_op(kind, effect) {
            Some(op) => {
                cx.emit(op);
                self.reply = Some(json!({ "queued": true }));
                None
            }
            None => Some(self.fail(Thrown::not_implemented(format!(
                "not impl: hunt effect {kind:?}"
            )))),
        }
    }

    fn call(&mut self, hook: usize, waiting: Waiting) -> Step<Value> {
        self.waiting = waiting;
        Step::Call(Call {
            hook,
            args: Vec::new(),
        })
    }

    /// A world walk the walk wait tracks; the stepper reads its token.
    fn walk(&mut self, effect: &Value, exact: bool, radius: i32, cx: &mut Cx<'_>) {
        let (x, z, level) = (int(effect, "x"), int(effect, "z"), int(effect, "level"));
        let token = crate::scene::walk_wait::dispatch(&json!({
            "op": "begin",
            "x": x,
            "z": z,
            "level": level,
            "radius": radius,
            "allow_teleports": false,
            "intent_baseline": cx.user_move_intent_baseline(),
        }))
        .as_u64()
        .unwrap_or(0);
        let world = K::WORLD_WALK;
        cx.emit(if exact {
            InteractReq::Walk {
                x,
                z,
                level,
                allow_teleports: false,
                allow_wilderness: world,
                allow_bank_fetch: world,
                request_id: token,
                track_door_crossing: false,
                avoid: Vec::new(),
                cross: Vec::new(),
                allow_prereq_dialogue: None,
                allow_quest_start: None,
            }
        } else {
            InteractReq::WalkNear {
                x,
                z,
                level,
                radius,
                compat_tile_intent: false,
                allow_teleports: false,
                allow_wilderness: world,
                allow_bank_fetch: world,
                request_id: token,
                track_door_crossing: false,
                avoid: Vec::new(),
                cross: Vec::new(),
                allow_prereq_dialogue: None,
                allow_quest_start: None,
            }
        });
        self.reply = Some(json!({ "queued": true, "walkToken": token }));
    }
}

/// Exercise the real Hunt effect consumer through the real isolate callback
/// side. The fixture supplies only a stepper-produced effect; it does not
/// reproduce notification mapping or ordering.
#[cfg(test)]
pub(crate) fn characterize_effect(
    effect: &Value,
    cx: &mut Cx<'_>,
) -> Result<Option<Step<Value>>, Ended> {
    let mut row = Hunt::<hunt_core::leave::Leave>::run(json!({}));
    let result = row.apply(effect, cx);
    row.finish();
    result
}

fn map_bool(step: Step<bool>) -> Step<Value> {
    match step {
        Step::Wait => Step::Wait,
        Step::Call(call) => Step::Call(call),
        Step::Done(ok) => Step::Done(Value::Bool(ok)),
        Step::Fail(thrown) => Step::Fail(thrown),
    }
}

/// A synchronous notification; skipped when the script has no such hook
/// (the frozen `host.log?.(m)`).
fn notify(cx: &mut Cx<'_>, hook: usize, args: &[Value]) -> Result<(), Ended> {
    if cx.has(hook) {
        cx.ask(hook, args)?;
    }
    Ok(())
}

/// The notify effects: each one posts its hook with the effect's own field.
fn notify_effect(cx: &mut Cx<'_>, kind: &str, effect: &Value) -> Result<(), Ended> {
    match kind {
        "log" => notify(cx, hook::LOG, &[message(effect)]),
        "vlog" => notify(cx, hook::VLOG, &[message(effect)]),
        "status" => notify(cx, hook::SET_STATUS, &[message(effect)]),
        "set-safespot" => notify(cx, hook::SET_SAFESPOT, &[field(effect, "index")]),
        "set-target" => notify(cx, hook::SET_TARGET, &[field(effect, "index")]),
        "count-burial" => notify(cx, hook::COUNT_BURIAL, &[]),
        "count-bank-trip" => notify(cx, hook::COUNT_BANK_TRIP, &[]),
        "park" => notify(cx, hook::PARK_FOR, &[field(effect, "reason")]),
        _ => {
            let names = effect.get("names").cloned().unwrap_or_else(|| json!([]));
            notify(cx, hook::PICK_WEAPON, &[names])
        }
    }
}

/// The host calls a stepper queued ahead of `effect` (status and log
/// lines, `countKill`), in order.
fn notes(effect: &Value, cx: &mut Cx<'_>) -> Result<(), Ended> {
    let Some(notes) = effect.get("notes").and_then(Value::as_array) else {
        return Ok(());
    };
    for note in notes {
        match note.get("kind").and_then(Value::as_str) {
            Some("count-kill") => notify(cx, hook::COUNT_KILL, &[])?,
            Some("status") => notify(cx, hook::SET_STATUS, &[message(note)])?,
            Some("vlog") => notify(cx, hook::VLOG, &[message(note)])?,
            _ => notify(cx, hook::LOG, &[message(note)])?,
        }
    }
    Ok(())
}

fn field(effect: &Value, key: &str) -> Value {
    effect.get(key).cloned().unwrap_or(Value::Null)
}

fn message(effect: &Value) -> Value {
    field(effect, "message")
}

fn string(effect: &Value, key: &str) -> String {
    effect
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn int(effect: &Value, key: &str) -> i32 {
    effect
        .get(key)
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(0)
}

fn opt_int(effect: &Value, key: &str) -> Option<i32> {
    effect
        .get(key)
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
}

/// The one-op effects the steppers acknowledge `{ queued: true }`.
fn game_op(kind: &str, effect: &Value) -> Option<InteractReq> {
    world_op(kind, effect).or_else(|| item_op(kind, effect))
}

/// The effects that act on a scene object, an NPC or a map tile.
fn world_op(kind: &str, effect: &Value) -> Option<InteractReq> {
    Some(match kind {
        "npc" => InteractReq::Npc {
            name: string(effect, "name"),
            action: string(effect, "action"),
            index: opt_int(effect, "index"),
        },
        "loc" => InteractReq::Loc {
            x: int(effect, "x"),
            z: int(effect, "z"),
            level: int(effect, "level"),
            action: string(effect, "action"),
            id: opt_int(effect, "id"),
        },
        "use-on" => InteractReq::UseOn {
            name: string(effect, "name"),
            kind: "loc".into(),
            target_name: None,
            x: int(effect, "x"),
            z: int(effect, "z"),
            level: int(effect, "level"),
            index: None,
            source_item_id: opt_int(effect, "id"),
            source_item_slot: opt_int(effect, "slot"),
            target_item_id: None,
            target_item_slot: None,
        },
        "obj" => InteractReq::Obj {
            x: int(effect, "x"),
            z: int(effect, "z"),
            level: int(effect, "level"),
            id: opt_int(effect, "id"),
            name: effect
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string),
            action: string(effect, "action"),
        },
        _ => return None,
    })
}

/// The effects that act on the bank, the backpack or equipment.
fn item_op(kind: &str, effect: &Value) -> Option<InteractReq> {
    Some(match kind {
        "deposit" => InteractReq::Deposit {
            name: string(effect, "name"),
            id: opt_int(effect, "id"),
        },
        "withdraw" => InteractReq::Withdraw {
            name: string(effect, "name"),
            action: string(effect, "action"),
        },
        "withdraw-x" => InteractReq::WithdrawX {
            name: string(effect, "name"),
            count: int(effect, "count"),
            bank_item_id: int(effect, "bank_item_id"),
            lands_as_id: int(effect, "lands_as_id"),
            action: string(effect, "action"),
            bank_generation: effect
                .get("bank_generation")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        },
        "wear" => InteractReq::Wear {
            name: string(effect, "name"),
            id: None,
            slot: None,
        },
        "held" => InteractReq::Held {
            name: string(effect, "name"),
            action: string(effect, "action"),
            slot: None,
            target_item_id: None,
        },
        "close" => InteractReq::Close,
        _ => return None,
    })
}
