//! Runtime binding registration and bootstrap wrappers (feature `load` only).
//!
//! Owns host-function installation order, shim prelude/content eval, and
//! the compat main wrappers. Called from the isolate thread (and the
//! throwaway validate Runtime on Start) — not a separate state machine.

use crate::runtime::js_runtime::Runtime;
use crate::runtime::module_loader::ModuleSource;
use std::sync::OnceLock;
use std::time::Instant;

use crate::library::shape::LoadShape;

#[path = "bindings/event_callbacks.rs"]
pub(crate) mod event_callbacks;
#[path = "bindings/host_functions.rs"]
mod host_functions;
#[path = "bindings/tree_bot.rs"]
pub(crate) mod tree_bot;
/// Monotonic clock backing the prelude's `performance.now()` shim. First
/// call anchors at isolate-thread start.
static CLOCK_START: OnceLock<Instant> = OnceLock::new();

fn json_i32(value: Option<&serde_json::Value>) -> Option<i32> {
    value
        .and_then(json_integer)
        .and_then(|n| i32::try_from(n).ok())
}

fn json_integer(value: &serde_json::Value) -> Option<i64> {
    value.as_i64().or_else(|| integral_f64(value.as_f64()?))
}

fn integral_f64(n: f64) -> Option<i64> {
    (n.is_finite() && n.fract() == 0.0).then_some(n as i64)
}

/// A posted combat-tab label as the frozen `parseInterfaceCombatStyle` reads
/// it: one leading `(` and one trailing `)` dropped, trimmed, lowercased.
fn interface_style(label: &str) -> Option<&'static str> {
    let trimmed = label.trim();
    let trimmed = trimmed.strip_prefix('(').unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix(')').unwrap_or(trimmed);
    match trimmed.trim().to_ascii_lowercase().as_str() {
        "accurate" => Some("attack"),
        "aggressive" => Some("strength"),
        "controlled" => Some("controlled"),
        "defensive" => Some("defence"),
        _ => None,
    }
}

const PLAYER_FACE_BASE: i32 = 32_768;

fn retaliate_on_from_varp(value: Option<f64>) -> bool {
    value.is_some_and(|value| value == 0.0)
}

fn facing_player(value: Option<f64>) -> bool {
    value.is_some_and(|value| value >= f64::from(PLAYER_FACE_BASE))
}

/// The frozen `tryParseCombatStyle` aliases: a known token resolves to its
/// canonical style, anything else is itself (trimmed, lowercased).
fn style_token(style: &str) -> String {
    crate::materialize::combat_style::melee_style(style)
        .map_or_else(|| style.trim().to_ascii_lowercase(), str::to_string)
}

pub(crate) fn minimum_melee_style(attack: f64, strength: f64, defence: f64) -> &'static str {
    let (lowest, style) = if strength < attack {
        (strength, "strength")
    } else {
        (attack, "attack")
    };
    if defence < lowest {
        "defence"
    } else {
        style
    }
}

/// Match the engine's labelled modes, not the position in the combat tab.
/// `minimum` first tries the lowest base-level skill, then shared XP; all
/// requests fall back to the last selectable defensive option.
fn pick_combat_mode<'a, M: Copy + PartialEq>(
    rows: impl Iterator<Item = (M, &'a str)>,
    requested: &str,
    levels: Option<[f64; 3]>,
) -> Option<(M, &'a str, &'static str)> {
    let minimum = requested == "minimum";
    let wanted = if minimum {
        let [attack, strength, defence] = levels?;
        minimum_melee_style(attack, strength, defence)
    } else {
        requested
    };
    let mut seen = Vec::new();
    let mut controlled = None;
    let mut defence = None;
    for (mode, label) in rows {
        let Some(effective) = interface_style(label) else {
            continue;
        };
        if seen.contains(&mode) {
            continue;
        }
        let candidate = (mode, label, effective);
        if effective == wanted {
            return Some(candidate);
        }
        seen.push(mode);
        match effective {
            "controlled" if minimum && controlled.is_none() => controlled = Some(candidate),
            "defence" => defence = Some(candidate),
            _ => (),
        }
    }
    controlled.or(defence)
}

fn resolve_combat_style(style: &str) -> serde_json::Value {
    let requested = style_token(style);
    crate::scene::observed::with(|scene| combat_style_choice(scene.latest(), &requested))
}

/// The combat mode the engine offers for `requested`, read from the latest scene.
fn combat_style_choice(
    latest: crate::scene::observed::Lens<'_>,
    requested: &str,
) -> serde_json::Value {
    let Some(rows) = latest.combat_styles() else {
        return serde_json::Value::Null;
    };
    let modes = rows.iter().map(|row| (row.mode, row.label.as_ref()));
    let levels = latest.stats().and_then(|stats| stats.melee_levels());
    match pick_combat_mode(modes, requested, levels) {
        Some((mode, label, effective)) => serde_json::json!({
            "mode": mode, "label": label, "effective": effective,
        }),
        None => serde_json::Value::Null,
    }
}

pub(crate) fn resolve_combat_style_modes(
    style: &str,
    offered_modes: &serde_json::Value,
    levels: Option<[f64; 3]>,
) -> serde_json::Value {
    let Some(rows) = offered_modes.as_array() else {
        return serde_json::Value::Null;
    };
    let modes = rows.iter().filter_map(offered_mode);
    let levels = if style == "minimum" && levels.is_none() {
        crate::scene::observed::with(|scene| scene.latest().stats()?.melee_levels())
    } else {
        levels
    };
    let Some((mode, _, effective)) = pick_combat_mode(modes, style, levels) else {
        return serde_json::Value::Null;
    };
    serde_json::json!({"requested": style, "effective": effective, "mode": mode})
}

/// One offered combat-mode row: its whole-number `mode` and its `label`.
fn offered_mode(row: &serde_json::Value) -> Option<(f64, &str)> {
    let mode = row.get("mode").and_then(serde_json::Value::as_f64)?;
    if !(mode.is_finite() && mode.fract() == 0.0) {
        return None;
    }
    Some((mode, row.get("label")?.as_str()?))
}

/// What `__rs2b0t_spell_button_row` answers when the shared spell core proves
/// the cast's requirements unmet: the method answers `false` without sending.
const SPELL_UNMET: i32 = -2;

/// The posted magic-tab button whose label names `spell`, else `-1`; `-2`
/// ([`SPELL_UNMET`]) when the shared spell-requirement core proves the cast
/// unmet from the posted account. The magic tab posts one row per target
/// button; the component id is Rust's, not a JS row scan.
pub(crate) fn posted_spell_button_com(
    spell: &str,
    selected: Option<&api::game_data::SelectedGameData>,
) -> i32 {
    let wanted = spell.trim().to_ascii_lowercase();
    if wanted.is_empty() {
        return -1;
    }
    let component =
        crate::scene::observed::with(|scene| posted_spell_component(scene.latest(), &wanted));
    if spell_proved_unmet(selected, component) {
        SPELL_UNMET
    } else {
        component
    }
}

/// The component id of the posted magic-tab button whose label is `wanted`, else `-1`.
fn posted_spell_component(latest: crate::scene::observed::Lens<'_>, wanted: &str) -> i32 {
    let Some(rows) = latest.spell_buttons() else {
        return -1;
    };
    rows.iter()
        .find(|row| row.label.trim().to_ascii_lowercase() == wanted)
        .map_or(-1, |row| row.component_id)
}

/// Whether the shared spell-requirement core proves the cast of `component` unmet.
fn spell_proved_unmet(selected: Option<&api::game_data::SelectedGameData>, component: i32) -> bool {
    selected
        .and_then(|data| {
            let cast = data.cast_spell_by_component(component)?;
            Some(crate::compat::spell_check::proved_unmet(&cast.need(), data))
        })
        .unwrap_or(false)
}

fn json_tile(value: Option<&serde_json::Value>) -> Option<api::WorldTile> {
    let object = value.and_then(serde_json::Value::as_object)?;
    Some(api::WorldTile {
        x: json_i32(object.get("x"))?,
        z: json_i32(object.get("z"))?,
        level: match object.get("level") {
            None | Some(serde_json::Value::Null) => 0,
            Some(other) => json_i32(Some(other))?,
        },
    })
}

/// The isolate's per-run inputs for [`wire_runtime`].
pub(super) struct WireInputs<'a> {
    pub(super) source: &'a str,
    pub(super) checked: crate::library::prepare::CheckedLoad,
    pub(super) siblings: &'a [(String, String)],
    pub(super) game_data: Option<std::sync::Arc<api::game_data::SelectedGameData>>,
    pub(super) named_banks: std::sync::Arc<api::named_banks::NamedBankFacts>,
    pub(super) wilderness_rules: std::sync::Arc<dyn script::surface::WildernessLevels>,
    pub(super) local_state: Option<std::sync::Arc<script::local_state::SlotState>>,
    pub(super) frame_interest: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub(super) loc_projection_interest: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(super) card_name: &'a str,
}

/// Load `source` into `runtime` as a module and wire the global tick
/// entry. Native sources export `tick(api)`; compat sources
/// default-export a `defineBot` config and tick through `create()`'s
/// `loop()`, and the catalog shape default-exports a
/// `LoopingBot`/`TaskBot`/`TreeBot` subclass that is instantiated and
/// ticked through its `loop()`.
///
/// The shim prelude and the extra rs2b0t-named modules are wired first
/// so relative `../../api/...` imports and the remapped
/// `@rs2b0t/api` bundle resolve to our modules; an import that does
/// not name a shim module (e.g. `../../api/bank/Banking.js` before
/// its task) fails the load honestly.
pub(super) fn wire_runtime(runtime: &mut Runtime, inputs: WireInputs<'_>) -> Result<(), String> {
    let WireInputs {
        source,
        checked,
        siblings,
        game_data,
        named_banks,
        wilderness_rules,
        local_state,
        frame_interest,
        loc_projection_interest,
        card_name,
    } = inputs;
    let source = crate::shim::remap_catalog_imports(source);
    install_host_surface(runtime, game_data.clone(), wilderness_rules, frame_interest)?;
    install_run_surfaces(runtime, loc_projection_interest)?;
    install_geometry_and_paint(runtime)?;
    install_hunt_and_catalog(runtime)?;
    install_gathering_and_inventory(runtime)?;
    install_combat_targets(runtime)?;
    install_bank_and_dialog(runtime, named_banks)?;
    install_lifecycle(runtime, local_state)?;
    load_bot_modules(
        runtime,
        game_data.as_deref(),
        checked,
        siblings,
        source,
        card_name,
    )
}

/// Configures the process-wide selections, then installs the host functions,
/// the event callbacks, the TreeBot sequencer, the shim prelude, and the
/// interact capture.
fn install_host_surface(
    runtime: &mut Runtime,
    game_data: Option<std::sync::Arc<api::game_data::SelectedGameData>>,
    wilderness_rules: std::sync::Arc<dyn script::surface::WildernessLevels>,
    frame_interest: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) -> Result<(), String> {
    crate::scene::selected_data::configure(game_data.clone());
    crate::compat::bank_teleport::configure(std::sync::Arc::clone(&wilderness_rules));
    host_functions::install(runtime, game_data, wilderness_rules)
        .map_err(|e| format!("host functions: {e}"))?;
    crate::materialize::step_off_candidates::install(runtime)?;
    event_callbacks::install(runtime, frame_interest)
        .map_err(|error| format!("event callbacks: {error}"))?;
    tree_bot::install(runtime).map_err(|error| format!("tree bot: {error}"))?;
    crate::materialize::lineage::eval::<()>(runtime, crate::shim::PRELUDE)
        .map_err(|e| format!("shim: {e}"))?;
    crate::materialize::lineage::eval::<()>(runtime, INTERACT_CAPTURE_SCRIPT)
        .map_err(|e| format!("interact capture: {e}"))?;
    Ok(())
}

fn install_run_surfaces(
    runtime: &mut Runtime,
    loc_projection_interest: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<(), String> {
    crate::materialize::run_policy::install(runtime).map_err(|e| format!("run-policy v8: {e}"))?;
    super::recovery_hints::install(runtime).map_err(|e| format!("recovery hints v8: {e}"))?;
    crate::materialize::buyout_plan::install(runtime).map_err(|e| format!("buyout plan: {e}"))?;
    crate::materialize::supply::install(runtime).map_err(|e| format!("supply v8: {e}"))?;
    crate::materialize::selected_facts::install(runtime, loc_projection_interest)
        .map_err(|e| format!("selected facts v8: {e}"))?;
    crate::materialize::rune_routes::install(runtime)
        .map_err(|e| format!("rune routes v8: {e}"))?;
    crate::materialize::quest_records::install(runtime)
        .map_err(|e| format!("quest records v8: {e}"))?;
    crate::materialize::clue_logic::install(runtime).map_err(|e| format!("clue logic v8: {e}"))?;
    Ok(())
}

fn install_geometry_and_paint(runtime: &mut Runtime) -> Result<(), String> {
    crate::materialize::line_of_sight::install(runtime)
        .map_err(|e| format!("line of sight: {e}"))?;
    crate::materialize::area::install(runtime).map_err(|e| format!("area: {e}"))?;
    crate::materialize::distance::install(runtime).map_err(|e| format!("distance: {e}"))?;
    crate::materialize::reach_query::install(runtime).map_err(|e| format!("reach query: {e}"))?;
    crate::materialize::melee_weapons::install(runtime)
        .map_err(|e| format!("melee weapons v8: {e}"))?;
    crate::materialize::partner_trade::install(runtime)
        .map_err(|e| format!("partner trade v8: {e}"))?;
    crate::materialize::canvas_tape::install(runtime).map_err(|e| format!("canvas tape: {e}"))?;
    crate::materialize::paint_chrome::install(runtime).map_err(|e| format!("paint chrome: {e}"))?;
    crate::materialize::paint_jive::install(runtime).map_err(|e| format!("paint jive: {e}"))?;
    Ok(())
}

fn install_hunt_and_catalog(runtime: &mut Runtime) -> Result<(), String> {
    crate::materialize::hunt_shell::install(runtime).map_err(|e| format!("hunt shell v8: {e}"))?;
    crate::materialize::herblore_secondary_sources::install(runtime)
        .map_err(|e| format!("herblore secondary sources v8: {e}"))?;
    crate::materialize::agility_course_bot::install(runtime)
        .map_err(|e| format!("agility course bot v8: {e}"))?;
    crate::materialize::flax_pocket::install(runtime)
        .map_err(|e| format!("flax pocket v8: {e}"))?;
    crate::materialize::bank_teleport::install(runtime)
        .map_err(|e| format!("bank teleport v8: {e}"))?;
    crate::materialize::callback::install_ops(runtime).map_err(|e| format!("callback ops: {e}"))?;
    crate::materialize::item_catalog::install(runtime)
        .map_err(|e| format!("item catalog v8: {e}"))?;
    crate::materialize::entities::install(runtime).map_err(|e| format!("entities v8: {e}"))?;
    crate::materialize::chatbox::install(runtime).map_err(|e| format!("chatbox v8: {e}"))?;
    Ok(())
}

fn install_gathering_and_inventory(runtime: &mut Runtime) -> Result<(), String> {
    crate::materialize::gathering::install(runtime)
        .map_err(|e| format!("gathering locations v8: {e}"))?;
    crate::materialize::fishing_facts::install(runtime)
        .map_err(|e| format!("fishing facts v8: {e}"))?;
    crate::materialize::walk_destinations::install(runtime)
        .map_err(|e| format!("walk destinations v8: {e}"))?;
    crate::materialize::skills::install(runtime).map_err(|e| format!("skills v8: {e}"))?;
    crate::materialize::inventory::install(runtime).map_err(|e| format!("inventory v8: {e}"))?;
    crate::materialize::shop_ops::install(runtime).map_err(|e| format!("shop ops v8: {e}"))?;
    crate::materialize::tools::install(runtime).map_err(|e| format!("tools v8: {e}"))?;
    crate::materialize::tool_acquire::install(runtime)
        .map_err(|e| format!("tool acquire v8: {e}"))?;
    crate::materialize::boost_potions::install(runtime)
        .map_err(|e| format!("boost potions v8: {e}"))?;
    Ok(())
}

fn install_combat_targets(runtime: &mut Runtime) -> Result<(), String> {
    crate::materialize::cake_stall::install(runtime).map_err(|e| format!("cake stall v8: {e}"))?;
    crate::materialize::targets::install(runtime).map_err(|e| format!("targets v8: {e}"))?;
    crate::materialize::fire::install(runtime).map_err(|e| format!("fire v8: {e}"))?;
    crate::materialize::walk_opening::install(runtime)
        .map_err(|e| format!("walk opening v8: {e}"))?;
    crate::materialize::combat_style::install(runtime)
        .map_err(|e| format!("combat style v8: {e}"))?;
    crate::materialize::machine::install(runtime).map_err(|e| format!("machine v8: {e}"))?;
    Ok(())
}

fn install_bank_and_dialog(
    runtime: &mut Runtime,
    named_banks: std::sync::Arc<api::named_banks::NamedBankFacts>,
) -> Result<(), String> {
    crate::scene::bank_select::install(std::sync::Arc::clone(&named_banks));
    crate::materialize::bank_locations::install(runtime)?;
    crate::compat::death_recovery::install(runtime)?;
    crate::materialize::bank_tasks::install(runtime).map_err(|e| format!("bank tasks v8: {e}"))?;
    crate::materialize::bank_backpack::install(runtime)
        .map_err(|e| format!("bank backpack v8: {e}"))?;
    crate::materialize::bank_magic::install(runtime).map_err(|e| format!("bank magic v8: {e}"))?;
    crate::materialize::hunt::install(runtime).map_err(|e| format!("hunt v8: {e}"))?;
    crate::materialize::dialog::install(runtime).map_err(|e| format!("dialog v8: {e}"))?;
    Ok(())
}

fn install_lifecycle(
    runtime: &mut Runtime,
    local_state: Option<std::sync::Arc<script::local_state::SlotState>>,
) -> Result<(), String> {
    crate::runtime::lifecycle::install(runtime, local_state)
        .map_err(|e| format!("runtime lifecycle v8: {e}"))?;
    crate::runtime::activity::install(runtime).map_err(|e| format!("activity v8: {e}"))?;
    Ok(())
}

/// Writes the `content` global, assembles the side modules and the main
/// module, and loads them. A missing export or unresolvable import fails here.
fn load_bot_modules(
    runtime: &mut Runtime,
    game_data: Option<&api::game_data::SelectedGameData>,
    checked: crate::library::prepare::CheckedLoad,
    siblings: &[(String, String)],
    source: String,
    card_name: &str,
) -> Result<(), String> {
    let content_json =
        crate::shim::content_json(game_data).map_err(|e| format!("content: {e:?}"))?;
    let content = format!("globalThis.__rs2b0t_host.content = {content_json};");
    crate::materialize::lineage::eval::<()>(runtime, content.as_str())
        .map_err(|e| format!("content: {e}"))?;
    let main = main_module(checked.shape());
    let (side, main) = gated_modules(siblings, source, main, card_name)?;
    crate::materialize::lineage::load_modules(runtime, &side, &main)
        .map_err(|e| format!("load: {e}"))?;
    Ok(())
}

/// The side modules to load before `main`, gated to the modules this card
/// imports, and the main module that loads last. Side modules load in order,
/// so the shim modules (which the bot imports) precede the bot's own module.
fn gated_modules(
    siblings: &[(String, String)],
    source: String,
    main: ModuleSource,
    card_name: &str,
) -> Result<(Vec<ModuleSource>, ModuleSource), String> {
    let mut side = crate::shim::shim_modules();
    side.extend(siblings.iter().map(|(url, source)| {
        ModuleSource::new(url.clone(), crate::shim::remap_catalog_imports(source))
    }));
    side.push(ModuleSource::new(crate::shim::BOT_MODULE, source));
    side.push(main);
    crate::shim::filter_gated_modules_for_card(
        &mut side,
        siblings
            .iter()
            .map(|(url, _)| url.as_str())
            .chain(std::iter::once(crate::shim::BOT_MODULE))
            .chain(std::iter::once(crate::shim::MAIN_MODULE)),
        card_name,
    );
    let Some(main) = side.pop() else {
        return Err("load: the import gate dropped the main module".into());
    };
    Ok((side, main))
}

/// Bind one bounded append-only host queue before any user module runs.
/// Compat V1 direct pushes and V2 API requests share the same CPED capture.
const INTERACT_CAPTURE_SCRIPT: &str = r#"
const pushInteractRows = globalThis.__rs2b0t_push_interact_rows;
delete globalThis.__rs2b0t_push_interact_rows;
const interactGet = Reflect.get;
const interactSetPrototypeOf = Reflect.setPrototypeOf;
const interactIsArray = Array.isArray;
const interactArrayPrototype = Array.prototype;
const InteractProxy = Proxy;
const interactTargets = new WeakMap();
function instrumentInteractQueue(rows) {
  if (!interactIsArray(rows)) return rows;
  if (interactTargets.has(rows)) return rows;
  if (!interactSetPrototypeOf(rows, null)) throw new TypeError('interact queue setup failed');
  const append = function(...items) {
    return pushInteractRows(rows, items);
  };
  const proxy = new InteractProxy(rows, {
    get(target, property, receiver) {
      if (property === 'push') return append;
      const value = interactGet(target, property, receiver);
      return value === undefined
        ? interactGet(interactArrayPrototype, property, receiver)
        : value;
    },
    set() { throw new TypeError('interact queue is append-only'); },
    deleteProperty() { throw new TypeError('interact queue is append-only'); },
    defineProperty() { throw new TypeError('interact queue is append-only'); },
    setPrototypeOf() { throw new TypeError('interact queue prototype is fixed'); },
  });
  interactTargets.set(proxy, rows);
  return proxy;
}
let instrumentedHost;
function host() {
  if (instrumentedHost) return instrumentedHost;
  const h = globalThis.__rs2b0t_host || (globalThis.__rs2b0t_host = { interact: [], log: [] });
  let interact = instrumentInteractQueue(h.interact ?? []);
  Object.defineProperty(h, 'interact', {
    configurable: true,
    enumerable: true,
    get() { return interact; },
    set(rows) {
      if (!interactIsArray(rows) || rows.length !== 0) {
        throw new TypeError('interact queue can only be reset to an empty array');
      }
      interact = instrumentInteractQueue([]);
    },
  });
  // A Proxy does not read as an array. Take the real, instrumented backing
  // array only after detaching it from the host queue.
  Object.defineProperty(globalThis, '__rs2b0t_take_interact_rows', {
    value() {
      const rows = interactTargets.get(interact) ?? interact;
      h.interact = [];
      return rows;
    },
    writable: false,
    configurable: false,
  });
  instrumentedHost = h;
  return h;
}
host();
Object.defineProperty(globalThis, '__rs2b0t_seat_host', {
  value: host,
  writable: false,
  configurable: false,
});
"#;

/// Compat wrapper: `create(settings)` the bot instance, then the shared compat
/// runner (the method invokers the isolate thread drives). The
/// instance is exposed as `__rs_bot` for probe read-back and the
/// EventSignal/ignoredRandoms host read (same global the class shape
/// uses).
const COMPAT_MAIN: &str = r#"
import bot from './bot.js';
import { SettingsBag } from '../../runtime/Settings.js';
const __takesSettings = (fn) => typeof fn === 'function' && (fn.length > 0 || /^[^(]*\(\s*[^)\s]/.test(Function.prototype.toString.call(fn)));
const settingsBag = () => new SettingsBag(globalThis.__rs2b0t_host?.settingsBag ?? {});
let inst = (bot && typeof bot.create === 'function') ? bot.create(settingsBag()) : (bot || null);
globalThis.__rs_bot = inst;
const prepareStart = () => {
    if (bot && __takesSettings(bot.create)) {
        inst = bot.create(settingsBag());
        globalThis.__rs_bot = inst;
    }
};
"#;

/// Compat class wrapper: instantiate the default-export
/// `LoopingBot`/`TaskBot`/`TreeBot` subclass (or its exported
/// `create<ClassName>(settings)` factory when present, e.g. `createJiveDragons`),
/// then the shared compat runner. The instance is exposed as `__rs_bot` for
/// probe read-back.
const COMPAT_CLASS_MAIN: &str = r#"
import * as __mod from './bot.js';
import { SettingsBag } from '../../runtime/Settings.js';
const __takesSettings = (fn) => typeof fn === 'function' && (fn.length > 0 || /^[^(]*\(\s*[^)\s]/.test(Function.prototype.toString.call(fn)));
const bot = __mod.default;
const __factoryName = (bot && bot.name) ? 'create' + bot.name : null;
const __factory = (__factoryName && typeof __mod[__factoryName] === 'function') ? __mod[__factoryName] : null;
const settingsBag = () => new SettingsBag(globalThis.__rs2b0t_host?.settingsBag ?? {});
let inst = __factory ? __factory(settingsBag()) : new bot();
globalThis.__rs_bot = inst;
const prepareStart = __takesSettings(__factory) ? () => {
    inst = __factory(settingsBag());
    globalThis.__rs_bot = inst;
} : null;
"#;

/// The shared compat runner (defineBot and class shapes). JS only invokes
/// the declared methods; the isolate thread owns the tick phases, the
/// onStart-once gate, the `loop()` single-flight and the one paint
/// pass. Each invoker returns a promise that always fulfils — `null`
/// on success, the error text on a throw or rejection — so the thread
/// can hold it and poll its state without an unhandled rejection.
const COMPAT_RUNNER: &str = r#"
globalThis.__rs2b0t_flush_native_events = () => {
const pending = globalThis.__rs2b0t_pending_native_event_batch;
globalThis.__rs2b0t_pending_native_event_batch = null;
if (pending && pending.length) {
    const dispatch = globalThis.__rs2b0t_dispatch_native_events;
    if (typeof dispatch === 'function') dispatch(pending);
}
};
const __rs2b0t_invoke = async (method) => {
    try {
        if (method === 'onStart') prepareStart?.();
        if (inst && typeof inst[method] === 'function') await inst[method]();
        return null;
    } catch (e) {
        return String((e && e.message) || e);
    }
};
const __rs2b0t_invoke_sync = (method) => {
    try {
        if (inst && typeof inst[method] === 'function') inst[method]();
        return null;
    } catch (e) {
        return String((e && e.message) || e);
    }
};
globalThis.__rs2b0t_compat_on_start = () => __rs2b0t_invoke('onStart');
globalThis.__rs2b0t_compat_loop = () => __rs2b0t_invoke('loop');
globalThis.__rs2b0t_compat_on_pause = () => __rs2b0t_invoke_sync('onPause');
globalThis.__rs2b0t_compat_on_resume = () => __rs2b0t_invoke_sync('onResume');
"#;
/// The host main module for a checked compat shape; preparation never yields a
/// `Reject` load.
fn main_module(shape: LoadShape) -> ModuleSource {
    let entry = match shape {
        LoadShape::CompatDefineBot => COMPAT_MAIN,
        LoadShape::CompatClass => COMPAT_CLASS_MAIN,
        LoadShape::Reject => unreachable!("a checked load is never Reject"),
    };
    ModuleSource::new(crate::shim::MAIN_MODULE, format!("{entry}{COMPAT_RUNNER}"))
}

#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn main_module_for_import_gate_test(shape: LoadShape) -> ModuleSource {
    main_module(shape)
}
