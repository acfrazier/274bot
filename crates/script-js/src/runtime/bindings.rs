//! Runtime binding registration and bootstrap wrappers (feature `load` only).
//!
//! Owns capability `register_function` order, shim prelude/content eval, and
//! the native/compat main wrappers. Called from the isolate thread (and the
//! throwaway validate Runtime on Start) — not a separate state machine.

use rustyscript::Runtime;
use std::sync::OnceLock;
use std::time::Instant;

use crate::library::shape::LoadShape;

#[path = "bindings/event_callbacks.rs"]
pub(crate) mod event_callbacks;
#[path = "bindings/tree_bot.rs"]
pub(crate) mod tree_bot;
/// Monotonic clock backing the prelude's `performance.now()` shim
/// (rustyscript's default extensions define no `performance`). First
/// call anchors at isolate-thread start.
static CLOCK_START: OnceLock<Instant> = OnceLock::new();

fn json_i32(value: Option<&serde_json::Value>) -> Option<i32> {
    value.and_then(|v| {
        v.as_i64()
            .or_else(|| {
                v.as_f64()
                    .and_then(|n| (n.is_finite() && n.fract() == 0.0).then_some(n as i64))
            })
            .and_then(|n| i32::try_from(n).ok())
    })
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

fn retaliate_on_from_varp(value: Option<&serde_json::Value>) -> bool {
    value
        .and_then(serde_json::Value::as_f64)
        .is_some_and(|value| value == 0.0)
}

fn facing_player(value: Option<&serde_json::Value>) -> bool {
    value
        .and_then(serde_json::Value::as_f64)
        .is_some_and(|value| value >= f64::from(PLAYER_FACE_BASE))
}

/// The frozen `tryParseCombatStyle` aliases: a known token resolves to its
/// canonical style, anything else is itself (trimmed, lowercased).
fn style_token(style: &str) -> String {
    crate::materialize::combat_style_v8::melee_style(style)
        .map_or_else(|| style.trim().to_ascii_lowercase(), str::to_string)
}

/// The frozen `resolveCombatStyle` over the posted combat-tab buttons
/// (`bot/api/combat/CombatStyle.ts`): the offered mode whose label names the
/// requested style, else the last defensive option, else `null`. Rust owns
/// the style vocabulary, the duplicate-mode rule and the fallback order; the
/// shim only passes the script's token.
fn resolve_combat_style(style: &str) -> serde_json::Value {
    let requested = style_token(style);
    crate::scene::observed::with(|scene| {
        let Some(rows) = scene.latest().combat_styles() else {
            return serde_json::Value::Null;
        };
        let mut seen: Vec<i32> = Vec::new();
        let mut modes: Vec<(&crate::scene::observed::ButtonRow, &'static str)> = Vec::new();
        for row in rows {
            let Some(effective) = interface_style(&row.label) else {
                continue;
            };
            if seen.contains(&row.mode) {
                continue;
            }
            seen.push(row.mode);
            modes.push((row, effective));
        }
        let selected = modes
            .iter()
            .find(|(_, effective)| *effective == requested.as_str())
            .or_else(|| {
                modes
                    .iter()
                    .rev()
                    .find(|(_, effective)| *effective == "defence")
            });
        match selected {
            Some((row, effective)) => serde_json::json!({
                "mode": row.mode,
                "label": row.label.as_ref(),
                "effective": effective,
            }),
            None => serde_json::Value::Null,
        }
    })
}

/// Frozen `resolveCombatStyle(style, offeredModes)` (`CombatStyle.ts:82-107`):
/// use the first valid requested mode, otherwise the last defensive mode.
pub(crate) fn resolve_combat_style_modes(
    style: &str,
    offered_modes: &serde_json::Value,
) -> serde_json::Value {
    let Some(rows) = offered_modes.as_array() else {
        return serde_json::Value::Null;
    };
    let mut seen_modes = Vec::with_capacity(rows.len());
    let mut requested = None;
    let mut last_defence = None;
    for row in rows {
        let Some(mode) = row
            .get("mode")
            .and_then(serde_json::Value::as_f64)
            .filter(|mode| mode.is_finite() && mode.fract() == 0.0)
        else {
            continue;
        };
        let Some(label) = row.get("label").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(effective) = interface_style(label) else {
            continue;
        };
        if seen_modes.contains(&mode) {
            continue;
        }
        seen_modes.push(mode);
        if effective == style && requested.is_none() {
            requested = Some((mode, effective));
        }
        if effective == "defence" {
            last_defence = Some((mode, effective));
        }
    }
    let Some((mode, effective)) = requested.or(last_defence) else {
        return serde_json::Value::Null;
    };
    serde_json::json!({
        "requested": style,
        "effective": effective,
        "mode": mode,
    })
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
    let component = crate::scene::observed::with(|scene| {
        scene
            .latest()
            .spell_buttons()
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row.label.trim().to_ascii_lowercase() == wanted)
            })
            .map_or(-1, |row| row.component_id)
    });
    let unmet = selected
        .and_then(|data| {
            let cast = data.cast_spell_by_component(component)?;
            Some(crate::compat::spell_check::proved_unmet(&cast.need(), data))
        })
        .unwrap_or(false);
    if unmet {
        SPELL_UNMET
    } else {
        component
    }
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
#[expect(
    clippy::too_many_arguments,
    reason = "runtime wiring takes the isolate's per-run inputs"
)]
pub(super) fn wire_runtime(
    runtime: &mut Runtime,
    source: &str,
    checked: crate::library::prepare::CheckedLoad,
    siblings: &[(String, String)],
    game_data: Option<std::sync::Arc<api::game_data::SelectedGameData>>,
    named_banks: std::sync::Arc<api::named_banks::NamedBankFacts>,
    wilderness_rules: std::sync::Arc<dyn script::surface::WildernessLevels>,
    local_state: Option<std::sync::Arc<script::local_state::SlotState>>,
    frame_interest: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    loc_projection_interest: std::sync::Arc<std::sync::atomic::AtomicBool>,
    card_name: &str,
) -> Result<(), String> {
    let source = crate::shim::remap_catalog_imports(source);
    runtime
        .register_function(
            "__rs2b0t_now",
            |_args: &[rustyscript::serde_json::Value]| {
                let start = CLOCK_START.get_or_init(Instant::now);
                Ok(rustyscript::serde_json::Value::from(
                    start.elapsed().as_millis() as f64,
                ))
            },
        )
        .map_err(|e| format!("register now: {e}"))?;
    runtime
        .register_function(
            "__rs2b0t_wait_now",
            |_args: &[rustyscript::serde_json::Value]| {
                let start = CLOCK_START.get_or_init(Instant::now);
                Ok(rustyscript::serde_json::Value::from(
                    super::wait_clock::now_ms(*start, Instant::now()),
                ))
            },
        )
        .map_err(|e| format!("register wait now: {e}"))?;
    runtime
        .register_function(
            "__rs2b0t_range_supply_empty",
            |args: &[serde_json::Value]| {
                Ok(serde_json::Value::Bool(
                    script::ranged::range_supply_empty_args(args),
                ))
            },
        )
        .map_err(|e| format!("register range supply empty: {e}"))?;
    runtime
        .register_function(
            "__rs2b0t_matches_common_bank_loot",
            |args: &[serde_json::Value]| {
                let name = args.first().and_then(|v| v.as_str()).unwrap_or("");
                let id = args.get(1).and_then(|v| v.as_i64()).unwrap_or(-1);
                Ok(serde_json::Value::Bool(i32::try_from(id).ok().is_some_and(
                    |id| {
                        api::content::matches_common_bank_loot(
                            crate::scene::selected_data::random_event_casket_id(),
                            name,
                            id,
                        )
                    },
                )))
            },
        )
        .map_err(|e| format!("register common bank loot: {e}"))?;

    runtime
        .register_function(
            "__rs2b0t_should_bank_now",
            |args: &[serde_json::Value]| {
                let strategy = args.first().and_then(|v| v.as_str()).unwrap_or("");
                let state = args.get(1).and_then(|v| v.as_object());
                let number = |key: &str| {
                    state
                        .and_then(|state| state.get(key))
                        .and_then(serde_json::Value::as_f64)
                        .unwrap_or(f64::NAN)
                };
                let Some(strategy) =
                    crate::compat::periodic_bank::parse_bank_strategy_token(strategy)
                else {
                    return Ok(serde_json::Value::Bool(false));
                };
                Ok(serde_json::Value::Bool(
                    crate::compat::periodic_bank::should_bank_now(
                        strategy,
                        number("lootCount"),
                        number("itemsThreshold"),
                        number("minutesSinceLastBank"),
                        number("minutesThreshold"),
                    ),
                ))
            },
        )
        .map_err(|e| format!("register should bank now: {e}"))?;
    runtime
        .register_function(
            "__rs2b0t_is_disposable_gather_junk",
            |args: &[serde_json::Value]| {
                let name = args.first().and_then(|v| v.as_str()).unwrap_or("");
                let id = args
                    .get(1)
                    .and_then(|v| v.as_i64())
                    .and_then(|id| i32::try_from(id).ok())
                    .unwrap_or(-1);
                Ok(serde_json::Value::Bool(
                    api::content::is_disposable_gather_junk(
                        crate::scene::selected_data::random_event_casket_id(),
                        name,
                        id,
                    ),
                ))
            },
        )
        .map_err(|e| format!("register disposable gather junk: {e}"))?;
    runtime
        .register_function("__rs2b0t_channel_encode", |args: &[serde_json::Value]| {
            let value = args.first().unwrap_or(&serde_json::Value::Null);
            script::channel::encode(value)
                .map(|bytes| {
                    serde_json::Value::Array(
                        bytes.into_iter().map(serde_json::Value::from).collect(),
                    )
                })
                .map_err(|error| rustyscript::Error::Runtime(error.to_string()))
        })
        .map_err(|e| format!("register BroadcastChannel codec: {e}"))?;
    runtime
        .register_function("__rs2b0t_inspect", |args: &[serde_json::Value]| {
            Ok(crate::scene::inspect_wait::dispatch(
                args.first().unwrap_or(&serde_json::Value::Null),
            ))
        })
        .map_err(|e| format!("register inspect: {e}"))?;
    runtime
        .register_function("__rs2b0t_walk_api", move |args: &[serde_json::Value]| {
            let op = args
                .first()
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            match op {
                "resolve-destination" => {
                    let index = args
                        .get(1)
                        .and_then(serde_json::Value::as_str)
                        .and_then(script::native::walk::resolve_destination)
                        .and_then(|resolved| {
                            script::native::walk::walk_destinations()
                                .iter()
                                .position(|destination| std::ptr::eq(destination, resolved))
                        });
                    Ok(serde_json::json!(index))
                }
                "wilderness-level-at" => {
                    let level =
                        json_tile(args.get(1)).map_or(0, |tile| wilderness_rules.level(tile));
                    Ok(serde_json::json!(level))
                }
                "in-ess-mine" => Ok(serde_json::json!(json_i32(args.get(1))
                    .zip(json_i32(args.get(2)))
                    .is_some_and(|(x, z)| script::native::walk::in_ess_mine(x, z)))),
                "remaining" => Ok(serde_json::json!(crate::scene::walk_wait::remaining())),
                "request-repath" => {
                    crate::scene::walk_wait::request_repath();
                    Ok(serde_json::Value::Null)
                }
                "last-outcome" => Ok(serde_json::json!(crate::compat::walk::last_outcome())),
                _ => Err(rustyscript::Error::Runtime(format!(
                    "unsupported walking API operation: {op}"
                ))),
            }
        })
        .map_err(|e| format!("register walking API: {e}"))?;
    runtime
        .register_function(
            "__rs2b0t_selected_loadout",
            |args: &[serde_json::Value]| {
                crate::materialize::loadout_v8::selected_compat(
                    args.first().and_then(|v| v.as_str()).unwrap_or(""),
                )
                .map_err(rustyscript::Error::Runtime)
            },
        )
        .map_err(|e| format!("register loadout: {e}"))?;
    let selected_food = game_data.clone();
    runtime
        .register_function("__rs2b0t_food_of", move |args: &[serde_json::Value]| {
            let fallback = args.get(1).cloned().unwrap_or(serde_json::json!(""));
            let names = args
                .first()
                .and_then(|v| v.get("carry"))
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|row| row.get("item").and_then(|v| v.as_str()));
            Ok(
                match script::loadout_plan::food_of_name(selected_food.as_deref(), names) {
                    Some(name) => serde_json::json!(name),
                    None => fallback,
                },
            )
        })
        .map_err(|e| format!("register food: {e}"))?;
    runtime
        .register_function("__rs2b0t_gear_of", |args: &[serde_json::Value]| {
            Ok(serde_json::to_value(script::loadouts_store::gear_of(
                args.first().unwrap_or(&serde_json::Value::Null),
            ))
            .unwrap_or(serde_json::json!([])))
        })
        .map_err(|e| format!("register gear: {e}"))?;
    runtime
        .register_function("__rs2b0t_supplies_of", |args: &[serde_json::Value]| {
            Ok(serde_json::to_value(script::loadouts_store::supplies_of(
                args.first().unwrap_or(&serde_json::Value::Null),
            ))
            .unwrap_or(serde_json::json!([])))
        })
        .map_err(|e| format!("register supplies: {e}"))?;
    runtime
        .register_function("__rs2b0t_weapon_of", |args: &[serde_json::Value]| {
            let fallback = args
                .get(1)
                .and_then(|v| if v.is_null() { None } else { v.as_str() });
            Ok(script::loadouts_store::weapon_of(
                args.first().unwrap_or(&serde_json::Value::Null),
                fallback,
            ))
        })
        .map_err(|e| format!("register weapon: {e}"))?;
    let selected_keep_names = game_data.clone();
    runtime
        .register_function(
            "__rs2b0t_combat_keep_names",
            move |args: &[serde_json::Value]| {
                let data = selected_keep_names.as_deref().ok_or_else(|| {
                    rustyscript::Error::Runtime(
                        "combatKeepNames requires selected game data".to_string(),
                    )
                })?;
                let options = crate::compat::keep_list::from_args(args);
                Ok(serde_json::json!(script::keep_list::combat_keep_names(
                    data, &options
                )))
            },
        )
        .map_err(|e| format!("register combat keep names: {e}"))?;
    let selected_spells = game_data.clone();
    runtime
        .register_function(
            "__rs2b0t_runes_per_cast",
            move |args: &[serde_json::Value]| {
                let spell = args.first().and_then(|v| v.as_str()).unwrap_or("");
                let wielded: Vec<String> = args
                    .get(1)
                    .and_then(|v| v.as_array())
                    .map(|rows| {
                        rows.iter()
                            .filter_map(|row| row.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                Ok(match selected_spells.as_deref() {
                    Some(data) => match data.runes_per_cast(spell, &wielded) {
                        Some(costs) => serde_json::json!(costs
                            .into_iter()
                            .map(|cost| serde_json::json!({
                                "rune": cost.rune,
                                "count": cost.count
                            }))
                            .collect::<Vec<_>>()),
                        None => serde_json::Value::Null,
                    },
                    None => serde_json::Value::Null,
                })
            },
        )
        .map_err(|e| format!("register runes per cast: {e}"))?;
    let selected_spell_buttons = game_data.clone();
    runtime
        .register_function(
            "__rs2b0t_spell_button_com",
            move |args: &[serde_json::Value]| {
                let spell = args.first().and_then(|v| v.as_str()).unwrap_or("");
                Ok(serde_json::json!(selected_spell_buttons
                    .as_deref()
                    .map(|data| data.spell_button_com(spell))
                    .unwrap_or(-1)))
            },
        )
        .map_err(|e| format!("register spell button: {e}"))?;
    let selected_cast_rows = game_data.clone();
    runtime
        .register_function(
            "__rs2b0t_spell_button_row",
            move |args: &[serde_json::Value]| {
                let spell = args.first().and_then(|v| v.as_str()).unwrap_or("");
                Ok(serde_json::json!(posted_spell_button_com(
                    spell,
                    selected_cast_rows.as_deref()
                )))
            },
        )
        .map_err(|e| format!("register spell button row: {e}"))?;
    runtime
        .register_function(
            "__rs2b0t_combat_style_row",
            |args: &[serde_json::Value]| {
                let style = args.first().and_then(|v| v.as_str()).unwrap_or("");
                Ok(resolve_combat_style(style))
            },
        )
        .map_err(|e| format!("register combat style row: {e}"))?;
    runtime
        .register_function(
            "__rs2b0t_retaliate_on_from_varp",
            |args: &[serde_json::Value]| {
                Ok(serde_json::json!(retaliate_on_from_varp(args.first())))
            },
        )
        .map_err(|e| format!("register retaliate varp helper: {e}"))?;
    runtime
        .register_function("__rs2b0t_player_face_base", |_: &[serde_json::Value]| {
            Ok(serde_json::json!(PLAYER_FACE_BASE))
        })
        .map_err(|e| format!("register player face base: {e}"))?;

    runtime
        .register_function("__rs2b0t_facing_player", |args: &[serde_json::Value]| {
            Ok(serde_json::json!(facing_player(args.first())))
        })
        .map_err(|e| format!("register player face helper: {e}"))?;
    crate::materialize::step_off_candidates_v8::install(runtime)?;
    runtime
        .register_function(
            "__rs2b0t_parse_interface_combat_style",
            |args: &[serde_json::Value]| {
                let label = args.first().and_then(|v| v.as_str()).unwrap_or("");
                Ok(serde_json::json!(interface_style(label)))
            },
        )
        .map_err(|e| format!("register combat style parser: {e}"))?;
    runtime
        .register_function(
            "__rs2b0t_resolve_combat_style_modes",
            |args: &[serde_json::Value]| {
                let style = args
                    .first()
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let offered_modes = args.get(1).unwrap_or(&serde_json::Value::Null);
                Ok(resolve_combat_style_modes(style, offered_modes))
            },
        )
        .map_err(|e| format!("register offered combat style resolver: {e}"))?;
    crate::compat::shop::configure(game_data.clone());
    crate::scene::selected_data::configure(game_data.clone());
    crate::compat::duel::configure(game_data.as_deref());
    runtime
        .register_function("__rs2b0t_duel", |args: &[serde_json::Value]| {
            Ok(crate::compat::duel::dispatch(
                args.first().unwrap_or(&serde_json::Value::Null),
            ))
        })
        .map_err(|e| format!("register duel: {e}"))?;
    let selected_autocast = game_data.clone();
    runtime
        .register_function("__rs2b0t_autocast", move |args: &[serde_json::Value]| {
            Ok(crate::compat::autocast::dispatch(
                selected_autocast.as_deref(),
                args.first().unwrap_or(&serde_json::Value::Null),
            ))
        })
        .map_err(|e| format!("register autocast: {e}"))?;
    let selected_prayer = game_data.clone();
    runtime
        .register_function("__rs2b0t_prayer", move |args: &[serde_json::Value]| {
            Ok(crate::compat::prayer::dispatch(
                selected_prayer.as_deref(),
                args.first().unwrap_or(&serde_json::Value::Null),
            ))
        })
        .map_err(|e| format!("register prayer: {e}"))?;
    let selected_special = game_data.clone();
    runtime
        .register_function("__rs2b0t_special", move |args: &[serde_json::Value]| {
            Ok(crate::compat::special::dispatch(
                selected_special.as_deref(),
                args.first().unwrap_or(&serde_json::Value::Null),
            ))
        })
        .map_err(|e| format!("register special: {e}"))?;
    runtime
        .register_function("__rs2b0t_quest_journal", |args: &[serde_json::Value]| {
            Ok(crate::compat::quest_journal::dispatch(
                args.first().unwrap_or(&serde_json::Value::Null),
            ))
        })
        .map_err(|e| format!("register quest journal: {e}"))?;
    let selected_clue = game_data.clone();
    runtime
        .register_function("__rs2b0t_clue", move |args: &[serde_json::Value]| {
            Ok(crate::compat::clue::dispatch(
                selected_clue.as_deref(),
                args.first().unwrap_or(&serde_json::Value::Null),
            ))
        })
        .map_err(|e| format!("register clue: {e}"))?;
    runtime
        .register_function("__rs2b0t_clue_paint", |_args: &[serde_json::Value]| {
            Ok(crate::compat::clue::dispatch(
                None,
                &serde_json::json!({ "op": "paint" }),
            ))
        })
        .map_err(|e| format!("register clue paint: {e}"))?;
    runtime
        .register_function("__rs2b0t_fire", move |args: &[serde_json::Value]| {
            Ok(crate::compat::fire::dispatch(
                args.first().unwrap_or(&serde_json::Value::Null),
            ))
        })
        .map_err(|e| format!("register fire: {e}"))?;
    runtime
        .register_function(
            "__rs2b0t_is_hostile_attacker",
            |args: &[serde_json::Value]| {
                let payload = args.first().unwrap_or(&serde_json::Value::Null);
                let as_i32 = |v: Option<&serde_json::Value>| {
                    v.and_then(|value| {
                        value
                            .as_i64()
                            .or_else(|| {
                                value.as_f64().and_then(|n| {
                                    (n.is_finite() && n.fract() == 0.0).then_some(n as i64)
                                })
                            })
                            .and_then(|n| i32::try_from(n).ok())
                    })
                };
                let Some(distance) = as_i32(payload.get("distance")) else {
                    return Ok(serde_json::Value::Bool(false));
                };
                let Some(max_distance) = as_i32(payload.get("maxDistance")) else {
                    return Ok(serde_json::Value::Bool(false));
                };
                let actions: Vec<&str> = payload
                    .get("actions")
                    .and_then(|v| v.as_array())
                    .map(|rows| rows.iter().filter_map(|row| row.as_str()).collect())
                    .unwrap_or_default();
                Ok(serde_json::Value::Bool(
                    script::content::is_hostile_attacker(
                        payload.get("name").and_then(|v| v.as_str()),
                        payload
                            .get("inCombat")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                        payload
                            .get("targetsAnotherPlayer")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                        distance,
                        &actions,
                        max_distance,
                    ),
                ))
            },
        )
        .map_err(|e| format!("register hostile attacker: {e}"))?;
    runtime
        .register_function("__rs2b0t_ent_npc_ids", |_args: &[serde_json::Value]| {
            Ok(serde_json::json!(api::ent::ENT_NPC_IDS))
        })
        .map_err(|e| format!("register ent npc ids: {e}"))?;
    runtime
        .register_function("__rs2b0t_machine_live", |args: &[serde_json::Value]| {
            let family = args.first().and_then(|v| v.as_str()).unwrap_or("");
            Ok(serde_json::Value::Bool(crate::machine::live(family)))
        })
        .map_err(|e| format!("register machine live: {e}"))?;
    runtime
        .register_function(
            "__rs2b0t_ent_life_ticks",
            |_args: &[serde_json::Value]| Ok(serde_json::json!(api::ent::ENT_LIFE_TICKS)),
        )
        .map_err(|e| format!("register ent life ticks: {e}"))?;
    runtime
        .register_function("__rs2b0t_is_ent_npc_id", |args: &[serde_json::Value]| {
            Ok(serde_json::Value::Bool(
                json_i32(args.first()).is_some_and(api::ent::is_ent_npc_id),
            ))
        })
        .map_err(|e| format!("register is ent npc id: {e}"))?;
    runtime
        .register_function(
            "__rs2b0t_ent_npc_on_tile",
            |args: &[serde_json::Value]| {
                let npcs = args
                    .first()
                    .and_then(serde_json::Value::as_array)
                    .map(|rows| {
                        rows.iter()
                            .filter_map(|row| {
                                Some((json_i32(row.get("id"))?, json_tile(row.get("tile"))?))
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                Ok(serde_json::Value::Bool(json_tile(args.get(1)).is_some_and(
                    |tile| script::ent::ent_npc_on_tile(npcs, tile),
                )))
            },
        )
        .map_err(|e| format!("register ent npc on tile: {e}"))?;
    runtime
        .register_function("__rs2b0t_canvas_begin", |_args: &[serde_json::Value]| {
            script::canvas::begin();
            Ok(serde_json::Value::Null)
        })
        .map_err(|e| format!("register canvas begin: {e}"))?;
    runtime
        .register_function("__rs2b0t_canvas_get", |args: &[serde_json::Value]| {
            let prop = args
                .first()
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            Ok(serde_json::Value::String(script::canvas::get_style(prop)))
        })
        .map_err(|e| format!("register canvas get: {e}"))?;
    runtime
        .register_function("__rs2b0t_canvas_get_num", |args: &[serde_json::Value]| {
            let prop = args
                .first()
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            Ok(serde_json::json!(script::canvas::get_number(prop)))
        })
        .map_err(|e| format!("register canvas get num: {e}"))?;
    runtime
        .register_function(
            "__rs2b0t_canvas_fill_gradient_id",
            |_args: &[serde_json::Value]| Ok(serde_json::json!(script::canvas::fill_gradient_id())),
        )
        .map_err(|e| format!("register canvas fill gradient id: {e}"))?;
    runtime
        .register_function(
            "__rs2b0t_canvas_measure_text",
            |args: &[serde_json::Value]| {
                let text = args
                    .first()
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                match script::canvas::measure_text(text) {
                    Ok(w) => Ok(serde_json::json!(w)),
                    Err(msg) => Err(rustyscript::Error::Runtime(msg.to_string())),
                }
            },
        )
        .map_err(|e| format!("register canvas measureText: {e}"))?;
    runtime
        .register_function(
            "__rs2b0t_canvas_onpaint_done",
            |args: &[serde_json::Value]| {
                let kind = args
                    .first()
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0);
                let msg = args.get(1).and_then(serde_json::Value::as_str);
                script::canvas::onpaint_done(kind, msg);
                Ok(serde_json::Value::Null)
            },
        )
        .map_err(|e| format!("register canvas onpaint done: {e}"))?;
    event_callbacks::install(runtime, frame_interest)
        .map_err(|error| format!("event callbacks: {error}"))?;
    tree_bot::install(runtime).map_err(|error| format!("tree bot: {error}"))?;
    crate::materialize::lineage_v8::eval::<()>(runtime, crate::shim::PRELUDE)
        .map_err(|e| format!("shim: {e}"))?;
    crate::materialize::lineage_v8::eval::<()>(runtime, INTERACT_CAPTURE_SCRIPT)
        .map_err(|e| format!("interact capture: {e}"))?;
    crate::materialize::run_policy_v8::install(runtime)
        .map_err(|e| format!("run-policy v8: {e}"))?;
    super::recovery_hints_v8::install(runtime).map_err(|e| format!("recovery hints v8: {e}"))?;
    crate::materialize::buyout_plan::install(runtime).map_err(|e| format!("buyout plan: {e}"))?;
    crate::materialize::supply_v8::install(runtime).map_err(|e| format!("supply v8: {e}"))?;
    crate::materialize::selected_facts_v8::install(runtime, loc_projection_interest)
        .map_err(|e| format!("selected facts v8: {e}"))?;
    crate::materialize::rune_routes_v8::install(runtime)
        .map_err(|e| format!("rune routes v8: {e}"))?;
    crate::materialize::quest_records_v8::install(runtime)
        .map_err(|e| format!("quest records v8: {e}"))?;
    crate::materialize::clue_logic_v8::install(runtime)
        .map_err(|e| format!("clue logic v8: {e}"))?;
    crate::materialize::line_of_sight::install(runtime)
        .map_err(|e| format!("line of sight: {e}"))?;
    crate::materialize::area::install(runtime).map_err(|e| format!("area: {e}"))?;
    crate::materialize::distance::install(runtime).map_err(|e| format!("distance: {e}"))?;
    crate::materialize::reach_query::install(runtime).map_err(|e| format!("reach query: {e}"))?;
    crate::materialize::melee_weapons_v8::install(runtime)
        .map_err(|e| format!("melee weapons v8: {e}"))?;
    crate::materialize::partner_trade_v8::install(runtime)
        .map_err(|e| format!("partner trade v8: {e}"))?;
    crate::materialize::canvas_tape::install(runtime).map_err(|e| format!("canvas tape: {e}"))?;
    crate::materialize::paint_chrome::install(runtime).map_err(|e| format!("paint chrome: {e}"))?;
    crate::materialize::paint_jive::install(runtime).map_err(|e| format!("paint jive: {e}"))?;
    crate::materialize::callback_v8::install_ops(runtime)
        .map_err(|e| format!("callback ops: {e}"))?;
    crate::materialize::entities_v8::install(runtime).map_err(|e| format!("entities v8: {e}"))?;
    crate::materialize::chatbox_v8::install(runtime).map_err(|e| format!("chatbox v8: {e}"))?;
    crate::materialize::gathering_v8::install(runtime)
        .map_err(|e| format!("gathering locations v8: {e}"))?;
    crate::materialize::gather_catalog_v8::install(runtime)
        .map_err(|e| format!("gather catalog v8: {e}"))?;
    crate::materialize::walk_destinations_v8::install(runtime)
        .map_err(|e| format!("walk destinations v8: {e}"))?;
    crate::materialize::skills_v8::install(runtime).map_err(|e| format!("skills v8: {e}"))?;
    crate::materialize::inventory_v8::install(runtime).map_err(|e| format!("inventory v8: {e}"))?;
    crate::materialize::shop_ops_v8::install(runtime).map_err(|e| format!("shop ops v8: {e}"))?;
    crate::materialize::tools_v8::install(runtime).map_err(|e| format!("tools v8: {e}"))?;
    crate::materialize::boost_potions_v8::install(runtime)
        .map_err(|e| format!("boost potions v8: {e}"))?;
    crate::materialize::cake_stall_v8::install(runtime)
        .map_err(|e| format!("cake stall v8: {e}"))?;
    crate::materialize::targets_v8::install(runtime).map_err(|e| format!("targets v8: {e}"))?;
    crate::materialize::fire_v8::install(runtime).map_err(|e| format!("fire v8: {e}"))?;
    crate::materialize::walk_opening_v8::install(runtime)
        .map_err(|e| format!("walk opening v8: {e}"))?;
    crate::materialize::combat_style_v8::install(runtime)
        .map_err(|e| format!("combat style v8: {e}"))?;
    crate::materialize::machine_v8::install(runtime).map_err(|e| format!("machine v8: {e}"))?;
    crate::scene::bank_select::install(std::sync::Arc::clone(&named_banks));
    crate::materialize::bank_locations_v8::install(runtime)?;
    crate::materialize::bank_tasks_v8::install(runtime)
        .map_err(|e| format!("bank tasks v8: {e}"))?;
    crate::materialize::bank_backpack_v8::install(runtime)
        .map_err(|e| format!("bank backpack v8: {e}"))?;
    crate::materialize::bank_quest_junk_v8::install(runtime)
        .map_err(|e| format!("bank quest junk v8: {e}"))?;
    crate::materialize::hunt_v8::install(runtime).map_err(|e| format!("hunt v8: {e}"))?;
    crate::materialize::dialog_v8::install(runtime).map_err(|e| format!("dialog v8: {e}"))?;
    crate::runtime::lifecycle_v8::install(runtime, local_state)
        .map_err(|e| format!("runtime lifecycle v8: {e}"))?;
    crate::runtime::activity_v8::install(runtime).map_err(|e| format!("activity v8: {e}"))?;
    let content_json =
        crate::shim::content_json(game_data.as_deref()).map_err(|e| format!("content: {e:?}"))?;
    let content = format!("globalThis.__rs2b0t_host.content = {content_json};");
    crate::materialize::lineage_v8::eval::<()>(runtime, content.as_str())
        .map_err(|e| format!("content: {e}"))?;
    let bot = rustyscript::Module::new(crate::shim::BOT_MODULE, source);
    let main = main_module(checked.shape());
    // Side modules load in order, so the shim modules (which the bot imports)
    // must precede the bot's own module.
    let mut side = crate::shim::shim_modules();
    let siblings: Vec<(String, String)> = siblings
        .iter()
        .map(|(url, src)| (url.clone(), crate::shim::remap_catalog_imports(src)))
        .collect();
    for (url, src) in &siblings {
        side.push(rustyscript::Module::new(url, src));
    }
    side.push(bot);
    // Keep gated modules if the bot, its siblings, or the shape main module
    // imports them. The main module is analyzed as a root but is not supplied
    // to `load_modules`, which loads it separately.
    side.push(rustyscript::Module::new(
        crate::shim::MAIN_MODULE,
        main.contents(),
    ));
    crate::shim::filter_gated_modules_for_card(
        &mut side,
        siblings
            .iter()
            .map(|(url, _)| url.as_str())
            .chain(std::iter::once(crate::shim::BOT_MODULE))
            .chain(std::iter::once(crate::shim::MAIN_MODULE)),
        card_name,
    );
    side.pop();
    let side: Vec<&rustyscript::Module> = side.iter().collect();
    // Loading evaluates the modules, so a missing `tick`/default
    // export, an unresolvable import, or a syntax error surfaces
    // here, before any tick runs.
    crate::materialize::lineage_v8::load_modules(runtime, &main, side)
        .map_err(|e| format!("load: {e}"))?;
    Ok(())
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
  // serde_v8 cannot deserialize a Proxy as an array. Take the real,
  // instrumented backing array only after detaching it from the host queue.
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

/// Compat wrapper: `create()` the bot instance, then the shared compat
/// runner (the method invokers the isolate thread drives). The
/// instance is exposed as `__rs_bot` for probe read-back and the
/// EventSignal/ignoredRandoms host read (same global the class shape
/// uses).
const COMPAT_MAIN: &str = r#"
import bot from './bot.js';
const inst = (bot && typeof bot.create === 'function') ? bot.create() : (bot || null);
globalThis.__rs_bot = inst;
"#;

/// Compat class wrapper: instantiate the default-export
/// `LoopingBot`/`TaskBot`/`TreeBot` subclass, then the shared compat
/// runner. The instance is exposed as `__rs_bot` for probe read-back.
const COMPAT_CLASS_MAIN: &str = r#"
import bot from './bot.js';
const inst = new bot();
globalThis.__rs_bot = inst;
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
fn main_module(shape: LoadShape) -> rustyscript::Module {
    match shape {
        LoadShape::CompatDefineBot => rustyscript::Module::new(
            crate::shim::MAIN_MODULE,
            format!("{COMPAT_MAIN}{COMPAT_RUNNER}"),
        ),
        LoadShape::CompatClass => rustyscript::Module::new(
            crate::shim::MAIN_MODULE,
            format!("{COMPAT_CLASS_MAIN}{COMPAT_RUNNER}"),
        ),
        LoadShape::Reject => unreachable!("a checked load is never Reject"),
    }
}

#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn main_module_for_import_gate_test(shape: LoadShape) -> rustyscript::Module {
    main_module(shape)
}
