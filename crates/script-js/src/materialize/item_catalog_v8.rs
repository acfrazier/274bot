//! Typed materialization of catalog item facts and skill-eligible selection.

use super::callback_v8::{self as cb, JsResult};
use crate::runtime::v8_runtime::Runtime;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_eligible_items", eligible_items)?;
    cb::install(runtime, "__rs2b0t_item_catalog", item_catalog)
}

// The six unstrung/strung pairs have the same IDs in the 274, 289 and 377
// packs (content/pack/obj.pack:1674–1703).
const AMULETS: [(&str, i32, i32); 6] = [
    ("Gold amulet", 1673, 1692),
    ("Sapphire amulet", 1675, 1694),
    ("Emerald amulet", 1677, 1696),
    ("Ruby amulet", 1679, 1698),
    ("Diamond amulet", 1681, 1700),
    ("Dragonstone amulet", 1683, 1702),
];

// content/pack/obj.pack:1742–1746,2506–2510.
const TANNED_LEATHER: [(&str, i32); 6] = [
    ("soft", 1741),
    ("hard", 1743),
    ("green", 1745),
    ("blue", 2505),
    ("red", 2507),
    ("black", 2509),
];

// content/pack/obj.pack:222–248,2153 (ordering: potionSecondaries.ts:10–21).
const POTION_SECONDARIES: [(&str, &str, i32); 10] = [
    ("toads legs", "Toad's legs", 2152),
    ("eye of newt", "Eye of newt", 221),
    ("red spiders eggs", "Red spiders' eggs", 223),
    ("limpwurt root", "Limpwurt root", 225),
    ("snape grass", "Snape grass", 231),
    ("unicorn horn dust", "Unicorn horn dust", 235),
    ("white berries", "White berries", 239),
    ("dragon scale dust", "Dragon scale dust", 241),
    ("wine of zamorak", "Wine of zamorak", 245),
    ("jangerberries", "Jangerberries", 247),
];

// Clean herb and unfinished potion pairs (289 content/pack/obj.pack:92–112,
// 250–270, 2482–2484, 2999–3005). The sequence is herbs.ts:19–34.
const POTION_HERBS: [(&str, &str, i32, i32); 14] = [
    ("guam", "Guam leaf", 249, 91),
    ("marrentill", "Marrentill", 251, 93),
    ("tarromin", "Tarromin", 253, 95),
    ("harralander", "Harralander", 255, 97),
    ("ranarr", "Ranarr weed", 257, 99),
    ("toadflax", "Toadflax", 2998, 3002),
    ("irit", "Irit leaf", 259, 101),
    ("avantoe", "Avantoe", 261, 103),
    ("kwuarm", "Kwuarm", 263, 105),
    ("snapdragon", "Snapdragon", 3000, 3004),
    ("cadantine", "Cadantine", 265, 107),
    ("lantadyme", "Lantadyme", 2481, 2483),
    ("dwarf weed", "Dwarf weed", 267, 109),
    ("torstol", "Torstol", 269, 111),
];

// Level gates: skill_combat/configs/ranged/bows.obj:22–336;
// item IDs: content/pack/obj.pack:840–862 (ordering: bows.ts:3–16).
const BOW_TIERS: [(&str, i32, i32); 12] = [
    ("Magic shortbow", 861, 50),
    ("Magic longbow", 859, 50),
    ("Yew shortbow", 857, 40),
    ("Yew longbow", 855, 40),
    ("Maple shortbow", 853, 30),
    ("Maple longbow", 851, 30),
    ("Willow shortbow", 849, 20),
    ("Willow longbow", 847, 20),
    ("Oak shortbow", 843, 5),
    ("Oak longbow", 845, 5),
    ("Shortbow", 841, 1),
    ("Longbow", 839, 1),
];

fn item_catalog<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = item_catalog_result(scope, &args);
    cb::finish(scope, rv, result);
}

fn item_catalog_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let operation = cb::to_string(scope, args.get(0))?;
    match operation.as_str() {
        "amulets" => amulets(scope),
        "tannedLeather" => tanned_leather(scope),
        "potionSecondaries" => potion_secondaries(scope),
        "potionSecondaryByName" => potion_secondary_by_name(scope, args),
        "potionHerbs" => potion_herbs(scope),
        "potionHerbByName" => potion_herb_by_name(scope, args),
        "bowTiers" => bow_tiers(scope),
        _ => Err(cb::not_impl(scope, "item catalog")),
    }
}

fn amulets<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    rows(scope, AMULETS, |scope, (label, unstrung, strung)| {
        let fields = [
            ("label", cb::string(scope, label)),
            ("unstrung", int(scope, unstrung)),
            ("strung", int(scope, strung)),
        ];
        cb::object(scope, &fields)
    })
}

fn tanned_leather<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let fields = TANNED_LEATHER.map(|(kind, id)| (kind, int(scope, id)));
    cb::object(scope, &fields)
}

fn potion_secondaries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    rows(scope, POTION_SECONDARIES, |scope, (key, name, id)| {
        let fields = [
            ("key", cb::string(scope, key)),
            ("name", cb::string(scope, name)),
            ("id", int(scope, id)),
        ];
        cb::object(scope, &fields)
    })
}

fn potion_secondary_by_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let name = cb::to_string(scope, args.get(1))?;
    match ingredient_index(
        POTION_SECONDARIES.iter().map(|&(_, label, _)| label),
        name.trim(),
    ) {
        Some(index) => cb::get_index(scope, args.get(2), index as u32),
        None => Ok(v8::null(scope).into()),
    }
}

fn potion_herbs<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    rows(scope, POTION_HERBS, |scope, (key, name, id, unfinished)| {
        let fields = [
            ("key", cb::string(scope, key)),
            ("name", cb::string(scope, name)),
            ("id", int(scope, id)),
            ("unfId", int(scope, unfinished)),
        ];
        cb::object(scope, &fields)
    })
}

fn potion_herb_by_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let name = cb::to_string(scope, args.get(1))?;
    match potion_herb_index(name.trim()) {
        Some(index) => cb::get_index(scope, args.get(2), index as u32),
        None => Ok(v8::null(scope).into()),
    }
}

/// The herb whose display name or key matches `name`: display names first, then keys.
fn potion_herb_index(name: &str) -> Option<usize> {
    match ingredient_index(POTION_HERBS.iter().map(|&(_, label, _, _)| label), name) {
        Some(index) => Some(index),
        None => herb_key_index(name),
    }
}

fn herb_key_index(name: &str) -> Option<usize> {
    POTION_HERBS
        .iter()
        .position(|&(key, _, _, _)| key.eq_ignore_ascii_case(name))
}

fn bow_tiers<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    rows(scope, BOW_TIERS, |scope, (name, id, level)| {
        let fields = [
            ("name", cb::string(scope, name)),
            ("id", int(scope, id)),
            ("level", int(scope, level)),
        ];
        cb::object(scope, &fields)
    })
}

fn int<'s>(scope: &mut v8::PinScope<'s, '_>, value: i32) -> v8::Local<'s, v8::Value> {
    v8::Integer::new(scope, value).into()
}

fn rows<'s, T, const N: usize>(
    scope: &mut v8::PinScope<'s, '_>,
    data: [T; N],
    mut row: impl FnMut(&mut v8::PinScope<'s, '_>, T) -> JsResult<'s, v8::Local<'s, v8::Value>>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let mut result = [v8::undefined(scope).into(); N];
    for (slot, value) in result.iter_mut().zip(data) {
        *slot = row(scope, value)?;
    }
    Ok(v8::Array::new_with_elements(scope, &result).into())
}

fn ingredient_index<'a>(
    mut labels: impl Iterator<Item = &'a str> + Clone,
    name: &str,
) -> Option<usize> {
    if name.is_empty() {
        return None;
    }
    match labels
        .clone()
        .position(|label| label.eq_ignore_ascii_case(name))
    {
        Some(index) => Some(index),
        None => labels.position(|label| contains_ignore_case(label, name)),
    }
}

/// Whether `label` contains `name` as an ASCII-case-insensitive substring.
fn contains_ignore_case(label: &str, name: &str) -> bool {
    label
        .as_bytes()
        .windows(name.len())
        .any(|part| part.eq_ignore_ascii_case(name.as_bytes()))
}

fn eligible_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = eligible_items_result(scope, &args);
    cb::finish(scope, rv, result);
}

fn eligible_items_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let data = v8::Array::new_with_elements(scope, &[args.get(1), args.get(2)]);
    let filter = v8::Function::builder(is_eligible)
        .data(data.into())
        .build(scope)
        .ok_or_else(|| cb::type_error(scope, "could not create item filter"))?;
    let compare = v8::Function::new(scope, by_level)
        .ok_or_else(|| cb::type_error(scope, "could not create item ordering"))?;
    let items = cb::call_method(
        scope,
        args.get(0),
        "filter",
        &[filter.into()],
        "catalog.filter",
    )?;
    cb::call_method(scope, items, "sort", &[compare.into()], "items.sort")
}

fn is_eligible<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result =
        matches_selection(scope, &args).map(|matched| v8::Boolean::new(scope, matched).into());
    cb::finish(scope, rv, result);
}

fn matches_selection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, bool> {
    let item = args.get(0);
    let level = cb::get(scope, item, "level")?;
    let skill_level = cb::get_index(scope, args.data(), 0)?;
    if !cb::le(scope, level, skill_level)? {
        return Ok(false);
    }
    let selected = cb::get_index(scope, args.data(), 1)?;
    let len = cb::array_length(scope, selected)?;
    if len == 0 {
        return Ok(true);
    }
    let name = cb::get(scope, item, "name")?;
    let name = cb::call_method(scope, name, "toLowerCase", &[], "item.name.toLowerCase")?;
    let poll = cb::Poll::default();
    for index in 0..len {
        poll.check(scope)?;
        if cb::has_index(scope, selected, index)? {
            v8::escapable_handle_scope!(let scope, scope);
            let result = (|| {
                let choice = cb::get_index(scope, selected, index)?;
                let choice =
                    cb::call_method(scope, choice, "toLowerCase", &[], "name.toLowerCase")?;
                Ok(if choice.strict_equals(name) {
                    cb::Flow::Break(None)
                } else {
                    cb::Flow::Continue(None)
                })
            })();
            if matches!(cb::iteration(scope, result)?, cb::Flow::Break(_)) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn by_level<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let left = cb::get(scope, args.get(0), "level")?;
        let right = cb::get(scope, args.get(1), "level")?;
        cb::sub(scope, left, right)
    })();
    cb::finish(scope, rv, result);
}
