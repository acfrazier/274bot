//! Typed materialization of catalog item facts and skill-eligible selection.

use super::callback_v8::{self as cb, CallArgs, JsResult, RootVal, Scope, Val};
use crate::runtime::v8_runtime::Runtime;
use api::contains_ignore_ascii_case;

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

fn item_catalog<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let op_arg = args.get(scope, 0);
    let operation = cb::to_string(scope, &op_arg)?;
    match operation.as_str() {
        "amulets" => amulets(scope),
        "tannedLeather" => tanned_leather(scope),
        "potionSecondaries" => potion_secondaries(scope),
        "potionSecondaryByName" => potion_secondary_by_name(scope, &args),
        "potionHerbs" => potion_herbs(scope),
        "potionHerbByName" => potion_herb_by_name(scope, &args),
        "bowTiers" => bow_tiers(scope),
        _ => Err(cb::not_impl(scope, "item catalog")),
    }
}

fn amulets<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    rows(scope, AMULETS, |scope, (label, unstrung, strung)| {
        let fields = [
            ("label", cb::string(scope, label)),
            ("unstrung", scope.int(unstrung)),
            ("strung", scope.int(strung)),
        ];
        cb::object(scope, &fields)
    })
}

fn tanned_leather<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let fields = TANNED_LEATHER.map(|(kind, id)| (kind, scope.int(id)));
    cb::object(scope, &fields)
}

fn potion_secondaries<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    rows(scope, POTION_SECONDARIES, |scope, (key, name, id)| {
        let fields = [
            ("key", cb::string(scope, key)),
            ("name", cb::string(scope, name)),
            ("id", scope.int(id)),
        ];
        cb::object(scope, &fields)
    })
}

fn potion_secondary_by_name<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let name_arg = args.get(scope, 1);
    let name = cb::to_string(scope, &name_arg)?;
    match ingredient_index(
        POTION_SECONDARIES.iter().map(|&(_, label, _)| label),
        name.trim(),
    ) {
        Some(index) => {
            let list = args.get(scope, 2);
            cb::get_index(scope, &list, index as u32)
        }
        None => Ok(scope.null()),
    }
}

fn potion_herbs<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    rows(scope, POTION_HERBS, |scope, (key, name, id, unfinished)| {
        let fields = [
            ("key", cb::string(scope, key)),
            ("name", cb::string(scope, name)),
            ("id", scope.int(id)),
            ("unfId", scope.int(unfinished)),
        ];
        cb::object(scope, &fields)
    })
}

fn potion_herb_by_name<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let name_arg = args.get(scope, 1);
    let name = cb::to_string(scope, &name_arg)?;
    match potion_herb_index(name.trim()) {
        Some(index) => {
            let list = args.get(scope, 2);
            cb::get_index(scope, &list, index as u32)
        }
        None => Ok(scope.null()),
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

fn bow_tiers<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    rows(scope, BOW_TIERS, |scope, (name, id, level)| {
        let fields = [
            ("name", cb::string(scope, name)),
            ("id", scope.int(id)),
            ("level", scope.int(level)),
        ];
        cb::object(scope, &fields)
    })
}

fn rows<'js, T, const N: usize>(
    scope: &Scope<'js>,
    data: [T; N],
    mut row: impl FnMut(&Scope<'js>, T) -> JsResult<'js, Val<'js>>,
) -> JsResult<'js, Val<'js>> {
    let arr = scope.new_array()?;
    for (idx, value) in data.into_iter().enumerate() {
        let elem = row(scope, value)?;
        arr.set(scope, idx, elem)?;
    }
    Ok(arr.into_val())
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
        None => labels.position(|label| contains_ignore_ascii_case(label, name)),
    }
}

fn eligible_items<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let skill_level = RootVal::new(scope, args.get(scope, 1));
    let selected = RootVal::new(scope, args.get(scope, 2));
    let filter = scope.new_fn(move |scope, fargs| {
        let matched = matches_selection(scope, &fargs, &skill_level, &selected)?;
        Ok(scope.bool(matched))
    })?;
    let compare = scope.new_fn(by_level)?;
    let catalog = args.get(scope, 0);
    let items = cb::call_method(
        scope,
        &catalog,
        "filter",
        &[filter.into_val()],
        "catalog.filter",
    )?;
    cb::call_method(scope, &items, "sort", &[compare.into_val()], "items.sort")
}

fn matches_selection<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    skill_level_root: &RootVal,
    selected_root: &RootVal,
) -> JsResult<'js, bool> {
    let item = args.get(scope, 0);
    let level = cb::get(scope, &item, "level")?;
    let skill_level = skill_level_root.open(scope);
    if !cb::le(scope, level, skill_level)? {
        return Ok(false);
    }
    let selected = selected_root.open(scope);
    let len = cb::array_length(scope, &selected)?;
    if len == 0 {
        return Ok(true);
    }
    let name = cb::get(scope, &item, "name")?;
    let name = cb::call_method(scope, &name, "toLowerCase", &[], "item.name.toLowerCase")?;
    let poll = cb::Poll::default();
    for index in 0..len {
        poll.check(scope)?;
        if cb::has_index(scope, &selected, index)? {
            let choice = cb::get_index(scope, &selected, index)?;
            let choice = cb::call_method(scope, &choice, "toLowerCase", &[], "name.toLowerCase")?;
            if choice.strict_equals(&name) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn by_level<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let a = args.get(scope, 0);
    let b = args.get(scope, 1);
    let left = cb::get(scope, &a, "level")?;
    let right = cb::get(scope, &b, "level")?;
    cb::sub(scope, left, right)
}
