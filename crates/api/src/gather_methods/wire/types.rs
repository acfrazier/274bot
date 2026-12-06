//! Leaf wire types of `gathering.json`: cells, enums and small records that
//! carry no references to other wire types.

use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GapWire {
    pub code: String,
    pub sources: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Know<T> {
    Known { value: T },
    Partial { value: T, gaps: Vec<GapWire> },
    Unknown { gap: GapWire },
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum SkillWire {
    Woodcutting,
    Mining,
    Fishing,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum KindWire {
    Loc,
    Npc,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum ClassWire {
    Resource,
    Depleted,
    Hazard,
    Unclassified,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum ReqKindWire {
    Skill,
    Members,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
pub(super) enum EffectWire {
    YieldIntercepted,
    ProductSubstituted,
    StateGated,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OpWire {
    pub slot: u8,
    pub label: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ScaleWire {
    pub rule: String,
    pub min_ticks: u32,
    pub max_ticks: u32,
    pub sources: Vec<String>,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub(super) struct GateWire {
    pub skill: u8,
    pub level: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct YieldWire {
    pub item: i32,
    pub level: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AmountWire {
    pub item: i32,
    pub count: u32,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub(super) struct RegionWire {
    pub min_x: i32,
    pub min_z: i32,
    pub max_x: i32,
    pub max_z: i32,
    pub level: i32,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum LooseClassWire {
    Depleted,
    Unclassified,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum TickArmKindWire {
    Continuing,
    Ending,
    None,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum TickRollSignalWire {
    Always,
    Sometimes,
    Never,
}
