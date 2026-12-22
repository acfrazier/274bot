//! Thin Questionable-style JSON schema for Quester.
//!
//! A quest document is metadata, an upfront preflight manifest, `must_keep`
//! protected items and stage-indexed sequences of step verbs (`talk`,
//! `interact`, `use`, `acquire`, `equip`, `combat`, `walk`, `widget`, `wait`,
//! `custom`, plus the structural `repeat` and `call`).

use crate::acquire::AcquireMethod;
use crate::prep::food::FoodRequest;
use crate::prep::gear::{GearRequest, GearStyle};
use crate::prep::preflight::{PreflightItem, PreflightSpec};
use api::game_data::SelectedGameData;
use api::loadout::WornSlot;
use api::WorldTile;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[cfg(test)]
#[path = "schema_tests.rs"]
mod tests;

/// Complete authored quest document (`crates/script/paths/289/<id>.json`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct QuestDoc {
    pub id: String,
    pub display: String,
    /// Progress varp name in content (e.g. `"cookquest"`, `"hunt"`).
    pub varp: String,
    /// Varp value at which the quest is complete (for linear stage varps).
    #[serde(default)]
    pub complete: i32,
    /// Completion bit index for bitmask varps (e.g. `elemental_workshop_bits` bit 20).
    #[serde(default)]
    pub complete_bit: Option<u8>,
    #[serde(default)]
    pub members: bool,
    #[serde(default)]
    pub min_qp: i32,
    #[serde(default)]
    pub prereqs: Vec<String>,
    #[serde(default)]
    pub skills: Vec<SkillReq>,
    /// Direct coin fees spent during the quest (boat fares, quest NPC fees).
    #[serde(default)]
    pub extra_coins: i64,
    /// Item aliases or names that must NEVER be deposited or dropped (e.g. `"iou"`).
    #[serde(default)]
    pub must_keep: Vec<String>,
    /// Whole-quest upfront item manifest verified before walking anywhere.
    #[serde(default)]
    pub items: Vec<QuestItemReq>,
    /// Optional upfront combat gear check.
    #[serde(default)]
    pub gear: Option<GearSpec>,
    /// Optional upfront food HP budget.
    #[serde(default)]
    pub food_hp: Option<i32>,
    /// Backpack slots reserved for quest items/loot when budgeting food.
    #[serde(default)]
    pub reserved_slots: Option<usize>,
    /// Reusable named step sequences expanded at load time via `kind: "call"`.
    #[serde(default)]
    pub macros: BTreeMap<String, Vec<QuestStep>>,
    /// Stage-indexed sequences executed in order as quest progress advances.
    pub sequences: Vec<QuestSequence>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SkillReq {
    pub skill: String,
    pub level: i32,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct QuestItemReq {
    pub item: String,
    #[serde(default = "default_one")]
    pub qty: i32,
    #[serde(default)]
    pub method: AcquireMethod,
    #[serde(default)]
    pub optional: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct GearSpec {
    #[serde(default)]
    pub style: Option<GearStyle>,
    /// Map of worn-slot id (e.g. `"lefthand"`, `"righthand"`) -> item alias/name.
    #[serde(default)]
    pub locked_slots: BTreeMap<String, String>,
    /// Worn-slot ids that must stay empty (e.g. `["righthand", "torso"]`).
    #[serde(default)]
    pub forbid_slots: Vec<String>,
}

/// One quest-stage block (like Questionable's `QuestSequence`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct QuestSequence {
    pub stage: i32,
    #[serde(default)]
    pub stage_max: Option<i32>,
    #[serde(default)]
    pub comment: Option<String>,
    /// Exact substrings from `*_journal.rs2` used to resume mid-quest when varps are not transmitted.
    #[serde(default)]
    pub journal_markers: Vec<String>,
    pub steps: Vec<QuestStep>,
}

impl QuestDoc {
    /// Whether `varp_value` marks this quest complete (supporting both linear and bitmask varps).
    pub fn is_complete_varp(&self, varp_value: i32) -> bool {
        if let Some(bit) = self.complete_bit {
            return bit < 31 && (varp_value & (1i32 << bit)) != 0;
        }
        self.complete > 0 && varp_value >= self.complete
    }
}

impl QuestSequence {
    pub fn matches_stage(&self, value: i32) -> bool {
        let hi = self.stage_max.unwrap_or(self.stage);
        value >= self.stage && value <= hi
    }
}

/// Entity kind for `interact` and `use` steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    Loc,
    Npc,
    Ground,
    Item,
}

/// Declarative skip condition checked before executing a step.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SkipCondition {
    #[serde(default)]
    pub has_item: Option<String>,
    #[serde(default)]
    pub has_qty: Option<i32>,
    #[serde(default)]
    pub lacks_item: Option<String>,
    #[serde(default)]
    pub worn_item: Option<String>,
    /// `[min_x, min_z, max_x, max_z, level]`
    #[serde(default)]
    pub in_area: Option<[i32; 5]>,
    /// Skip unless the player is inside `[min_x, min_z, max_x, max_z, level]`.
    #[serde(default)]
    pub not_in_area: Option<[i32; 5]>,
    #[serde(default)]
    pub on_level: Option<i32>,
    #[serde(default)]
    pub chat_contains: Option<String>,
    #[serde(default)]
    pub varp_bit_set: Option<u8>,
    #[serde(default)]
    pub varp_bit_clear: Option<u8>,
    /// Optional OR combinator: skip if any sub-condition holds (fields on the
    /// same `SkipCondition` object are ANDed together).
    #[serde(default)]
    pub any: Vec<SkipCondition>,
    /// Optional AND combinator: skip only when every sub-condition holds.
    #[serde(default)]
    pub all: Vec<SkipCondition>,
}

/// The step verbs of Quester.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum QuestStep {
    Talk {
        #[serde(default)]
        npc: Option<String>,
        #[serde(default)]
        npc_id: Option<i32>,
        #[serde(default)]
        action: Option<String>,
        #[serde(default)]
        tile: Option<[i32; 3]>,
        #[serde(default = "default_radius")]
        radius: i32,
        #[serde(default)]
        choices: Vec<String>,
        #[serde(default)]
        continue_only: bool,
        #[serde(default)]
        until_dialog: Option<String>,
        #[serde(default)]
        until_item: Option<String>,
        #[serde(default)]
        rewind_to: Option<usize>,
        #[serde(default)]
        skip_if: Option<SkipCondition>,
        #[serde(default)]
        comment: Option<String>,
    },
    Interact {
        target_kind: TargetKind,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        id: Option<i32>,
        action: String,
        #[serde(default)]
        tile: Option<[i32; 3]>,
        #[serde(default = "default_radius")]
        radius: i32,
        #[serde(default)]
        choices: Vec<String>,
        #[serde(default)]
        until_item: Option<String>,
        #[serde(default = "default_one")]
        until_qty: i32,
        #[serde(default)]
        until_chat: Option<String>,
        #[serde(default)]
        until_in_area: Option<[i32; 5]>,
        #[serde(default)]
        until_not_in_area: Option<[i32; 5]>,
        #[serde(default)]
        drop_items: Vec<String>,
        #[serde(default)]
        allow_wilderness: Option<bool>,
        #[serde(default)]
        allow_teleports: Option<bool>,
        #[serde(default)]
        rewind_to: Option<usize>,
        #[serde(default)]
        skip_if: Option<SkipCondition>,
        #[serde(default)]
        comment: Option<String>,
    },
    Use {
        item: String,
        target_kind: TargetKind,
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        target_id: Option<i32>,
        #[serde(default)]
        tile: Option<[i32; 3]>,
        #[serde(default = "default_radius")]
        radius: i32,
        #[serde(default)]
        choices: Vec<String>,
        #[serde(default)]
        repeat: Option<u32>,
        #[serde(default)]
        skip_if_missing: bool,
        #[serde(default)]
        rewind_to: Option<usize>,
        #[serde(default)]
        skip_if: Option<SkipCondition>,
        #[serde(default)]
        comment: Option<String>,
    },
    Acquire {
        item: String,
        #[serde(default = "default_one")]
        qty: i32,
        #[serde(default)]
        method: AcquireMethod,
        #[serde(default)]
        allow_wilderness: Option<bool>,
        #[serde(default)]
        skip_if: Option<SkipCondition>,
        #[serde(default)]
        comment: Option<String>,
    },
    Equip {
        #[serde(default)]
        style: Option<GearStyle>,
        #[serde(default)]
        locked_slots: BTreeMap<String, String>,
        #[serde(default)]
        forbid_slots: Vec<String>,
        #[serde(default)]
        food_hp: Option<i32>,
        #[serde(default)]
        reserved_slots: Option<usize>,
        #[serde(default)]
        min_free_slots: Option<usize>,
        #[serde(default)]
        unequip_only: bool,
        #[serde(default)]
        skip_if: Option<SkipCondition>,
        #[serde(default)]
        comment: Option<String>,
    },
    Combat {
        #[serde(default)]
        npc: Option<String>,
        #[serde(default)]
        npc_id: Option<i32>,
        #[serde(default)]
        tile: Option<[i32; 3]>,
        #[serde(default = "default_radius")]
        radius: i32,
        #[serde(default = "default_true")]
        neural: bool,
        #[serde(default)]
        loot: Option<String>,
        #[serde(default = "default_one_u32")]
        kill_count: u32,
        #[serde(default = "default_combat_budget")]
        budget_ticks: u16,
        #[serde(default)]
        skip_if: Option<SkipCondition>,
        #[serde(default)]
        comment: Option<String>,
    },
    Walk {
        tile: [i32; 3],
        #[serde(default = "default_walk_radius")]
        radius: i32,
        #[serde(default)]
        direct: bool,
        #[serde(default)]
        allow_wilderness: Option<bool>,
        #[serde(default)]
        allow_teleports: Option<bool>,
        #[serde(default)]
        rewind_to: Option<usize>,
        #[serde(default)]
        skip_if: Option<SkipCondition>,
        #[serde(default)]
        comment: Option<String>,
    },
    Widget {
        component_id: i32,
        #[serde(default)]
        make_slot: Option<i32>,
        #[serde(default)]
        make_item_id: Option<i32>,
        #[serde(default)]
        target_kind: Option<TargetKind>,
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        target_id: Option<i32>,
        #[serde(default)]
        tile: Option<[i32; 3]>,
        #[serde(default = "default_radius")]
        radius: i32,
        #[serde(default)]
        choices: Vec<String>,
        #[serde(default)]
        repeat: Option<u32>,
        #[serde(default)]
        until_chat: Option<String>,
        #[serde(default)]
        skip_if: Option<SkipCondition>,
        #[serde(default)]
        comment: Option<String>,
    },
    Wait {
        #[serde(default = "default_wait_ticks")]
        ticks: u16,
        #[serde(default)]
        until_chat: Option<String>,
        #[serde(default)]
        close_modal: bool,
        #[serde(default)]
        no_eat: bool,
        #[serde(default)]
        skip_if: Option<SkipCondition>,
        #[serde(default)]
        comment: Option<String>,
    },
    Custom {
        handler: String,
        #[serde(default)]
        args: serde_json::Value,
        #[serde(default)]
        skip_if: Option<SkipCondition>,
        #[serde(default)]
        comment: Option<String>,
    },
    Repeat {
        #[serde(default)]
        until: Option<SkipCondition>,
        #[serde(default = "default_repeat_max")]
        max_iters: u16,
        steps: Vec<QuestStep>,
        #[serde(default)]
        skip_if: Option<SkipCondition>,
        #[serde(default)]
        comment: Option<String>,
    },
    Call {
        name: String,
        #[serde(default)]
        skip_if: Option<SkipCondition>,
        #[serde(default)]
        comment: Option<String>,
    },
}

fn default_repeat_max() -> u16 {
    20
}

fn default_wait_ticks() -> u16 {
    3
}

fn default_one() -> i32 {
    1
}
fn default_one_u32() -> u32 {
    1
}

fn default_radius() -> i32 {
    6
}

fn default_walk_radius() -> i32 {
    2
}

const fn default_true() -> bool {
    true
}

fn default_combat_budget() -> u16 {
    600
}

impl QuestStep {
    pub fn allow_wilderness(&self) -> Option<bool> {
        match self {
            Self::Acquire {
                allow_wilderness, ..
            }
            | Self::Walk {
                allow_wilderness, ..
            }
            | Self::Interact {
                allow_wilderness, ..
            } => *allow_wilderness,
            _ => None,
        }
    }

    pub fn allow_teleports(&self) -> Option<bool> {
        match self {
            Self::Walk {
                allow_teleports, ..
            }
            | Self::Interact {
                allow_teleports, ..
            } => *allow_teleports,
            _ => None,
        }
    }

    pub fn summary(&self) -> String {
        if let Some(comment) = self.comment() {
            if !comment.trim().is_empty() {
                return comment.trim().to_owned();
            }
        }
        self.default_summary()
    }

    fn default_summary(&self) -> String {
        match self {
            Self::Talk { npc, .. } => format!("Talk to {}", npc.as_deref().unwrap_or("NPC")),
            Self::Interact { action, name, .. } => {
                format!("{action} {}", name.as_deref().unwrap_or("target"))
            }
            Self::Use { item, target, .. } => {
                format!("Use {item} on {}", target.as_deref().unwrap_or("target"))
            }
            Self::Acquire { item, qty, .. } => format!("Acquire {qty}x {item}"),
            Self::Equip { style, food_hp, .. } => format!(
                "Prepare gear ({:?}, food {} HP)",
                style.unwrap_or(GearStyle::Melee),
                food_hp.unwrap_or(0)
            ),
            Self::Combat { npc, npc_id, .. } => format!(
                "Defeat {}",
                npc.as_deref()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("NPC #{}", npc_id.unwrap_or(-1)))
            ),
            Self::Walk { tile, .. } => format!("Walk to ({}, {}, {})", tile[0], tile[1], tile[2]),
            Self::Custom { handler, .. } => format!("Puzzle: {handler}"),
            _ => self.default_summary_tail(),
        }
    }

    fn default_summary_tail(&self) -> String {
        match self {
            Self::Widget {
                component_id,
                target,
                ..
            } => match target.as_deref() {
                Some(t) => format!("Widget #{component_id} on {t}"),
                None => format!("Click widget #{component_id}"),
            },
            Self::Wait {
                ticks, until_chat, ..
            } => match until_chat.as_deref() {
                Some(msg) => format!("Wait for \"{msg}\""),
                None => format!("Wait {ticks} ticks"),
            },
            Self::Repeat { steps, .. } => format!("Repeat ({} steps)", steps.len()),
            Self::Call { name, .. } => format!("Call {name}"),
            _ => String::new(),
        }
    }

    pub fn rewind_to(&self) -> Option<usize> {
        match self {
            Self::Walk { rewind_to, .. }
            | Self::Interact { rewind_to, .. }
            | Self::Talk { rewind_to, .. }
            | Self::Use { rewind_to, .. } => *rewind_to,
            _ => None,
        }
    }

    pub fn comment(&self) -> Option<&str> {
        match self {
            Self::Talk { comment, .. }
            | Self::Interact { comment, .. }
            | Self::Use { comment, .. }
            | Self::Acquire { comment, .. }
            | Self::Equip { comment, .. }
            | Self::Combat { comment, .. }
            | Self::Walk { comment, .. }
            | Self::Widget { comment, .. }
            | Self::Wait { comment, .. }
            | Self::Custom { comment, .. }
            | Self::Repeat { comment, .. }
            | Self::Call { comment, .. } => comment.as_deref(),
        }
    }

    pub fn skip_if(&self) -> Option<&SkipCondition> {
        match self {
            Self::Talk { skip_if, .. }
            | Self::Interact { skip_if, .. }
            | Self::Use { skip_if, .. }
            | Self::Acquire { skip_if, .. }
            | Self::Equip { skip_if, .. }
            | Self::Combat { skip_if, .. }
            | Self::Walk { skip_if, .. }
            | Self::Widget { skip_if, .. }
            | Self::Wait { skip_if, .. }
            | Self::Custom { skip_if, .. }
            | Self::Repeat { skip_if, .. }
            | Self::Call { skip_if, .. } => skip_if.as_ref(),
        }
    }
}

pub fn tile_from_array(tile: [i32; 3]) -> WorldTile {
    WorldTile::new(tile[0], tile[1], tile[2])
}

const SLOT_ALIASES: &[(&str, WornSlot)] = &[
    ("head", WornSlot::Hat),
    ("helmet", WornSlot::Hat),
    ("helm", WornSlot::Hat),
    ("cape", WornSlot::Back),
    ("neck", WornSlot::Front),
    ("amulet", WornSlot::Front),
    ("weapon", WornSlot::RightHand),
    ("mainhand", WornSlot::RightHand),
    ("body", WornSlot::Torso),
    ("chest", WornSlot::Torso),
    ("shield", WornSlot::LeftHand),
    ("offhand", WornSlot::LeftHand),
    ("gloves", WornSlot::Hands),
    ("boots", WornSlot::Feet),
    ("ammo", WornSlot::Quiver),
    ("arrows", WornSlot::Quiver),
];

pub fn slot_from_id(id: &str) -> Option<WornSlot> {
    let norm = id.trim().to_ascii_lowercase();
    if let Some(slot) = WornSlot::ALL.iter().copied().find(|slot| slot.id() == norm) {
        return Some(slot);
    }
    SLOT_ALIASES
        .iter()
        .find(|(alias, _)| *alias == norm)
        .map(|(_, slot)| *slot)
}

pub fn resolve_item_id(data: &SelectedGameData, name_or_alias: &str) -> Option<i32> {
    let trimmed = name_or_alias.trim();
    if let Some(row) = data.item_by_alias(trimmed) {
        return Some(row.id);
    }
    data.items_by_name(trimmed)
        .find(|item| item.certificate_template == -1 && !item.stack_variant)
        .map(|item| item.id)
}

pub fn build_gear_request(
    style: Option<GearStyle>,
    locked_slots: &BTreeMap<String, String>,
    forbid_slots: &[String],
    data: &SelectedGameData,
) -> GearRequest {
    let mut req = GearRequest {
        style,
        include_bank: true,
        ..GearRequest::default()
    };
    for (slot_key, item_name) in locked_slots {
        if let (Some(slot), Some(id)) = (slot_from_id(slot_key), resolve_item_id(data, item_name)) {
            req.locked_slots.insert(slot, id);
        }
    }
    for slot_key in forbid_slots {
        if let Some(slot) = slot_from_id(slot_key) {
            req.forbid_slots.insert(slot);
        }
    }
    req
}

impl QuestDoc {
    /// Compile this quest's upfront [`PreflightSpec`] against `SelectedGameData`.
    pub fn to_preflight_spec(&self, data: &SelectedGameData) -> PreflightSpec {
        let items = self
            .items
            .iter()
            .map(|row| PreflightItem {
                item: row.item.clone(),
                qty: row.qty.max(1),
                method: row.method,
                optional: row.optional,
            })
            .collect();
        let skills = self
            .skills
            .iter()
            .map(|s| (s.skill.clone(), s.level))
            .collect();
        let gear = self
            .gear
            .as_ref()
            .map(|g| build_gear_request(g.style, &g.locked_slots, &g.forbid_slots, data));
        let food = self
            .food_hp
            .filter(|hp| *hp > 0)
            .map(|hp| FoodRequest::for_hp(hp, self.reserved_slots.unwrap_or(10)));
        PreflightSpec {
            quest_id: self.id.clone(),
            members: self.members,
            min_quest_points: self.min_qp,
            prereq_quests: self.prereqs.clone(),
            skills,
            items,
            gear,
            food,
            extra_coins: self.extra_coins,
        }
    }

    /// Resolve all `must_keep` item names/aliases into obj IDs.
    pub fn must_keep_ids(&self, data: &SelectedGameData) -> Vec<i32> {
        self.must_keep
            .iter()
            .filter_map(|name| resolve_item_id(data, name))
            .collect()
    }
}

/// Path of the checked-in JSON Schema for [`QuestDoc`].
#[cfg(feature = "path-schema")]
pub fn path_schema_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("paths/path.schema.json")
}

/// Render the JSON Schema for [`QuestDoc`] with object keys sorted, so the text does not depend on
/// whether `serde_json` preserves insertion order in the current feature set.
#[cfg(feature = "path-schema")]
pub fn render_path_schema() -> String {
    fn sorted(value: serde_json::Value) -> serde_json::Value {
        use serde_json::Value;
        match value {
            Value::Object(map) => {
                let mut entries: Vec<_> = map.into_iter().collect();
                entries.sort_by(|a, b| a.0.cmp(&b.0));
                Value::Object(entries.into_iter().map(|(k, v)| (k, sorted(v))).collect())
            }
            Value::Array(items) => Value::Array(items.into_iter().map(sorted).collect()),
            other => other,
        }
    }
    let schema = sorted(schemars::schema_for!(QuestDoc).to_value());
    let mut text = serde_json::to_string_pretty(&schema).expect("schema serializes");
    text.push('\n');
    text
}
