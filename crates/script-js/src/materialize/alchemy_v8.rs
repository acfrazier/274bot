//! Alchemy settings and inventory selection over the selected cache object table.

use super::{callback_v8 as cb, value_v8};
use crate::scene::selected_data::{self, GAME_DATA_UNAVAILABLE};
use api::game_data::{GameItem, SelectedGameData};
use serde::Serialize;
use std::cmp::Ordering;

type Value<'s> = v8::Local<'s, v8::Value>;
type Args<'s> = v8::FunctionCallbackArguments<'s>;

// Level and rune requirements: skill_magic/configs/magic_spells.dbrow:165–179.
// UI estimates use the engine's rate (skill_magic/scripts/spells/alchemy.rs2:24–28,60–64).
const HIGH: Spell = Spell {
    key: "High",
    name: "High Level Alchemy",
    level: 55,
    rate: 0.6,
    fire_runes: 5,
};
const LOW: Spell = Spell {
    key: "Low",
    name: "Low Level Alchemy",
    level: 21,
    rate: 0.4,
    fire_runes: 3,
};
const CUSTOM: &str = "custom";

#[derive(Serialize)]
struct Spell {
    key: &'static str,
    name: &'static str,
    level: i32,
    rate: f64,
    #[serde(skip)]
    fire_runes: i32,
}

// The card's choices and disambiguating labels, not a copied item/cost table.
// rs2b0t src/bot/api/magic/alchemy.ts:51–92,147–159.
const FODDER: &[(&str, Option<&str>)] = &[
    ("maple_longbow", None),
    ("yew_longbow", None),
    ("magic_longbow", None),
    ("steel_platebody", None),
    ("steel_platelegs", None),
    ("steel_2h_sword", None),
    ("black_platebody", None),
    ("mithril_platebody", None),
    ("mithril_platelegs", None),
    ("mithril_kiteshield", None),
    ("mithril_2h_sword", None),
    ("adamant_platebody", None),
    ("adamant_platelegs", None),
    ("adamant_kiteshield", None),
    ("adamant_2h_sword", None),
    ("rune_platebody", None),
    ("rune_platelegs", None),
    ("rune_plateskirt", None),
    ("rune_kiteshield", None),
    ("rune_chainbody", None),
    ("rune_full_helm", None),
    ("rune_sq_shield", None),
    ("rune_scimitar", None),
    ("rune_2h_sword", None),
    ("dragonhide_body", Some("Green d'hide body")),
    ("blue_dragonhide_body", Some("Blue d'hide body")),
    ("red_dragonhide_body", Some("Red d'hide body")),
    ("black_dragonhide_body", Some("Black d'hide body")),
    ("dragonhide_chaps", Some("Green d'hide chaps")),
    ("blue_dragonhide_chaps", Some("Blue d'hide chaps")),
    ("red_dragonhide_chaps", Some("Red d'hide chaps")),
    ("black_dragonhide_chaps", Some("Black d'hide chaps")),
    ("battlestaff", None),
    ("air_battlestaff", None),
    ("water_battlestaff", None),
    ("earth_battlestaff", None),
    ("fire_battlestaff", None),
];
const DEFAULT: &[&str] = &[
    "black_dragonhide_body",
    "red_dragonhide_body",
    "blue_dragonhide_body",
    "dragonhide_body",
    "black_dragonhide_chaps",
    "red_dragonhide_chaps",
    "blue_dragonhide_chaps",
    "dragonhide_chaps",
    "magic_longbow",
    "steel_platebody",
    "yew_longbow",
];

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AlchItem<'a> {
    key: &'a str,
    id: i32,
    name: &'a str,
    label: &'a str,
    alch_value: f64,
    #[serde(skip)]
    cost: i32,
}

impl<'a> AlchItem<'a> {
    fn new(item: &'a GameItem, label: Option<&'a str>) -> Option<Self> {
        let name = item.name.as_deref()?;
        Some(Self {
            key: item.alias.as_deref()?,
            id: item.id,
            name,
            label: label.unwrap_or(name),
            alch_value: value(f64::from(item.cost), HIGH.rate),
            cost: item.cost,
        })
    }

    fn revalue(&mut self, rate: f64) {
        self.alch_value = value(f64::from(self.cost), rate);
    }
}

fn value(cost: f64, rate: f64) -> f64 {
    (cost * rate).floor()
}

fn richest_first(a: &AlchItem<'_>, b: &AlchItem<'_>) -> Ordering {
    let lower = |c: u8| c.to_ascii_lowercase();
    b.alch_value
        .total_cmp(&a.alch_value)
        .then_with(|| a.label.bytes().map(lower).cmp(b.label.bytes().map(lower)))
}

fn stock_row<'a>(
    data: &'a SelectedGameData,
    key: &str,
    label: Option<&'static str>,
) -> Option<AlchItem<'a>> {
    data.item_by_alias(key)
        .and_then(|item| AlchItem::new(item, label))
}

fn stock(data: &SelectedGameData) -> impl Iterator<Item = AlchItem<'_>> {
    FODDER
        .iter()
        .filter_map(move |&(key, label)| stock_row(data, key, label))
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c == '_' || c.is_whitespace())
        .filter(|word| !word.is_empty())
}

fn phrase_matches(text: &str, value: &str) -> bool {
    let mut wanted = words(text);
    for word in words(value) {
        if !wanted.next().is_some_and(|w| w.eq_ignore_ascii_case(word)) {
            return false;
        }
    }
    wanted.next().is_none()
}

fn alias_matches(item: &GameItem, text: &str) -> bool {
    item.alias
        .as_deref()
        .is_some_and(|alias| phrase_matches(text, alias))
}

fn name_matches(item: &GameItem, text: &str) -> bool {
    item.name
        .as_deref()
        .is_some_and(|name| phrase_matches(text, name))
}

fn fodder_label(item: &GameItem) -> Option<&'static str> {
    FODDER
        .iter()
        .find(|(key, _)| Some(*key) == item.alias.as_deref())
        .and_then(|(_, label)| *label)
}

fn catalog_item<'a>(data: &'a SelectedGameData, text: &str) -> Option<AlchItem<'a>> {
    let items = data.items();
    let item = match items.iter().find(|item| alias_matches(item, text)) {
        Some(item) => item,
        None => items.iter().find(|item| name_matches(item, text))?,
    };
    AlchItem::new(item, fodder_label(item))
}

fn custom_item<'a>(data: &'a SelectedGameData, text: &str) -> Option<AlchItem<'a>> {
    words(text).next()?;
    stock(data)
        .find(|item| phrase_matches(text, item.key) || phrase_matches(text, item.label))
        .or_else(|| catalog_item(data, text))
}

#[derive(Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
struct Constants<'a> {
    high_alch_rate: f64,
    low_alch_rate: f64,
    high_alch_level: i32,
    low_alch_level: i32,
    high_alch_fires: i32,
    low_alch_fires: i32,
    high_alch_spell: &'static str,
    low_alch_spell: &'static str,
    spell_high: &'static str,
    spell_low: &'static str,
    alch_fodder_objs: Vec<&'static str>,
    custom_alch_key: &'static str,
    default_alch_items: &'static [&'static str],
    alch_items: Vec<AlchItem<'a>>,
}

fn materialize<'s, T: Serialize + ?Sized>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &T,
) -> cb::JsResult<'s, Value<'s>> {
    value_v8::to_v8(scope, value).map_err(|err| cb::type_error(scope, &err.to_string()))
}

fn array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: Value<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Array>> {
    v8::Local::try_from(value).map_err(|_| cb::type_error(scope, "expected alchemy items array"))
}

fn is_wanted(keys: &[String], value: &str) -> bool {
    keys.iter()
        .any(|key| key.trim().eq_ignore_ascii_case(value))
}

fn selected_items<'a>(
    data: &'a SelectedGameData,
    keys: &[String],
    custom: &str,
    rate: f64,
) -> Vec<AlchItem<'a>> {
    let mut rows: Vec<_> = stock(data)
        .filter(|item| is_wanted(keys, item.key))
        .collect();
    if is_wanted(keys, CUSTOM) {
        if let Some(item) = custom_item(data, custom) {
            if !rows.iter().any(|row| row.id == item.id) {
                rows.push(item);
            }
        }
    } else if rows.is_empty() {
        rows.extend(stock(data).filter(|item| DEFAULT.contains(&item.key)));
    }
    rows.sort_by(richest_first);
    for row in &mut rows {
        row.revalue(rate);
    }
    rows
}

fn constants<'s>(scope: &mut v8::PinScope<'s, '_>) -> cb::JsResult<'s, Value<'s>> {
    let data = selected_data::selected_data();
    let mut rows: Vec<_> = data.as_deref().into_iter().flat_map(stock).collect();
    rows.sort_by(richest_first);
    materialize(
        scope,
        &Constants {
            high_alch_rate: HIGH.rate,
            low_alch_rate: LOW.rate,
            high_alch_level: HIGH.level,
            low_alch_level: LOW.level,
            high_alch_fires: HIGH.fire_runes,
            low_alch_fires: LOW.fire_runes,
            high_alch_spell: HIGH.name,
            low_alch_spell: LOW.name,
            spell_high: HIGH.key,
            spell_low: LOW.key,
            alch_fodder_objs: FODDER.iter().map(|(key, _)| *key).collect(),
            custom_alch_key: CUSTOM,
            default_alch_items: DEFAULT,
            alch_items: rows,
        },
    )
}

fn spell_by_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: Value<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    let wanted = cb::to_string(scope, name)?.trim().to_ascii_lowercase();
    let spell = if matches!(wanted.as_str(), "low" | "low level alchemy" | "lowalch") {
        &LOW
    } else {
        &HIGH
    };
    materialize(scope, spell)
}

fn custom_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &Args<'s>,
    data: &SelectedGameData,
) -> cb::JsResult<'s, Value<'s>> {
    let text = cb::to_string(scope, args.get(1))?;
    let rate = cb::number(scope, args.get(2))?;
    let item = custom_item(data, &text).map(|mut item| {
        item.revalue(rate);
        item
    });
    materialize(scope, &item)
}

fn key_lookup<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &Args<'s>,
    data: &SelectedGameData,
) -> cb::JsResult<'s, Value<'s>> {
    let key = cb::to_string(scope, args.get(1))?;
    let item = stock(data).find(|row| row.key.eq_ignore_ascii_case(key.trim()));
    materialize(scope, &item)
}

fn read_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: Value<'s>,
) -> cb::JsResult<'s, Vec<String>> {
    let keys = array(scope, list)?;
    let mut wanted = Vec::with_capacity(keys.length() as usize);
    for index in 0..keys.length() {
        let key = cb::get_index(scope, keys.into(), index)?;
        wanted.push(cb::to_string(scope, key)?);
    }
    Ok(wanted)
}

fn selected_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &Args<'s>,
    data: &SelectedGameData,
) -> cb::JsResult<'s, Value<'s>> {
    let wanted = read_keys(scope, args.get(1))?;
    let text = cb::to_string(scope, args.get(2))?;
    let rate = cb::number(scope, args.get(3))?;
    materialize(scope, &selected_items(data, &wanted, &text, rate))
}

fn stock_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &Args<'s>,
    operation: i32,
) -> cb::JsResult<'s, Value<'s>> {
    let data =
        selected_data::selected_data().ok_or_else(|| cb::not_impl(scope, GAME_DATA_UNAVAILABLE))?;
    match operation {
        3 => custom_op(scope, args, &data),
        4 => key_lookup(scope, args, &data),
        _ => selected_op(scope, args, &data),
    }
}

fn first_missing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &Args<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    let items = array(scope, args.get(1))?;
    let empty = args.get(2);
    for index in 0..items.length() {
        let item = cb::get_index(scope, items.into(), index)?;
        let key = cb::get(scope, item, "key")?;
        let has = cb::call_method(scope, empty, "has", &[key], "empty.has")?;
        if !cb::truthy(scope, has) {
            return Ok(item);
        }
    }
    Ok(v8::null(scope).into())
}

fn alchemy_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &Args<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    let operation = args.get(0);
    if !operation.is_int32() {
        return Err(cb::not_impl(scope, "alchemy operation"));
    }
    match operation.int32_value(scope) {
        Some(0) => constants(scope),
        Some(1) => spell_by_name(scope, args.get(1)),
        Some(2) => {
            let cost = cb::number(scope, args.get(1))?;
            let rate = cb::number(scope, args.get(2))?;
            Ok(cb::num(scope, value(cost, rate)))
        }
        Some(operation @ 3..=5) => stock_op(scope, args, operation),
        Some(6) => first_missing(scope, args),
        _ => Err(cb::not_impl(scope, "alchemy operation")),
    }
}

pub(crate) fn alchemy<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    let result = alchemy_result(scope, &args);
    cb::finish(scope, rv, result);
}
