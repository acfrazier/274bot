//! Loc facts read from content configs: categories, params and object rows
//! behind tool selectors and requirement gates.
use super::*;

#[derive(Default)]
pub struct Facts {
    pub(super) locs: HashMap<i32, Option<LocFacts>>,
    pub(super) objects: HashMap<(i32, String), Option<Val>>,
    pub(super) categories: HashMap<i32, Option<String>>,
}

#[derive(Default, PartialEq, Eq)]
pub struct LocFacts {
    pub(super) category: Option<String>,
    pub(super) params: HashMap<String, Option<Val>>,
}

fn scalar(text: &str, src: &Sources) -> Option<Val> {
    let text = text.trim();
    if let Ok(number) = text.parse() {
        return Some(Val::Int(number));
    }
    if let Some(constant) = text.strip_prefix('^') {
        return src.constants.get(constant).copied().map(Val::Int);
    }
    if let Some((level, x, z)) = coord_literal(text) {
        return Some(Val::Coord(WorldTile { level, x, z }));
    }
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Some(Val::Name(text.to_owned()));
    }
    None
}

fn insert_fact<K: Eq + std::hash::Hash, V: Eq>(
    map: &mut HashMap<K, Option<V>>,
    key: K,
    value: Option<V>,
) {
    match map.entry(key) {
        std::collections::hash_map::Entry::Vacant(entry) => {
            entry.insert(value);
        }
        std::collections::hash_map::Entry::Occupied(mut entry) => {
            if entry.get() != &value {
                entry.insert(None);
            }
        }
    }
}

impl Facts {
    pub(super) fn read(root: &Path, src: &Sources) -> Self {
        let mut facts = Self::default();
        visit_configs(&root.join("scripts"), "loc", &mut |text| {
            read_loc_config(text, src, &mut facts);
        });
        visit_configs(&root.join("scripts"), "obj", &mut |text| {
            read_obj_config(text, src, &mut facts);
        });
        facts
    }
}

fn read_loc_config(text: &str, src: &Sources, facts: &mut Facts) {
    let mut row: Option<(i32, LocFacts)> = None;
    for raw in text.lines() {
        let line = raw.split("//").next().unwrap_or("").trim();
        if let Some(name) = config_header(line) {
            flush_loc_row(&mut row, facts);
            row = src.ids.get(name).map(|&id| (id, LocFacts::default()));
        } else if let Some((_, row)) = &mut row {
            merge_loc_line(line, row, src);
        }
    }
    flush_loc_row(&mut row, facts);
}

fn flush_loc_row(row: &mut Option<(i32, LocFacts)>, facts: &mut Facts) {
    if let Some((id, value)) = row.take() {
        insert_fact(&mut facts.locs, id, Some(value));
    }
}

fn merge_loc_line(line: &str, row: &mut LocFacts, src: &Sources) {
    if let Some(value) = line.strip_prefix("category=") {
        let value = value.trim();
        if row.category.as_deref().is_some_and(|old| old != value) {
            // An unusable category cannot accidentally match a fallback handler.
            row.category = Some(String::new());
        } else {
            row.category = Some(value.to_owned());
        }
    } else if let Some((key, value)) = line.strip_prefix("param=").and_then(|p| p.split_once(',')) {
        insert_fact(&mut row.params, key.trim().to_owned(), scalar(value, src));
    }
}

fn read_obj_config(text: &str, src: &Sources, facts: &mut Facts) {
    let mut id = None;
    for raw in text.lines() {
        let line = raw.split("//").next().unwrap_or("").trim();
        if let Some(name) = config_header(line) {
            id = src.objs.get(name).copied();
        } else if let (Some(id), Some(category)) = (id, line.strip_prefix("category=")) {
            insert_fact(&mut facts.categories, id, Some(category.trim().to_owned()));
        } else if let (Some(id), Some((key, value))) = (
            id,
            line.strip_prefix("param=").and_then(|p| p.split_once(',')),
        ) {
            insert_fact(
                &mut facts.objects,
                (id, key.trim().to_owned()),
                scalar(value, src),
            );
        }
    }
}
