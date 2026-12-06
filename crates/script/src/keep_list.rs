//! Rust-owned composition for the compatibility combat keep list.

use api::game_data::GameItem;
use api::game_data::SelectedGameData;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct CombatKeepOptions {
    pub(crate) food: String,
    pub(crate) style: String,
    pub(crate) spell: String,
    pub(crate) ammo: String,
    pub(crate) weapon: String,
    pub(crate) extra: Vec<String>,
}

impl CombatKeepOptions {
    pub fn new(
        food: String,
        style: String,
        spell: String,
        ammo: String,
        weapon: String,
        extra: Vec<String>,
    ) -> Self {
        Self {
            food,
            style,
            spell,
            ammo,
            weapon,
            extra,
        }
    }
}

pub fn combat_keep_names(data: &SelectedGameData, options: &CombatKeepOptions) -> Vec<String> {
    let mut keep = food_forms(data.items(), &options.food);
    keep.extend(options.extra.iter().cloned());
    if options.style == "mage" && !options.spell.is_empty() {
        if let Some(spell) = data
            .spells()
            .iter()
            .find(|spell| spell.name == options.spell)
        {
            keep.extend(spell.runes.iter().map(|rune| rune.name.clone()));
        }
    }
    if options.style == "range" && !options.ammo.is_empty() {
        keep.push(options.ammo.clone());
    }
    if !options.weapon.is_empty() {
        keep.push(options.weapon.clone());
    }
    keep
}

/// The alias of the whole food `key` names, when that item has forms: the
/// first item named `key` (ASCII case-insensitive) whose alias is not itself
/// a partial form or a bank note.
fn parent_alias<'a>(items: &'a [GameItem], key: &str) -> Option<&'a str> {
    let alias = items
        .iter()
        .find(|item| is_named(item, key))?
        .alias
        .as_deref()?;
    let is_form = ["partial_", "half_", "cert_"]
        .iter()
        .any(|prefix| alias.starts_with(prefix))
        || alias.ends_with("_slice");
    (!is_form).then_some(alias)
}

/// Whether `item` is named `key` (ASCII case-insensitive).
fn is_named(item: &GameItem, key: &str) -> bool {
    item.name
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case(key))
}

/// Frozen `FOOD_FORMS` (`api/combat/food.ts:7-17`) by the selected aliases:
/// the whole food, `2/3 cake` / `slice of cake` (`partial_`, `_slice`), the
/// `chocolate slice` of `chocolate_cake`, `1/2 … pizza` (`half_`) and
/// `half a/an … pie` (`half_a_`, `half_an_`).
fn is_form_alias(parent: &str, candidate: &str) -> bool {
    candidate == parent
        || ["partial_", "half_", "half_a_", "half_an_"]
            .iter()
            .any(|prefix| candidate.strip_prefix(prefix) == Some(parent))
        || candidate
            .strip_suffix("_slice")
            .is_some_and(|stem| stem == parent || parent.strip_suffix("_cake") == Some(stem))
}

/// The display names of `parent`'s forms, in item order.
fn form_names<'a>(items: &'a [GameItem], parent: &'a str) -> impl Iterator<Item = &'a str> {
    items.iter().filter_map(move |item| {
        let alias = item.alias.as_deref()?;
        is_form_alias(parent, alias)
            .then_some(item.name.as_deref())
            .flatten()
    })
}

/// Frozen `foodForms(foodName)`: the lowercased names of every form of the
/// named food, else the lowercased name alone.
pub(crate) fn food_forms(items: &[GameItem], food: &str) -> Vec<String> {
    let key = food.trim();
    let Some(parent) = parent_alias(items, key) else {
        return vec![key.to_lowercase()];
    };
    let mut forms: Vec<String> = Vec::new();
    for name in form_names(items, parent) {
        let name = name.to_lowercase();
        if !forms.contains(&name) {
            forms.push(name);
        }
    }
    forms
}

/// The forms of one food, for matching item names without allocating.
/// Aliases are unique and seven patterns name a form, so seven names hold
/// every form.
pub(crate) struct FoodForms<'a> {
    names: [&'a str; 7],
    len: usize,
}

impl<'a> FoodForms<'a> {
    pub(crate) fn new(items: &'a [GameItem], food: &'a str) -> Self {
        let key = food.trim();
        let mut forms = Self {
            names: [""; 7],
            len: 0,
        };
        match parent_alias(items, key) {
            Some(parent) => {
                for name in form_names(items, parent).take(forms.names.len()) {
                    forms.names[forms.len] = name;
                    forms.len += 1;
                }
            }
            None => {
                forms.names[0] = key;
                forms.len = 1;
            }
        }
        forms
    }

    /// Frozen `isFoodItem(name, foodName)` (`food.ts:74-76`).
    pub(crate) fn contains(&self, name: &str) -> bool {
        self.names[..self.len]
            .iter()
            .any(|form| form.eq_ignore_ascii_case(name))
    }
}
