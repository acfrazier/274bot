//! Neutral operator loadout values (F0 item 7: contract §26 §1 item 7, D10,
//! `21-census-ownership-dag.md` §4.1).
//!
//! Frozen here, moved unchanged from `script::loadouts_store`
//! (`crates/script/src/loadouts_store.rs:59-222`):
//!
//! - the neutral values [`CarryEntry`] and [`Loadout`];
//! - their neutral worn-slot identifiers and validation: [`WornSlot`] and
//!   [`is_worn_slot`];
//! - their existing wire-compatible serde forms: the [`Loadout`] serialize
//!   and deserialize impls with legacy handling, and the lenient
//!   [`parse_loadout`] row parse.
//!
//! The wire shape is `{ name, worn: {slot: name}, carry: [{item, qty}],
//! unassigned? }`. Legacy `{ worn: [name], carry: [name] }` files are read
//! without guessing slots or dropping items.
//!
//! What stays in `script` (behaviour, not values): the [`LoadoutsStore`]
//! storage object and its file I/O, loadout selection and name resolution,
//! content-dependent equipment and supply planning, setting-derived option
//! helpers, unique-name and editing operations, and settings merge and
//! coercion (`21-census-ownership-dag.md` §4.1). The worn-slot visual layout
//! and labels (`WORN_SLOT_LAYOUT`, `worn_slot_label`) stay with the
//! presentation owners, not here: they are layout, not identity.
#![warn(missing_docs)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A worn equipment slot: its loadout identifier, named as the content
/// wearpos decoder names it, and its content wearpos id (the discriminant).
/// Appearance-only wearpos 6/8/11 (arms/head/jaw) are no slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum WornSlot {
    /// Helmets and hats.
    Hat = 0,
    /// Capes.
    Back = 1,
    /// Amulets.
    Front = 2,
    /// The weapon hand.
    RightHand = 3,
    /// Body armour.
    Torso = 4,
    /// The shield hand.
    LeftHand = 5,
    /// Leg armour.
    Legs = 7,
    /// Gloves.
    Hands = 9,
    /// Boots.
    Feet = 10,
    /// Rings.
    Ring = 12,
    /// Arrows and bolts.
    Quiver = 13,
}

impl WornSlot {
    /// Every slot, in loadout order (hat first).
    pub const ALL: [WornSlot; 11] = [
        Self::Hat,
        Self::Back,
        Self::Front,
        Self::RightHand,
        Self::Torso,
        Self::LeftHand,
        Self::Legs,
        Self::Hands,
        Self::Feet,
        Self::Ring,
        Self::Quiver,
    ];

    /// The slot's identifier: the key of [`Loadout::worn`].
    pub const fn id(self) -> &'static str {
        const IDS: [(WornSlot, &str); 11] = [
            (WornSlot::Hat, "hat"),
            (WornSlot::Back, "back"),
            (WornSlot::Front, "front"),
            (WornSlot::RightHand, "righthand"),
            (WornSlot::Torso, "torso"),
            (WornSlot::LeftHand, "lefthand"),
            (WornSlot::Legs, "legs"),
            (WornSlot::Hands, "hands"),
            (WornSlot::Feet, "feet"),
            (WornSlot::Ring, "ring"),
            (WornSlot::Quiver, "quiver"),
        ];
        let mut index = 0;
        while index < IDS.len() {
            if IDS[index].0 as i32 == self as i32 {
                return IDS[index].1;
            }
            index += 1;
        }
        ""
    }

    /// The content `wearpos` id the selected ObjType decoder reports.
    pub const fn wearpos(self) -> i32 {
        self as i32
    }

    /// The slot with the identifier `id`.
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|slot| slot.id() == id)
    }

    /// The slot for a content `wearpos` id.
    pub fn from_wearpos(wearpos: i32) -> Option<Self> {
        Self::ALL.into_iter().find(|slot| slot.wearpos() == wearpos)
    }
}

/// Whether `slot` is a neutral worn-slot identifier.
pub fn is_worn_slot(slot: &str) -> bool {
    WornSlot::from_id(slot).is_some()
}

/// One carried supply with a required positive quantity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CarryEntry {
    /// The carried item name.
    pub item: String,
    /// How many are carried, always at least one.
    pub qty: u32,
}

impl CarryEntry {
    /// A carry row; a zero quantity becomes one, so a row always carries.
    pub fn new(item: impl Into<String>, qty: u32) -> Self {
        Self {
            item: item.into(),
            qty: qty.max(1),
        }
    }
}

/// One named equipment/inventory preset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loadout {
    /// The preset name.
    pub name: String,
    /// Worn gear by worn-slot identifier.
    pub worn: BTreeMap<String, String>,
    /// Gear kept by the preset but in no worn slot.
    pub unassigned: Vec<String>,
    /// Carried supplies.
    pub carry: Vec<CarryEntry>,
}

impl Loadout {
    /// An empty preset called `name`.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            worn: BTreeMap::new(),
            unassigned: Vec::new(),
            carry: Vec::new(),
        }
    }

    /// Wear `item` in `slot`; an unknown slot keeps the item as unassigned
    /// gear instead of dropping it.
    pub fn with_slot(mut self, slot: &str, item: impl Into<String>) -> Self {
        if is_worn_slot(slot) {
            self.worn.insert(slot.to_string(), item.into());
        } else {
            self.unassigned.push(item.into());
        }
        self
    }

    /// Carry `qty` of `item` (at least one).
    pub fn with_carry(mut self, item: impl Into<String>, qty: u32) -> Self {
        self.carry.push(CarryEntry::new(item, qty));
        self
    }

    /// Set `slot` to `item`; an unknown slot is ignored, and an empty item
    /// clears the slot.
    pub fn set_slot(&mut self, slot: &str, item: Option<String>) {
        if !is_worn_slot(slot) {
            return;
        }
        match item {
            Some(name) if !name.trim().is_empty() => {
                self.worn.insert(slot.to_string(), name);
            }
            _ => {
                self.worn.remove(slot);
            }
        }
    }
}

impl Serialize for Loadout {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            name: &'a str,
            worn: &'a BTreeMap<String, String>,
            carry: &'a [CarryEntry],
            #[serde(skip_serializing_if = "slice_empty")]
            unassigned: &'a [String],
        }
        Wire {
            name: &self.name,
            worn: &self.worn,
            carry: &self.carry,
            unassigned: &self.unassigned,
        }
        .serialize(serializer)
    }
}

fn slice_empty(value: &[String]) -> bool {
    value.is_empty()
}

impl<'de> Deserialize<'de> for Loadout {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        parse_loadout(&value).ok_or_else(|| serde::de::Error::custom("invalid loadout"))
    }
}

/// The trimmed, non-empty string of `value`, if it is one.
fn trim_item(value: &serde_json::Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty())
}

/// One JSON number read as a `u64` quantity: the natural integer, else a
/// non-negative integer, else a float of at least one.
fn json_qty(value: &serde_json::Value) -> Option<u64> {
    if let Some(n) = value.as_u64() {
        return Some(n);
    }
    if let Some(n) = value.as_i64() {
        if let Ok(n) = u64::try_from(n) {
            return Some(n);
        }
    }
    if let Some(n) = value.as_f64() {
        if n >= 1.0 {
            return Some(n as u64);
        }
    }
    None
}

/// The carry quantity of one carry row, defaulting to one.
fn carry_qty(row: &serde_json::Value) -> u64 {
    row.get("qty").and_then(json_qty).unwrap_or(1)
}

/// One carry row: a bare string at quantity one, or an `{item, qty}` object.
fn carry_row(row: &serde_json::Value) -> Option<CarryEntry> {
    if let Some(item) = trim_item(row) {
        return Some(CarryEntry::new(item, 1));
    }
    let item = trim_item(row.get("item")?)?;
    Some(CarryEntry::new(
        item,
        carry_qty(row).min(u32::MAX as u64) as u32,
    ))
}

/// Fold the `worn` field into `worn` and `unassigned`: an object maps slots
/// (unknown slots become unassigned gear), a legacy array is all unassigned.
fn worn_rows(
    value: &serde_json::Value,
    worn: &mut BTreeMap<String, String>,
    unassigned: &mut Vec<String>,
) {
    match value.get("worn") {
        Some(serde_json::Value::Array(rows)) => {
            for row in rows {
                if let Some(item) = trim_item(row) {
                    unassigned.push(item.to_string());
                }
            }
        }
        Some(serde_json::Value::Object(map)) => {
            for (slot, raw) in map {
                let Some(item) = trim_item(raw) else {
                    continue;
                };
                if is_worn_slot(slot) {
                    worn.insert(slot.clone(), item.to_string());
                } else {
                    unassigned.push(item.to_string());
                }
            }
        }
        _ => {}
    }
}

/// Fold the optional `unassigned` array into `unassigned`.
fn unassigned_rows(value: &serde_json::Value, unassigned: &mut Vec<String>) {
    if let Some(serde_json::Value::Array(rows)) = value.get("unassigned") {
        for row in rows {
            if let Some(item) = trim_item(row) {
                unassigned.push(item.to_string());
            }
        }
    }
}

/// Parse one loadout row leniently: `None` when the row has no usable name,
/// otherwise the row with unknown slots kept as unassigned gear, string
/// carry rows at quantity one, and unusable carry rows skipped. Legacy
/// `{ worn: [...] }` arrays never invent slots.
pub fn parse_loadout(value: &serde_json::Value) -> Option<Loadout> {
    let name = value.get("name")?.as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let mut worn = BTreeMap::new();
    let mut unassigned = Vec::new();
    worn_rows(value, &mut worn, &mut unassigned);
    unassigned_rows(value, &mut unassigned);
    let mut carry = Vec::new();
    if let Some(serde_json::Value::Array(rows)) = value.get("carry") {
        carry.reserve(rows.len());
        for row in rows {
            if let Some(entry) = carry_row(row) {
                carry.push(entry);
            }
        }
    }
    Some(Loadout {
        name: name.to_string(),
        worn,
        unassigned,
        carry,
    })
}
