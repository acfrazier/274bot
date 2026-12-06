//! Special-attack arm/disarm, a [`crate::machine`] family. Rust owns the
//! packed bar identity, confirmation window, and target state. Bar and varp
//! facts are read from the isolate scene, never echoed from JS.

use crate::machine::{Begin, Cx, Family, Step};
use crate::scene::observed::{self, Scene};
use api::game_data::{SelectedGameData, SpecialControls};
use script::interact::InteractReq;
use serde_json::{json, Value};

/// The frozen fallback when a cache posts no confirm window.
const ARM_CONFIRM_TICKS: i32 = 2;

/// The armed varp row and the value that means armed, read from the
/// isolate scene. `None` is the frozen unposted `Special.armed()` throw.
fn armed_observation(scene: &Scene, armed_varp: i32, armed_value: i32) -> Option<bool> {
    let session = scene.since_login();
    let rows = session.varps()?;
    rows.iter()
        .find(|row| row.index == armed_varp)
        .map(|row| row.value == armed_value)
}

/// One special-bar transition: the button was clicked at begin, and each
/// step checks the selected armed varp.
pub(crate) struct Special {
    armed_varp: i32,
    armed_value: i32,
    target_armed: bool,
    ticks_left: i32,
}

impl Family for Special {
    const NAME: &'static str = "special";
    /// A newer transition supersedes the previous wait.
    const EXCLUSIVE: bool = true;
    type Args = Value;
    type Output = bool;
    fn begin(args: Value, cx: &mut Cx<'_>) -> Begin<Self> {
        Self::plan(args, cx).unwrap_or_else(|stop| stop)
    }

    fn step(&mut self, _cx: &mut Cx<'_>) -> Step<bool> {
        let armed =
            observed::with(|scene| armed_observation(scene, self.armed_varp, self.armed_value));
        // An unposted varp keeps the transition pending within its bound.
        if armed == Some(self.target_armed) {
            return Step::Done(true);
        }
        self.ticks_left -= 1;
        if self.ticks_left <= 0 {
            return Step::Done(false);
        }
        Step::Wait
    }
}

impl Special {
    /// Validates the request and the posted state, then starts the wait.
    fn plan(args: Value, cx: &mut Cx<'_>) -> Result<Begin<Self>, Begin<Self>> {
        let target_armed = target_armed(&args)?;
        let selected = crate::scene::selected_data::selected_data();
        let data = selected.as_deref().ok_or_else(|| {
            Begin::Refuse(crate::scene::selected_data::GAME_DATA_UNAVAILABLE.into())
        })?;
        let controls = SelectedGameData::special_controls(data)
            .ok_or_else(|| Begin::Refuse("missing special controls".into()))?;
        let armed = observed::with(|scene| {
            armed_observation(scene, controls.armed_varp, controls.armed_value)
        });
        // The frozen `Special.armed()` reads a posted varp: an unposted one
        // is a missing fact, not a false.
        let armed = armed.ok_or_else(|| Begin::Refuse("missing special attack varp".into()))?;
        if armed == target_armed {
            return Ok(Begin::Done(true));
        }
        let root = observed::with(|scene| scene.since_login().combat_tab_root());
        let bar = root.map_or(-1, |root| data.special_bar(root));
        if bar == -1 {
            return Ok(Begin::Done(false));
        }
        cx.emit(InteractReq::IfButton { component_id: bar });
        Ok(Begin::Run(Self {
            armed_varp: controls.armed_varp,
            armed_value: controls.armed_value,
            target_armed,
            ticks_left: if controls.arm_confirm_ticks > 0 {
                controls.arm_confirm_ticks
            } else {
                ARM_CONFIRM_TICKS
            },
        }))
    }
}

/// The requested end state: `op` absent arms, `op == "disarm"` disarms.
fn target_armed(args: &Value) -> Result<bool, Begin<Special>> {
    match args.get("op") {
        None => Ok(true),
        Some(op) if op.as_str() == Some("disarm") => Ok(false),
        _ => Err(Begin::Refuse("unknown special attack operation".into())),
    }
}

pub fn controls_json(data: Option<&SelectedGameData>) -> Value {
    match data.and_then(SelectedGameData::special_controls) {
        Some(controls) => json_controls(controls, true),
        None => json_controls(
            &SpecialControls {
                energy_varp: -1,
                armed_varp: -1,
                armed_value: 1,
                max_energy: 1000,
                arm_confirm_ticks: 2,
                bars: Vec::new(),
                weapons: Vec::new(),
            },
            false,
        ),
    }
}

fn json_controls(controls: &SpecialControls, available: bool) -> Value {
    json!({
        "available": available && controls.available(),
        "energy_varp": controls.energy_varp,
        "armed_varp": controls.armed_varp,
        "armed_value": controls.armed_value,
        "max_energy": controls.max_energy,
        "arm_confirm_ticks": controls.arm_confirm_ticks,
    })
}

fn cost_json(data: Option<&SelectedGameData>, weapon: &str) -> Value {
    match data.and_then(|selected| selected.special_cost(weapon)) {
        Some(cost) => json!(cost),
        None => Value::Null,
    }
}

/// The wielded weapon's spec bar, from the scene's posted side-tab root.
fn bar_json(data: Option<&SelectedGameData>) -> Value {
    json!(data
        .map(|selected| {
            selected.special_bar(observed::with(|scene| {
                scene.since_login().combat_tab_root().unwrap_or(-1)
            }))
        })
        .unwrap_or(-1))
}

pub fn dispatch(data: Option<&SelectedGameData>, input: &Value) -> Value {
    match input
        .get("op")
        .and_then(Value::as_str)
        .unwrap_or("controls")
    {
        "cost" => cost_json(
            data,
            input.get("weapon").and_then(Value::as_str).unwrap_or(""),
        ),
        "bar" => bar_json(data),
        _ => controls_json(data),
    }
}
