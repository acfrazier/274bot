//! Selected-world autocast arm, a [`crate::machine`] family. Rust owns the
//! chosen controls, the four-press order, the varp waits, the deadlines and
//! the log line for every way the arm can end; JavaScript starts one arm
//! with the caller's spell name and maps the settled outcome to the frozen
//! boolean (or the frozen `not impl` throw).

use crate::machine::{Begin, Cx, Family, Step};
use crate::scene::observed;
use api::game_data::{AutocastControls, SelectedGameData};
use script::combat::arm::{Arm, ArmFailure, ArmObservation, ArmStep};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Deserialize)]
pub(crate) struct ArmArgs {
    spell: String,
}

/// Every way a frozen `Autocast.arm` ends, and the log line it carries.
/// The reason text is Rust's; the shim only prints what it is handed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    Armed,
    UnknownSpell,
    MissingControls,
    MissingGameData,
    MissingFacts,
    StaffMissing,
    OpenTab,
    Chooser,
    Select,
    Toggle,
    Aborted,
}

impl Reason {
    /// The frozen log line, or `None` where the frozen table logs nothing.
    fn log(self, spell: &str) -> Option<String> {
        match self {
            Self::Armed => Some(format!("autocast armed: {spell}")),
            Self::UnknownSpell => Some(format!(
                "'{spell}' is not an autocastable spell — see SPELL_DB (Wind Strike … Fire Wave)"
            )),
            Self::MissingGameData => {
                Some(crate::scene::selected_data::GAME_DATA_UNAVAILABLE.into())
            }
            Self::MissingControls => Some(format!(
                "not impl: Autocast.arm needs posted coms for '{spell}'"
            )),
            Self::StaffMissing => {
                Some("combat tab is not the staff layout — is a staff wielded?".into())
            }
            Self::OpenTab => Some("could not open the combat tab".into()),
            Self::Chooser => Some("spell chooser did not open".into()),
            Self::Select => Some(format!(
                "choosing '{spell}' did not take — magic level too low?"
            )),
            Self::Toggle => Some("autocast toggle did not arm".into()),
            Self::MissingFacts | Self::Aborted => None,
        }
    }

    /// Whether this reason is the frozen `not impl` throw. The shim's
    /// `notImpl('Autocast.arm')` text carries the name once.
    fn not_impl(self) -> bool {
        self == Self::MissingControls
    }
}

/// What the shim turns into the declared boolean, the log line and the
/// frozen `not impl` throw.
#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct ArmOutcome {
    ok: bool,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    not_impl: bool,
}

impl ArmOutcome {
    fn of(reason: Reason, spell: &str) -> Self {
        Self {
            ok: reason == Reason::Armed,
            message: reason.log(spell).unwrap_or_default(),
            reason: (reason == Reason::MissingGameData)
                .then(|| crate::scene::selected_data::GAME_DATA_UNAVAILABLE.to_string()),
            not_impl: reason.not_impl(),
        }
    }

    fn from_arm(result: Result<(), ArmFailure>, spell: &str) -> Self {
        let reason = match result {
            Ok(()) => Reason::Armed,
            Err(ArmFailure::Aborted) => Reason::Aborted,
            Err(ArmFailure::StaffMissing) => Reason::StaffMissing,
            Err(ArmFailure::TabTimeout) => Reason::OpenTab,
            Err(ArmFailure::ChooserTimeout) => Reason::Chooser,
            Err(ArmFailure::SelectTimeout) => Reason::Select,
            Err(ArmFailure::ToggleTimeout) => Reason::Toggle,
        };
        Self::of(reason, spell)
    }
}

impl From<ArmOutcome> for Value {
    fn from(outcome: ArmOutcome) -> Self {
        serde_json::to_value(outcome).unwrap_or(Value::Null)
    }
}

/// One isolate family arm keeps the caller's spell name for the frozen log.
pub(crate) struct Autocast {
    spell: String,
    arm: Arm,
}

impl Family for Autocast {
    const NAME: &'static str = "autocast";
    /// One arm at a time: a newer start ends the older row `superseded`
    /// and its await settles false. The frozen surface has no guard.
    const EXCLUSIVE: bool = true;
    type Args = ArmArgs;
    type Output = ArmOutcome;

    fn begin(args: ArmArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        let data = crate::scene::selected_data::selected_data();
        if data.is_none() {
            return Begin::Done(ArmOutcome::of(Reason::MissingGameData, &args.spell));
        }
        let Some(controls) = data
            .as_deref()
            .and_then(SelectedGameData::autocast_controls)
        else {
            return Begin::Done(ArmOutcome::of(Reason::MissingControls, &args.spell));
        };
        let spell_com = data
            .as_deref()
            .map_or(-1, |data| data.spell_button_com(&args.spell));
        if spell_com < 0 {
            return Begin::Done(ArmOutcome::of(Reason::UnknownSpell, &args.spell));
        }
        let obs = observed::with(|scene| from_scene(scene, controls.magic_varp));
        if !obs.ingame() {
            return Begin::Done(ArmOutcome::of(Reason::MissingFacts, &args.spell));
        }

        let mut arm = Self {
            spell: args.spell,
            arm: Arm::new(spell_com),
        };
        match arm.arm.poll(obs, controls, false) {
            ArmStep::Emit(request, wait_ms) => {
                cx.clock().arm(wait_ms);
                cx.emit(request);
                arm.arm.emitted();
                Begin::Run(arm)
            }
            ArmStep::Wait => Begin::Run(arm),
            ArmStep::Done(result) => Begin::Done(ArmOutcome::from_arm(result, &arm.spell)),
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<ArmOutcome> {
        let data = crate::scene::selected_data::selected_data();
        if data.is_none() {
            return Step::Done(ArmOutcome::of(Reason::MissingGameData, &self.spell));
        }
        let Some(controls) = data
            .as_deref()
            .and_then(SelectedGameData::autocast_controls)
        else {
            return Step::Done(ArmOutcome::of(Reason::MissingControls, &self.spell));
        };
        let obs = observed::with(|scene| from_scene(scene, controls.magic_varp));
        match self.arm.poll(obs, controls, cx.clock().bound_reached()) {
            ArmStep::Emit(request, wait_ms) => {
                cx.clock().arm(wait_ms);
                cx.emit(request);
                self.arm.emitted();
                Step::Wait
            }
            ArmStep::Wait => Step::Wait,
            ArmStep::Done(result) => Step::Done(ArmOutcome::from_arm(result, &self.spell)),
        }
    }
}

pub fn controls_json(data: Option<&SelectedGameData>) -> Value {
    match data.and_then(SelectedGameData::autocast_controls) {
        Some(controls) => json_controls(controls, true),
        None => json_controls(
            &AutocastControls {
                staff_tab_root: -1,
                spell_text_component: -1,
                spell_panel_root: -1,
                choose_com: -1,
                toggle_com: -1,
                spell_grid_base: -1,
                magic_varp: -1,
                selected_value: 2,
                armed_value: 3,
            },
            false,
        ),
    }
}

fn json_controls(controls: &AutocastControls, available: bool) -> Value {
    json!({
        "available": available && controls.available(),
        "staff_tab_root": controls.staff_tab_root,
        "spell_text_component": controls.spell_text_component,
        "spell_panel_root": controls.spell_panel_root,
        "choose_com": controls.choose_com,
        "toggle_com": controls.toggle_com,
        "spell_grid_base": controls.spell_grid_base,
        "magic_varp": controls.magic_varp,
        "selected_value": controls.selected_value,
        "armed_value": controls.armed_value,
    })
}

pub fn observe(data: Option<&SelectedGameData>, combat_tab_root: i32, magic_varp: i32) -> Value {
    let mut out = controls_json(data);
    let staff = out
        .get("staff_tab_root")
        .and_then(Value::as_i64)
        .unwrap_or(-1);
    let panel = out
        .get("spell_panel_root")
        .and_then(Value::as_i64)
        .unwrap_or(-1);
    let selected = out
        .get("selected_value")
        .and_then(Value::as_i64)
        .unwrap_or(2);
    let armed = out.get("armed_value").and_then(Value::as_i64).unwrap_or(3);
    let available = out
        .get("available")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    out["staff_attached"] = json!(available && staff >= 0 && i64::from(combat_tab_root) == staff);
    out["panel_open"] = json!(available && panel >= 0 && i64::from(combat_tab_root) == panel);
    out["selected"] = json!(available && i64::from(magic_varp) == selected);
    out["armed"] = json!(available && i64::from(magic_varp) == armed);
    out["combat_tab_root"] = json!(combat_tab_root);
    out["magic_varp_value"] = json!(magic_varp);
    out
}

/// A logout forgets the session: only pages posted since login count.
fn from_scene(scene: &observed::Scene, magic_varp: i32) -> ArmObservation {
    let session = scene.since_login();
    ArmObservation::new(
        session.ingame().unwrap_or(false),
        session.side_tab().unwrap_or(-1),
        session.combat_tab_root().unwrap_or(-1),
        session.varps().map_or(0, |rows| {
            rows.iter()
                .find(|row| row.index == magic_varp)
                .map_or(0, |row| row.value)
        }),
    )
}

fn arm_observation(data: Option<&SelectedGameData>) -> ArmObservation {
    let magic_varp = data
        .and_then(SelectedGameData::autocast_controls)
        .map_or(-1, |controls| controls.magic_varp);
    observed::with(|scene| from_scene(scene, magic_varp))
}

pub fn dispatch(data: Option<&SelectedGameData>, input: &Value) -> Value {
    let obs = arm_observation(data);
    match input
        .get("op")
        .and_then(Value::as_str)
        .unwrap_or("controls")
    {
        "observe" => observe(data, obs.combat_tab_root(), obs.magic_varp_value()),
        _ => controls_json(data),
    }
}
