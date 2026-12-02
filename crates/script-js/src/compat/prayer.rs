//! Rust-owned prayer toggle and overlay sweep, a [`crate::machine`]
//! family. JavaScript starts `set`/`clear` with the caller name and the
//! classified `on`, and awaits one envelope; Rust owns the click, the
//! observed-varp wait, the overlay order and the deadline. The frozen
//! `points|max|full|known|available|active` queries stay one native call
//! each over the same selected rows.

use crate::machine::{self, Begin, Cx, Family, Step};
use crate::scene::observed::{self, Scene};
use api::game_data::SelectedGameData;
use api::prayer::{
    active, available, lookup, matches_on, max, on_is_truthy, points, OnArg, PrayerObservation,
    TOGGLE_MS,
};
use script::combat::prayer::{PrayerSweep, PrayerToggle, ToggleProgress};
use script::interact::InteractReq;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Prayer points/max and overlay varps from the isolate scene. A logout
/// forgets the session: only pages posted since login count, and a missing
/// overlay varp stays unobserved.
fn prayer_observation(scene: &Scene) -> PrayerObservation {
    let session = scene.since_login();
    let mut obs = PrayerObservation::empty();
    if let Some(row) = session.stats().and_then(|skills| skills.prayer) {
        obs.points = row.effective;
        obs.max = row.base;
    }
    for row in session.varps().into_iter().flatten() {
        obs.set_varp(row.index, row.value);
    }
    obs
}

/// The frozen `on` argument, already classified by the shim's coercion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum OnInput {
    Boolean {
        value: bool,
    },
    Other {
        truthy: bool,
    },
    #[default]
    Undefined,
}

impl OnInput {
    fn on_arg(self) -> OnArg {
        match self {
            Self::Boolean { value } => OnArg::Bool(value),
            Self::Other { truthy } => OnArg::Other { truthy },
            Self::Undefined => OnArg::Undefined,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Op {
    Set,
    Clear,
}

/// What a second start of this family does. The two declared surfaces
/// differ and Rust keeps both: v1 has no guard, so a newer set supersedes
/// the older row; v2 admits one operation and refuses the next `busy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Admit {
    #[default]
    Supersede,
    RefuseBusy,
}

#[derive(Deserialize)]
pub(crate) struct PrayerArgs {
    op: Op,
    #[serde(default)]
    name: String,
    #[serde(default)]
    on: OnInput,
    #[serde(default)]
    admit: Admit,
}

/// One settlement: the frozen `ok`/`reason` pair plus the value the
/// declared return carries when it has one.
#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct PrayerDone {
    ok: bool,
    reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<Value>,
}

impl PrayerDone {
    fn matched(reason: &'static str) -> Self {
        Self {
            ok: true,
            reason,
            value: Some(json!(true)),
        }
    }

    fn cleared(clicked: u32, timed_out: u32) -> Self {
        Self {
            ok: true,
            reason: "cleared",
            value: Some(json!({ "clicked": clicked, "timed_out": timed_out })),
        }
    }

    fn failed(reason: &'static str) -> Self {
        Self {
            ok: false,
            reason,
            value: None,
        }
    }
}

impl From<PrayerDone> for Value {
    fn from(done: PrayerDone) -> Self {
        serde_json::to_value(done).unwrap_or(Value::Null)
    }
}

/// `Prayer.set`: one toggle click out, then the observed varp.
pub(crate) struct Toggle(PrayerToggle);

impl Toggle {
    fn step(&self, obs: &PrayerObservation, cx: &mut Cx<'_>) -> Step<PrayerDone> {
        // A matching observation wins over the deadline: a slow page that
        // arrives late still settles the toggle.
        match self.0.progress(obs, cx.clock().bound_reached()) {
            ToggleProgress::Matched => Step::Done(PrayerDone::matched("toggled")),
            ToggleProgress::TimedOut => Step::Done(PrayerDone::failed("toggle-timeout")),
            ToggleProgress::Pending => Step::Wait,
        }
    }
}

/// `Prayer.clear`: click every active overlay in selected order.
pub(crate) struct Clear {
    sweep: PrayerSweep,
}

impl Clear {
    fn step(
        &mut self,
        data: Option<&SelectedGameData>,
        obs: &PrayerObservation,
        cx: &mut Cx<'_>,
    ) -> Step<PrayerDone> {
        let timed_out = if cx.clock().bound_reached() {
            self.sweep.pending_mask()
        } else {
            0
        };
        if self.sweep.observe(obs, timed_out) != 0 {
            // The one pending click settled or timed out; the next candidate
            // gets a fresh capacity-one wait window.
            cx.clock().deadline = None;
        }
        if self.sweep.pending_mask() != 0 {
            return Step::Wait;
        }
        if let Some(click) = data.and_then(|data| self.sweep.candidates(data, obs).next()) {
            cx.emit(InteractReq::IfButton {
                component_id: click.button_com(),
            });
            cx.clock().arm(TOGGLE_MS);
            // Admission changes the sweep and must also run in release.
            let accepted = self.sweep.accepted(click);
            debug_assert!(accepted, "clear candidate came from this sweep");
            Step::Wait
        } else {
            let report = self.sweep.report();
            Step::Done(PrayerDone::cleared(report.clicked, report.timed_out))
        }
    }
}

/// One `set` or `clear`; the row is the whole operation's state.
pub(crate) enum Prayer {
    Toggle(Toggle),
    Clear(Clear),
}

impl Family for Prayer {
    const NAME: &'static str = "prayer";
    /// One row per isolate: a newer start ends the older one. `admit`
    /// decides what a start while this row runs does: `refuse-busy` (the
    /// v2 surface) refuses before anything is emitted; `supersede` (v1,
    /// which has no guard) lets the newer start end the older row.
    const EXCLUSIVE: bool = true;
    type Args = PrayerArgs;
    type Output = PrayerDone;

    fn begin(args: PrayerArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        if args.admit == Admit::RefuseBusy && machine::live(Self::NAME) {
            return Begin::Refuse("busy".into());
        }
        let data = crate::scene::selected_data::selected_data();
        let obs = observed::with(prayer_observation);
        match args.op {
            Op::Set => begin_set(data.as_deref(), &args, &obs, cx),
            Op::Clear => begin_clear(data.as_deref(), &obs, cx),
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<PrayerDone> {
        let data = crate::scene::selected_data::selected_data();
        let obs = observed::with(prayer_observation);
        match self {
            Self::Toggle(toggle) => toggle.step(&obs, cx),
            Self::Clear(clear) => clear.step(data.as_deref(), &obs, cx),
        }
    }
}

fn begin_set(
    data: Option<&SelectedGameData>,
    args: &PrayerArgs,
    obs: &PrayerObservation,
    cx: &mut Cx<'_>,
) -> Begin<Prayer> {
    let Some(data) = data else {
        return Begin::Done(PrayerDone::failed(
            crate::scene::selected_data::GAME_DATA_UNAVAILABLE,
        ));
    };
    let Some(row) = lookup(data, &args.name) else {
        return Begin::Done(PrayerDone::failed("unknown-prayer"));
    };
    let want = args.on.on_arg();
    if matches_on(active(data, &args.name, obs), want) {
        return Begin::Done(PrayerDone::matched("matched"));
    }
    if on_is_truthy(want) && !available(data, &args.name, obs) {
        return Begin::Done(PrayerDone::failed("unavailable"));
    }
    cx.clock().arm(TOGGLE_MS);
    cx.emit(InteractReq::IfButton {
        component_id: row.button_com,
    });
    Begin::Run(Prayer::Toggle(Toggle(PrayerToggle::new(row.varp, want))))
}

fn begin_clear(
    data: Option<&SelectedGameData>,
    obs: &PrayerObservation,
    cx: &mut Cx<'_>,
) -> Begin<Prayer> {
    let mut clear = Clear {
        sweep: PrayerSweep::new(),
    };
    match clear.step(data, obs, cx) {
        Step::Wait => Begin::Run(Prayer::Clear(clear)),
        Step::Done(done) => Begin::Done(done),
        Step::Call(_) | Step::Fail(_) => unreachable!("prayer clear has no callbacks"),
    }
}

fn helper_ok(value: Value) -> Value {
    json!({ "ok": true, "value": value })
}

fn query(data: Option<&SelectedGameData>, obs: &PrayerObservation, input: &Value) -> Value {
    match input.get("op").and_then(Value::as_str).unwrap_or("") {
        "points" => helper_ok(json!(points(obs))),
        "max" => helper_ok(json!(max(obs))),
        "full" => helper_ok(json!(api::prayer::full(obs))),
        "known" => {
            let name = input.get("name").and_then(Value::as_str).unwrap_or("");
            helper_ok(json!(
                data.is_some_and(|data| api::prayer::known(data, name))
            ))
        }
        "available" => {
            let name = input.get("name").and_then(Value::as_str).unwrap_or("");
            helper_ok(json!(data.is_some_and(|data| available(data, name, obs))))
        }
        "active" => {
            let name = input.get("name").and_then(Value::as_str).unwrap_or("");
            helper_ok(json!(data.is_some_and(|data| active(data, name, obs))))
        }
        _ => json!({ "ok": false, "error": "unknown-op" }),
    }
}

pub fn dispatch(data: Option<&SelectedGameData>, input: &Value) -> Value {
    let obs = observed::with(prayer_observation);
    match input.get("op").and_then(Value::as_str).unwrap_or("") {
        "points" | "max" | "full" | "known" | "available" | "active" => query(data, &obs, input),
        _ => json!({ "ok": false, "error": "unknown-op" }),
    }
}
