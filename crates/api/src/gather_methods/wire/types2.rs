//! Composite wire types of `gathering.json` (the records that reference the
//! leaf types) plus the entity table the decode resolves ids through.

use super::super::catalog::EntityKey;
use super::invalid;
use super::types::{
    AmountWire, ClassWire, EffectWire, GapWire, GateWire, KindWire, Know, LooseClassWire, OpWire,
    RegionWire, ReqKindWire, ScaleWire, SkillWire, TickArmKindWire, TickRollSignalWire, YieldWire,
};
use crate::game_data::GatherForbiddenState;
use crate::selected::FactError;
use serde::de::IgnoredAny;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RespawnWire {
    pub raw: u32,
    pub scale: Know<ScaleWire>,
    pub source: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TargetWire {
    pub kind: KindWire,
    pub id: i32,
    pub op: u8,
    pub class: ClassWire,
    pub respawn: Know<Option<RespawnWire>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ToolWire {
    pub item: i32,
    pub use_gate: Option<GateWire>,
    pub wield_gate: Option<GateWire>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TickArmToolWire {
    pub item: i32,
    pub native_arm: u8,
    pub no_gain: bool,
    pub skill_anim: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TickArmWire {
    pub kind: TickArmKindWire,
    pub roll_signal: TickRollSignalWire,
    pub delay_drop: bool,
    pub depletes: bool,
    pub native_arm: Option<u8>,
    pub act_min_d: u8,
    pub act_silent: bool,
    pub no_gain: Option<bool>,
    pub skill_anim: Option<i32>,
    pub roll_anim: Option<i32>,
    pub cast_anim: Option<i32>,
    pub fletch_anim: i32,
    pub tool_facts: Vec<TickArmToolWire>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RequirementWire {
    pub id: String,
    pub source: String,
    pub kind: ReqKindWire,
    #[serde(default)]
    pub skill: Option<u8>,
    #[serde(default)]
    pub level: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MethodWire {
    pub id: String,
    pub skill: SkillWire,
    pub resources: Vec<String>,
    pub op: Option<OpWire>,
    pub targets: Know<Vec<TargetWire>>,
    pub products: Know<Vec<YieldWire>>,
    pub tools: Know<Vec<ToolWire>>,
    pub tick_arm: TickArmWire,
    pub consumes: Know<Vec<AmountWire>>,
    pub requirements: Know<Vec<RequirementWire>>,
    pub spots: Know<()>,
    /// Content states that refuse the method while they hold (`monkey-form`).
    pub forbidden_states: Vec<GatherForbiddenState>,
    /// Source spans for this method-level fact.
    #[serde(rename = "sources")]
    pub _sources: IgnoredAny,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MovementWire {
    pub npc: i32,
    pub region: Know<Option<RegionWire>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ZoneWire {
    pub methods: Vec<String>,
    pub level: i32,
    pub min_x: i32,
    pub min_z: i32,
    pub max_x: i32,
    pub max_z: i32,
    pub effect: EffectWire,
    pub sources: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LooseWire {
    pub skill: SkillWire,
    pub kind: KindWire,
    pub id: i32,
    pub class: LooseClassWire,
    pub gap: Option<GapWire>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PlacementFile<'a> {
    pub file: &'a str,
    #[serde(borrow)]
    pub rows: Vec<&'a str>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Family<'a> {
    pub schema: u16,
    #[serde(borrow)]
    pub facts: Facts<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Facts<'a> {
    #[serde(borrow)]
    pub entities: Vec<&'a str>,
    pub hazard_npcs: Vec<i32>,
    pub incidental_gem_ids: Vec<i32>,
    pub methods: Vec<MethodWire>,
    pub loose: Vec<LooseWire>,
    pub zones: Vec<ZoneWire>,
    pub movements: Vec<MovementWire>,
    #[serde(borrow)]
    pub placements: Vec<PlacementFile<'a>>,
}

pub(super) struct Entity {
    pub key: EntityKey,
    pub alias: Arc<str>,
    pub width: u16,
    pub length: u16,
}

/// Entity rows sorted by key: the alias/footprint join every id in the family must resolve through.
pub(super) struct Table(pub(super) Vec<Entity>);

impl Table {
    pub(super) fn get(&self, key: EntityKey, what: &str) -> Result<&Entity, FactError> {
        self.0
            .binary_search_by_key(&key, |entity| entity.key)
            .map(|at| &self.0[at])
            .map_err(|_| invalid(format!("{what} {key:?} has no entity row")))
    }

    pub(super) fn aliases(&self) -> Vec<(EntityKey, Arc<str>)> {
        self.0
            .iter()
            .map(|entity| (entity.key, Arc::clone(&entity.alias)))
            .collect()
    }
}

/// One placement row parsed from a map file, before it is assigned to methods.
pub(super) struct Placed {
    pub file: u32,
    pub line: u32,
    pub level: i32,
    pub x: i32,
    pub z: i32,
    pub key: EntityKey,
    pub angle: u8,
}
