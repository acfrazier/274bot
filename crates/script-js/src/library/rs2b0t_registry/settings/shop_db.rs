use std::collections::HashMap;

use std::path::Path;

use super::consts::const_eq_rhs;
use super::records::{object_array_field_values, quoted_field_in_object};
use super::{find_matching_bracket, lookup_source, parse_string_array, scan_quoted};

struct ShopDbRecord {
    keepers: Vec<String>,
    item_names: Vec<String>,
}

/// `presetBuyableNames()` from frozen `shopPresets.ts` × parsed `SHOP_DB`.
pub(super) fn resolve_preset_buyable_names(
    file_src: &str,
    sources: Option<&HashMap<String, String>>,
) -> Option<Vec<String>> {
    let presets_rhs = const_eq_rhs(file_src, "SHOP_PRESETS")?;
    let preset_keepers = object_array_field_values(presets_rhs, "keeper", file_src)?;
    let shop_db_src = shop_db_source_text(sources, file_src)?;
    let records = parse_shop_db_records(&shop_db_src)?;
    if records.is_empty() || preset_keepers.is_empty() {
        return None;
    }
    let mut names = std::collections::BTreeSet::new();
    for keeper in &preset_keepers {
        let Some(rec) = records
            .iter()
            .find(|record| keeper_in_record(record, keeper))
        else {
            continue;
        };
        for name in &rec.item_names {
            names.insert(name.clone());
        }
    }
    if names.is_empty() {
        return None;
    }
    Some(names.into_iter().collect())
}

/// Whether one shop-db record is kept by `keeper`.
fn keeper_in_record(record: &ShopDbRecord, keeper: &str) -> bool {
    record.keepers.iter().any(|k| k == keeper)
}

const SHOP_DB_SOURCE_KEYS: [&str; 2] = ["./src/bot/data/shopdb.ts", "./src/bot/data/shopdb.js"];

/// Load `SHOP_DB` from the registered catalog root at the known data path.
pub fn insert_shop_db_from_root(sources: &mut HashMap<String, String>, root: &Path) {
    let ts = root.join("src/bot/data/shopdb.ts");
    let js = root.join("src/bot/data/shopdb.js");
    let text = std::fs::read_to_string(&ts)
        .ok()
        .or_else(|| std::fs::read_to_string(&js).ok());
    let Some(text) = text else {
        return;
    };
    sources
        .entry(SHOP_DB_SOURCE_KEYS[0].into())
        .or_insert_with(|| text.clone());
    sources.entry(SHOP_DB_SOURCE_KEYS[1].into()).or_insert(text);
}

fn shop_db_source_text(
    sources: Option<&HashMap<String, String>>,
    file_src: &str,
) -> Option<String> {
    if let Some(map) = sources {
        for key in SHOP_DB_SOURCE_KEYS {
            if let Some(text) = lookup_source(map, key) {
                return Some(text);
            }
        }
        if const_eq_rhs(file_src, "SHOP_DB").is_some() {
            return Some(file_src.to_string());
        }
        return None;
    }
    if const_eq_rhs(file_src, "SHOP_DB").is_some() {
        return Some(file_src.to_string());
    }
    None
}

fn parse_shop_db_records(src: &str) -> Option<Vec<ShopDbRecord>> {
    let rhs = const_eq_rhs(src, "SHOP_DB")?;
    let s = rhs.trim_start();
    if !s.starts_with('{') {
        return None;
    }
    let end = find_matching_bracket(s, '{', '}')?;
    let mut rest = s[1..end].trim_start();
    let mut out = Vec::new();
    while !rest.is_empty() {
        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
            continue;
        }
        let (_, key_end) = scan_quoted(rest)?;
        let after_key = &rest[key_end..];
        let after_colon = after_key.trim_start().strip_prefix(':')?.trim_start();
        if !after_colon.starts_with('{') {
            return None;
        }
        let obj_end = find_matching_bracket(after_colon, '{', '}')?;
        let record_obj = &after_colon[..=obj_end];
        out.push(parse_one_shop_db_record(record_obj)?);
        rest = after_colon[obj_end + 1..].trim_start();
        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
        } else if !rest.is_empty() {
            return None;
        }
    }
    Some(out)
}

fn parse_one_shop_db_record(obj: &str) -> Option<ShopDbRecord> {
    let keepers = parse_json_string_array_field(obj, "keepers")?;
    let item_names = parse_shop_items_names(obj)?;
    Some(ShopDbRecord {
        keepers,
        item_names,
    })
}

fn parse_json_string_array_field(obj: &str, field: &str) -> Option<Vec<String>> {
    let needle = format!("\"{field}\":");
    let idx = obj.find(&needle)?;
    let after = obj[idx + needle.len()..].trim_start();
    if !after.starts_with('[') {
        return None;
    }
    let end = find_matching_bracket(after, '[', ']')?;
    parse_string_array(&after[..=end])
}

fn parse_shop_items_names(obj: &str) -> Option<Vec<String>> {
    let needle = "\"items\":";
    let idx = obj.find(needle)?;
    let after = obj[idx + needle.len()..].trim_start();
    if !after.starts_with('[') {
        return None;
    }
    let end = find_matching_bracket(after, '[', ']')?;
    let mut rest = after[1..end].trim_start();
    let mut out = Vec::new();
    while !rest.is_empty() {
        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
            continue;
        }
        if !rest.starts_with('{') {
            return None;
        }
        let obj_end = find_matching_bracket(rest, '{', '}')?;
        if let Some(name) = quoted_field_in_object(&rest[..=obj_end], "name") {
            out.push(name);
        }
        rest = rest[obj_end + 1..].trim_start();
        if rest.starts_with(',') {
            rest = rest[1..].trim_start();
        } else if !rest.is_empty() {
            return None;
        }
    }
    Some(out)
}
