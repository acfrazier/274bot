use super::inventory::{
    eq_name, equip_has_name, food_forms, is_food_name, name_count, needs_shield, real_slot,
    slotted, slotted_has_name,
};
use super::replies::{i32_of, strings};
use super::scene::BankObservation;
use super::{AMMO_WITHDRAW, ESCAPE_STOCK, RUNE_BUFFER, RUNE_CASTS, SHIELD};
use crate::hunt::fight::{Area, SiteBox, Tile};
use serde_json::Value;

#[derive(Clone, Debug)]
pub(super) struct KeyItem {
    pub(super) id: i32,
    pub(super) name: String,
}

#[derive(Clone, Debug)]
pub(super) struct NamedCount {
    pub(super) name: String,
    pub(super) count: i32,
}

#[derive(Clone, Debug)]
pub(super) struct FlaskPlan {
    pub(super) name: String,
    pub(super) want: i32,
    pub(super) doses: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct BankProj {
    pub(super) bank: Option<Tile>,
    pub(super) key_item: Option<KeyItem>,
    pub(super) area: Area,
    pub(super) coins: Option<i32>,
    pub(super) fire_at_range: bool,
    pub(super) withdraw_food: bool,
    pub(super) heal_to: f64,
    pub(super) wear: Vec<String>,
    pub(super) carry: Vec<String>,
    pub(super) has_pick_weapon: bool,
    pub(super) food_name: String,
    pub(super) food_want: i32,
    pub(super) style: String,
    pub(super) weapon: String,
    pub(super) ammo: String,
    pub(super) ammo_want: i32,
    pub(super) spell: String,
    pub(super) keep_extra: Vec<String>,
    /// Frozen `BankOpts.runeCasts` / `runeBuffer` / `escapeStock`.
    pub(super) rune_casts: i32,
    pub(super) rune_buffer: i32,
    pub(super) escape_stock: i32,
    pub(super) escape_id: String,
    pub(super) flasks: Vec<FlaskPlan>,
    pub(super) target: String,
    /// Frozen `acquireKey`'s bank stop: deposit, the key, the gear, food
    /// only for a Velrak fetch, close, wear. No pick, supplies, heal or
    /// trip count.
    pub(super) acquire: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KeyArm {
    Skip,
    Held,
    Bank,
    Fetch,
    Opaque,
    Nameless,
}

/// One deposit-leftover name the ready check watches for. `noted_only`
/// marks a name whose unnoted form is kept (frozen `depositLoot` deposits
/// every noted item by id even when its name is kept): only a noted row
/// still held blocks readiness, so restocked unnoted food does not.
#[derive(Clone, Debug)]
pub(super) struct Junk {
    pub(super) name: String,
    pub(super) noted_only: bool,
}

#[derive(Clone, Debug)]
pub(super) struct Plan {
    pub(super) key: KeyArm,
    pub(super) key_id: i32,
    pub(super) key_name: String,
    pub(super) shield_seen: bool,
    pub(super) needs_shield: bool,
    pub(super) food_seen: bool,
    pub(super) food_owed: bool,
    pub(super) junk: Vec<Junk>,
}
pub(super) fn opt_i32(input: &Value, key: &str) -> Option<i32> {
    input
        .get(key)
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
}

/// Frozen `[...(opts.potions ?? []).map(asFlask), ...(opts.flasks ?? [])]`.
pub(super) fn parse_flasks(input: &Value) -> Vec<FlaskPlan> {
    array_rows(input, "potions")
        .iter()
        .map(potion_plan)
        .chain(array_rows(input, "flasks").iter().map(flask_plan))
        .filter(|plan| !plan.name.is_empty())
        .collect()
}

/// The posted rows under one key, as owned values.
fn array_rows(input: &Value, key: &str) -> Vec<Value> {
    input
        .get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// One `potions` row: its dose forms live under `potion`.
fn potion_plan(plan: &Value) -> FlaskPlan {
    FlaskPlan {
        name: string_field(plan, "flask"),
        want: opt_i32(plan, "want").unwrap_or(0),
        doses: plan
            .get("potion")
            .map(|p| strings(p, "doses"))
            .unwrap_or_default(),
    }
}

/// One `flasks` row: its dose forms live under `doses`.
fn flask_plan(plan: &Value) -> FlaskPlan {
    FlaskPlan {
        name: string_field(plan, "flask"),
        want: opt_i32(plan, "want").unwrap_or(0),
        doses: strings(plan, "doses"),
    }
}

/// A posted string, empty when absent.
fn string_field(input: &Value, key: &str) -> String {
    input
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

pub(super) fn parse_boxes(input: &Value) -> Vec<SiteBox> {
    input
        .get("boxes")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().map(site_box).collect())
        .unwrap_or_default()
}

/// One posted box row.
fn site_box(row: &Value) -> SiteBox {
    SiteBox {
        min_x: i32_of(row.get("minX")),
        max_x: i32_of(row.get("maxX")),
        min_z: i32_of(row.get("minZ")),
        max_z: i32_of(row.get("maxZ")),
        level: i32_of(row.get("level")),
    }
}

pub(super) fn parse_tile(v: Option<&Value>) -> Option<Tile> {
    let v = v?;
    if v.is_null() {
        return None;
    }
    Some(Tile {
        x: i32_of(v.get("x")),
        z: i32_of(v.get("z")),
        level: i32_of(v.get("level")),
    })
}

pub(super) fn parse_proj(input: &Value) -> BankProj {
    let (rune_casts, rune_buffer, escape_stock) = rune_fields(input);
    BankProj {
        bank: parse_tile(input.get("bank")),
        key_item: parse_key_item(input),
        area: Area::of(parse_boxes(input)),
        coins: opt_i32(input, "coins"),
        fire_at_range: bool_field(input, "fireAtRange"),
        withdraw_food: bool_field(input, "withdrawFood"),
        heal_to: input.get("healTo").and_then(Value::as_f64).unwrap_or(0.9),
        wear: strings(input, "wear"),
        carry: strings(input, "carry"),
        has_pick_weapon: bool_field(input, "hasPickWeapon"),
        food_name: string_field(input, "foodName"),
        food_want: i32_of(input.get("foodWant")),
        style: string_field(input, "style"),
        weapon: string_field(input, "weapon"),
        ammo: string_field(input, "ammo"),
        // Frozen `BankOpts.ammo` is the withdraw count; the ammo's name is
        // the host's `ammoName()`.
        ammo_want: opt_i32(input, "ammo").unwrap_or(AMMO_WITHDRAW),
        spell: string_field(input, "spell"),
        keep_extra: strings(input, "keepExtra"),
        rune_casts,
        rune_buffer,
        escape_stock,
        escape_id: string_field(input, "escapeTeleportId"),
        flasks: parse_flasks(input),
        target: string_field(input, "target"),
        acquire: bool_field(input, "acquire"),
    }
}

/// A posted boolean flag, true only when posted as `true`.
fn bool_field(input: &Value, key: &str) -> bool {
    input.get(key).and_then(Value::as_bool) == Some(true)
}

/// The posted key item, absent when the card carries none.
fn parse_key_item(input: &Value) -> Option<KeyItem> {
    match input.get("keyItem") {
        None | Some(Value::Null) => None,
        Some(item) => Some(KeyItem {
            id: i32_of(item.get("id")),
            name: string_field(item, "name"),
        }),
    }
}

/// The rune and escape-stock counts the card posts, each at its frozen
/// default when absent.
fn rune_fields(input: &Value) -> (i32, i32, i32) {
    (
        opt_i32(input, "runeCasts").unwrap_or(RUNE_CASTS),
        opt_i32(input, "runeBuffer").unwrap_or(RUNE_BUFFER),
        opt_i32(input, "escapeStock").unwrap_or(ESCAPE_STOCK),
    )
}

/// Names of the worn items (frozen `wieldedNames()`).
pub(super) fn wielded(obs: &BankObservation) -> Vec<String> {
    obs.equipment
        .iter()
        .filter(|row| row.count > 0)
        .map(|row| row.name.clone())
        .collect()
}

/// The spell's remaining per-cast rune costs with the worn staves.
pub(super) fn cast_costs(proj: &BankProj, obs: &BankObservation) -> Option<Vec<NamedCount>> {
    let costs = crate::hunt::scene::selected_data()?.runes_per_cast(&proj.spell, &wielded(obs))?;
    Some(
        costs
            .into_iter()
            .map(|cost| NamedCount {
                name: cost.rune,
                count: cost.count,
            })
            .collect(),
    )
}

/// Frozen `runeWithdrawList(spell, wielded, runeCasts)` each topped by the
/// buffer: the targets a mage trip withdraws to.
pub(super) fn rune_targets(proj: &BankProj, obs: &BankObservation) -> Vec<NamedCount> {
    if !proj.style.eq_ignore_ascii_case("mage") {
        return Vec::new();
    }
    cast_costs(proj, obs)
        .unwrap_or_default()
        .into_iter()
        .map(|cost| NamedCount {
            name: cost.name,
            count: cost.count.saturating_mul(proj.rune_casts) + proj.rune_buffer,
        })
        .collect()
}

/// Frozen `castsLeft(h)`.
pub(super) fn casts_left(proj: &BankProj, obs: &BankObservation) -> f64 {
    let Some(costs) = cast_costs(proj, obs) else {
        return 0.0;
    };
    let held = slotted(obs).cloned().collect::<Vec<_>>();
    costs
        .iter()
        .map(|cost| (name_count(&held, &cost.name) as f64 / cost.count as f64).floor())
        .fold(f64::INFINITY, f64::min)
}

/// The site's escape teleport: its label, level and per-cast runes.
pub(super) fn escape_fact(proj: &BankProj) -> Option<crate::escape_runes::EscapeRunesFact> {
    crate::escape_runes::escape_runes_for_optional(
        crate::hunt::scene::selected_data().as_deref(),
        &proj.escape_id,
    )
    .ok()
}

/// Frozen `count * (escapeStock + 1)` per escape rune.
pub(super) fn escape_targets(proj: &BankProj) -> Vec<NamedCount> {
    match escape_fact(proj) {
        Some(esc) => esc
            .runes
            .into_iter()
            .map(|rune| named_rune(rune, proj.escape_stock))
            .collect(),
        None => Vec::new(),
    }
}

/// One escape rune at the card's stack depth.
fn named_rune(rune: crate::escape_runes::RuneCost, stock: i32) -> NamedCount {
    NamedCount {
        name: rune.rune,
        count: rune.count.saturating_mul(stock + 1),
    }
}

pub(super) fn classify_key(obs: &BankObservation, item: &KeyItem) -> KeyArm {
    let on_side = obs
        .bank_side
        .iter()
        .any(|row| row.id == item.id && row.count > 0);
    let on_inv = slotted(obs).any(|row| row.id == item.id);
    if on_side || on_inv {
        return KeyArm::Held;
    }
    let fallback = obs
        .inv
        .iter()
        .any(|row| row.id == item.id && row.count > 0 && !real_slot(row));
    if let Some(row) = obs
        .bank
        .iter()
        .find(|row| row.id == item.id && row.count > 0)
    {
        if row.name.trim().is_empty() {
            return KeyArm::Nameless;
        }
        return KeyArm::Bank;
    }
    if fallback {
        KeyArm::Opaque
    } else {
        KeyArm::Fetch
    }
}

pub(super) fn shield_seen(obs: &BankObservation) -> bool {
    equip_has_name(obs, SHIELD)
        || obs
            .bank_side
            .iter()
            .any(|row| row.count > 0 && eq_name(&row.name, SHIELD))
        || obs
            .bank
            .iter()
            .any(|row| row.count > 0 && eq_name(&row.name, SHIELD))
        || slotted_has_name(obs, SHIELD)
}

pub(super) fn food_seen(obs: &BankObservation, forms: &[String]) -> bool {
    obs.bank
        .iter()
        .chain(obs.bank_side.iter())
        .chain(slotted(obs))
        .any(|row| row.count > 0 && is_food_name(&row.name, forms))
}

pub(super) fn keep_names(proj: &BankProj, obs: &BankObservation) -> Vec<String> {
    let mut keep = food_forms(&proj.food_name);
    if needs_shield(proj) {
        keep.push(SHIELD.to_string());
    }
    if let Some(item) = &proj.key_item {
        if !item.name.is_empty() {
            keep.push(item.name.clone());
        }
        keep.extend(key_item_names(obs, item));
    }
    if proj.coins.is_some() {
        keep.push("Coins".to_string());
    }
    keep.extend(gear_keeps(proj));
    keep.extend(rune_keeps(proj, obs));
    keep.extend(proj.keep_extra.iter().cloned());
    for name in proj.wear.iter().chain(proj.carry.iter()) {
        if !name.is_empty() {
            keep.push(name.clone());
        }
    }
    // Flask dose forms are not kept here: the card's own `keepExtra` names
    // the dose forms it keeps (frozen `potionKeepNames`), so a part-used
    // flask the card does not keep deposits and the flask stage draws the
    // full form. Keeping every dose form here would strand the partial.
    keep
}

/// The key item's display name where the bank or inventory shows one.
fn key_item_names(obs: &BankObservation, item: &KeyItem) -> Vec<String> {
    obs.bank
        .iter()
        .chain(obs.bank_side.iter())
        .chain(obs.inv.iter())
        .filter(|row| row.id == item.id && !row.name.is_empty())
        .map(|row| row.name.clone())
        .collect()
}

/// The gear names the plan keeps: weapon, and range ammo when posted.
fn gear_keeps(proj: &BankProj) -> Vec<String> {
    let mut keep = Vec::new();
    if !proj.weapon.is_empty() {
        keep.push(proj.weapon.clone());
    }
    if proj.style.eq_ignore_ascii_case("range") && !proj.ammo.is_empty() {
        keep.push(proj.ammo.clone());
    }
    keep
}

/// The rune and escape-rune names the plan keeps.
fn rune_keeps(proj: &BankProj, obs: &BankObservation) -> Vec<String> {
    rune_targets(proj, obs)
        .into_iter()
        .chain(escape_targets(proj))
        .map(|rune| rune.name)
        .collect()
}

pub(super) fn kept(keep: &[String], name: &str) -> bool {
    keep.iter().any(|item| eq_name(item, name))
}

pub(super) fn capture_plan(proj: &BankProj, obs: &BankObservation) -> Plan {
    let forms = food_forms(&proj.food_name);
    let key = match &proj.key_item {
        None => KeyArm::Skip,
        Some(item) => classify_key(obs, item),
    };
    let keep = keep_names(proj, obs);
    let mut junk: Vec<Junk> = Vec::new();
    for row in &obs.bank_side {
        if row.name.is_empty() || row.count <= 0 {
            continue;
        }
        // Frozen `depositLoot`: noted items deposit by id even when the
        // name is kept; everything not kept deposits by name.
        let is_kept = kept(&keep, &row.name);
        if !row.noted && is_kept {
            continue;
        }
        let noted_only = row.noted && is_kept;
        match junk
            .iter_mut()
            .find(|entry| eq_name(&entry.name, &row.name))
        {
            Some(entry) => entry.noted_only &= noted_only,
            None => junk.push(Junk {
                name: row.name.clone(),
                noted_only,
            }),
        }
    }
    let seen_food = food_seen(obs, &forms);
    Plan {
        key,
        key_id: proj.key_item.as_ref().map(|item| item.id).unwrap_or(0),
        key_name: proj
            .key_item
            .as_ref()
            .map(|item| item.name.clone())
            .unwrap_or_default(),
        shield_seen: shield_seen(obs),
        needs_shield: needs_shield(proj),
        food_seen: seen_food,
        food_owed: proj.withdraw_food && seen_food,
        junk,
    }
}
