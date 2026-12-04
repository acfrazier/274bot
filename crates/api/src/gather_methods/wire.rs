//! Wire format of `gathering.json` (extractor schema 4) and its decode into the typed catalog. Decoding runs once
//! per prepared catalog, off-pump; every violation is a typed `FactError`, nothing is defaulted or guessed.
//!
//! Field meanings mirror `tools/game-data/extractors/gathering.ts`: a `Know` cell is `known`, `partial` (rows plus
//! gaps) or `unknown` (a gap), refs are `file:first-last` source spans, and placement rows are
//! `line plane lx lz {l|n}id angle` grouped by map file.

use super::catalog::{
    entity_key, known_rows, Bucket, EntityKey, GatherCatalog, GatherMethod, GatherSkill,
    GatherSpot, GatherTarget, GatherYield, LooseClass, LooseEntity, MethodExtra, RespawnFact,
    RespawnScale, RockEntry, SpotId, TargetClass, TickArm, TickArmKind, TickArmTool,
    TickRollSignal, ToolUse, ZoneEffect, ZoneRule, KIND_LOC, KIND_NPC, KIND_OBJ,
};
use super::SceneRegionInput;
use crate::game_data::GatherForbiddenState;
use crate::selected::{
    EntityId, FactError, FactKey, FactStrings, Gap, ItemAmount, Knowledge, Requirement,
    RequirementAt, RequirementKind, SkillMinimum, SourceSpan,
};
use crate::WorldTile;
use serde::de::IgnoredAny;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;

/// The extractor schema this decoder reads from the local family file.
pub(super) const SCHEMA: u16 = 4;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Family<'a> {
    schema: u16,
    #[serde(borrow)]
    facts: Facts<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Facts<'a> {
    #[serde(borrow)]
    entities: Vec<&'a str>,
    hazard_npcs: Vec<i32>,
    incidental_gem_ids: Vec<i32>,
    methods: Vec<MethodWire>,
    loose: Vec<LooseWire>,
    zones: Vec<ZoneWire>,
    movements: Vec<MovementWire>,
    #[serde(borrow)]
    placements: Vec<PlacementFile<'a>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GapWire {
    code: String,
    sources: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "lowercase", deny_unknown_fields)]
enum Know<T> {
    Known { value: T },
    Partial { value: T, gaps: Vec<GapWire> },
    Unknown { gap: GapWire },
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum SkillWire {
    Woodcutting,
    Mining,
    Fishing,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum KindWire {
    Loc,
    Npc,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum ClassWire {
    Resource,
    Depleted,
    Hazard,
    Unclassified,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum ReqKindWire {
    Skill,
    Members,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
enum EffectWire {
    YieldIntercepted,
    ProductSubstituted,
    StateGated,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpWire {
    slot: u8,
    label: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScaleWire {
    rule: String,
    min_ticks: u32,
    max_ticks: u32,
    sources: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RespawnWire {
    raw: u32,
    scale: Know<ScaleWire>,
    source: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetWire {
    kind: KindWire,
    id: i32,
    op: u8,
    class: ClassWire,
    respawn: Know<Option<RespawnWire>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct YieldWire {
    item: i32,
    level: u16,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
struct GateWire {
    skill: u8,
    level: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolWire {
    item: i32,
    use_gate: Option<GateWire>,
    wield_gate: Option<GateWire>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum TickArmKindWire {
    Continuing,
    Ending,
    None,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum TickRollSignalWire {
    Always,
    Sometimes,
    Never,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TickArmToolWire {
    item: i32,
    native_arm: u8,
    no_gain: bool,
    skill_anim: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TickArmWire {
    kind: TickArmKindWire,
    roll_signal: TickRollSignalWire,
    delay_drop: bool,
    depletes: bool,
    native_arm: Option<u8>,
    act_min_d: u8,
    act_silent: bool,
    no_gain: Option<bool>,
    skill_anim: Option<i32>,
    roll_anim: Option<i32>,
    cast_anim: Option<i32>,
    fletch_anim: i32,
    tool_facts: Vec<TickArmToolWire>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AmountWire {
    item: i32,
    count: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequirementWire {
    id: String,
    source: String,
    kind: ReqKindWire,
    #[serde(default)]
    skill: Option<u8>,
    #[serde(default)]
    level: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MethodWire {
    id: String,
    skill: SkillWire,
    resources: Vec<String>,
    op: Option<OpWire>,
    targets: Know<Vec<TargetWire>>,
    products: Know<Vec<YieldWire>>,
    tools: Know<Vec<ToolWire>>,

    tick_arm: TickArmWire,
    consumes: Know<Vec<AmountWire>>,
    requirements: Know<Vec<RequirementWire>>,
    spots: Know<()>,
    /// Content states that refuse the method while they hold (`monkey-form`).
    forbidden_states: Vec<GatherForbiddenState>,
    /// Source spans for this method-level fact.
    #[serde(rename = "sources")]
    _sources: IgnoredAny,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
struct RegionWire {
    min_x: i32,
    min_z: i32,
    max_x: i32,
    max_z: i32,
    level: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MovementWire {
    npc: i32,
    region: Know<Option<RegionWire>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ZoneWire {
    methods: Vec<String>,
    level: i32,
    min_x: i32,
    min_z: i32,
    max_x: i32,
    max_z: i32,
    effect: EffectWire,
    sources: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LooseWire {
    skill: SkillWire,
    kind: KindWire,
    id: i32,
    class: LooseClassWire,
    gap: Option<GapWire>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum LooseClassWire {
    Depleted,
    Unclassified,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlacementFile<'a> {
    file: &'a str,
    #[serde(borrow)]
    rows: Vec<&'a str>,
}

fn invalid(reason: impl Into<String>) -> FactError {
    FactError::Invalid {
        source: SourceSpan {
            file: Arc::from("gathering.json"),
            first: 0,
            last: 0,
        },
        reason: Arc::from(reason.into()),
    }
}

/// Decode one local family file into the typed catalog.
pub(super) fn decode(bytes: &[u8]) -> Result<GatherCatalog, FactError> {
    let family: Family<'_> = serde_json::from_slice(bytes)
        .map_err(|error| invalid(format!("gathering family: {error}")))?;
    if family.schema != SCHEMA {
        return Err(FactError::Schema {
            expected: SCHEMA,
            actual: family.schema,
        });
    }
    Decoder::default().build(family.facts)
}

struct Entity {
    key: EntityKey,
    alias: Arc<str>,
    width: u16,
    length: u16,
}

/// Entity rows sorted by key: the alias/footprint join every id in the family must resolve through.
struct Table(Vec<Entity>);

impl Table {
    fn get(&self, key: EntityKey, what: &str) -> Result<&Entity, FactError> {
        self.0
            .binary_search_by_key(&key, |entity| entity.key)
            .map(|at| &self.0[at])
            .map_err(|_| invalid(format!("{what} {key:?} has no entity row")))
    }
}

/// One placement row parsed from a map file, before it is assigned to methods.
struct Placed {
    file: u32,
    line: u32,
    level: i32,
    x: i32,
    z: i32,
    key: EntityKey,
    angle: u8,
}

#[derive(Default)]
struct Decoder {
    strings: FactStrings,
}

type Cells<T> = Knowledge<Arc<[T]>>;

impl Decoder {
    fn span(&mut self, text: &str) -> Result<SourceSpan, FactError> {
        let bad = || invalid(format!("source ref {text:?} is not file:first-last"));
        let (file, range) = text.rsplit_once(':').ok_or_else(bad)?;
        let (first, last) = range.split_once('-').ok_or_else(bad)?;
        let (first, last): (u32, u32) = (
            first.parse().map_err(|_| bad())?,
            last.parse().map_err(|_| bad())?,
        );
        if file.is_empty() || first == 0 || last < first {
            return Err(bad());
        }
        Ok(SourceSpan {
            file: self.strings.intern(file),
            first,
            last,
        })
    }

    fn spans(&mut self, refs: &[String]) -> Result<Arc<[SourceSpan]>, FactError> {
        refs.iter().map(|text| self.span(text)).collect()
    }

    fn gap(&mut self, wire: GapWire) -> Result<Gap, FactError> {
        if wire.code.is_empty() {
            return Err(invalid("a gap must carry a code"));
        }
        Ok(Gap {
            code: self.strings.intern(&wire.code),
            sources: self.spans(&wire.sources)?,
        })
    }

    fn key(&mut self, text: &str) -> FactKey {
        FactKey(self.strings.intern(text))
    }

    fn know<T, U>(
        &mut self,
        wire: Know<T>,
        convert: impl FnOnce(&mut Self, T) -> Result<U, FactError>,
    ) -> Result<Knowledge<U>, FactError> {
        Ok(match wire {
            Know::Known { value } => Knowledge::Known(convert(self, value)?),
            Know::Partial { value, gaps } => {
                if gaps.is_empty() {
                    return Err(invalid("a partial fact must carry at least one gap"));
                }
                let known = convert(self, value)?;
                let gaps = gaps
                    .into_iter()
                    .map(|gap| self.gap(gap))
                    .collect::<Result<Arc<[Gap]>, _>>()?;
                Knowledge::Partial { known, gaps }
            }
            Know::Unknown { gap } => Knowledge::Unknown(self.gap(gap)?),
        })
    }

    fn cells<T, U>(
        &mut self,
        wire: Know<Vec<T>>,
        mut convert: impl FnMut(&mut Self, T) -> Result<U, FactError>,
    ) -> Result<Cells<U>, FactError> {
        self.know(wire, |this, rows| {
            rows.into_iter().map(|row| convert(this, row)).collect()
        })
    }

    fn build(mut self, facts: Facts) -> Result<GatherCatalog, FactError> {
        let table = parse_entities(&facts.entities)?;
        let hazard_npcs = checked_entity_ids(facts.hazard_npcs, &table, KIND_NPC, "hazard NPC")?;
        let incidental_gem_ids =
            checked_entity_ids(facts.incidental_gem_ids, &table, KIND_OBJ, "incidental gem")?;

        // Convert every method except its placements, which need every method's target set first.
        let mut methods: Vec<GatherMethod> = Vec::with_capacity(facts.methods.len());
        let mut extras: Vec<MethodExtra> = Vec::with_capacity(facts.methods.len());
        let mut span_states: Vec<Know<()>> = Vec::with_capacity(facts.methods.len());
        let mut by_id: HashMap<Arc<str>, usize> = HashMap::with_capacity(facts.methods.len());
        for wire in facts.methods {
            let id = self.key(&wire.id);
            if by_id.insert(Arc::clone(&id.0), methods.len()).is_some() {
                return Err(invalid(format!("duplicate method id {}", wire.id)));
            }
            let skill = match wire.skill {
                SkillWire::Woodcutting => GatherSkill::Woodcutting,
                SkillWire::Mining => GatherSkill::Mining,
                SkillWire::Fishing => GatherSkill::Fishing,
            };
            let resources = wire.resources.iter().map(|key| self.key(key)).collect();
            let targets = self.cells(wire.targets, |this, target| {
                let (key, entity) = match target.kind {
                    KindWire::Loc => ((KIND_LOC, target.id), EntityId::Loc(target.id)),
                    KindWire::Npc => ((KIND_NPC, target.id), EntityId::Npc(target.id)),
                };
                table.get(key, "target")?;
                let respawn = this.know(target.respawn, |this, fact| {
                    fact.map(|fact| this.respawn(fact)).transpose()
                })?;
                Ok(GatherTarget {
                    entity,
                    op: target.op,
                    class: match target.class {
                        ClassWire::Resource => TargetClass::Resource,
                        ClassWire::Depleted => TargetClass::Depleted,
                        ClassWire::Hazard => TargetClass::Hazard,
                        ClassWire::Unclassified => TargetClass::Unclassified,
                    },
                    respawn,
                })
            })?;
            let item = |item: i32, what: &str| table.get((KIND_OBJ, item), what).map(|_| item);
            let products = self.cells(wire.products, |_, row| {
                Ok(GatherYield {
                    item: item(row.item, "product")?,
                    level: row.level,
                })
            })?;
            let tools = self.cells(wire.tools, |_, row| {
                let gate = |gate: Option<GateWire>| {
                    gate.map(|gate| SkillMinimum {
                        skill: gate.skill,
                        level: gate.level,
                    })
                };
                Ok(ToolUse {
                    item: item(row.item, "tool")?,
                    use_gate: gate(row.use_gate),
                    wield_gate: gate(row.wield_gate),
                })
            })?;
            let TickArmWire {
                kind,
                roll_signal,
                delay_drop,
                depletes,
                native_arm,
                act_min_d,
                act_silent,
                no_gain,
                skill_anim,
                roll_anim,
                cast_anim,
                fletch_anim,
                tool_facts: tool_facts_wire,
            } = wire.tick_arm;
            if act_min_d > 1
                || native_arm == Some(0)
                || fletch_anim <= 0
                || [skill_anim, roll_anim, cast_anim]
                    .into_iter()
                    .flatten()
                    .any(|animation| animation <= 0)
            {
                return Err(invalid(format!(
                    "method {} has invalid tick-arm timing or animation",
                    wire.id
                )));
            }
            let mut previous_item = None;
            let mut tool_facts = Vec::with_capacity(tool_facts_wire.len());
            for tool in tool_facts_wire {
                if previous_item.is_some_and(|previous| previous >= tool.item)
                    || tool.native_arm == 0
                    || tool.skill_anim <= 0
                {
                    return Err(invalid(format!(
                        "method {} has unsorted or invalid tick-arm tool facts",
                        wire.id
                    )));
                }
                item(tool.item, "tick-arm tool")?;
                previous_item = Some(tool.item);
                tool_facts.push(TickArmTool {
                    item: tool.item,
                    native_arm: tool.native_arm,
                    no_gain: tool.no_gain,
                    skill_anim: tool.skill_anim,
                });
            }
            let tool_facts: Arc<[TickArmTool]> = tool_facts.into();
            let tick_arm = TickArm {
                kind: match kind {
                    TickArmKindWire::Continuing => TickArmKind::Continuing,
                    TickArmKindWire::Ending => TickArmKind::Ending,
                    TickArmKindWire::None => TickArmKind::None,
                },
                roll_signal: match roll_signal {
                    TickRollSignalWire::Always => TickRollSignal::Always,
                    TickRollSignalWire::Sometimes => TickRollSignal::Sometimes,
                    TickRollSignalWire::Never => TickRollSignal::Never,
                },
                delay_drop,
                depletes,
                native_arm,
                act_min_d,
                act_silent,
                no_gain,
                skill_anim,
                roll_anim,
                cast_anim,
                fletch_anim: Some(fletch_anim),
                tool_facts,
            };
            if skill == GatherSkill::Fishing {
                if !tick_arm.tool_facts.is_empty() {
                    return Err(invalid(format!(
                        "fishing method {} has tick-arm tool facts",
                        wire.id
                    )));
                }
            } else {
                let method_tools = known_rows(&tools);
                if method_tools.len() != tick_arm.tool_facts.len()
                    || method_tools
                        .iter()
                        .any(|tool| tick_arm.for_tool(tool.item).is_none())
                {
                    return Err(invalid(format!(
                        "method {} tick-arm tool facts do not cover its tools",
                        wire.id
                    )));
                }
            }
            let consumes = self.cells(wire.consumes, |_, row| {
                Ok(ItemAmount {
                    item: item(row.item, "consumed item")?,
                    count: row.count,
                })
            })?;
            let requirements = self.cells(wire.requirements, |this, row| {
                let source = this.span(&row.source)?;
                let kind = match (row.kind, row.skill, row.level) {
                    (ReqKindWire::Skill, Some(skill), Some(level)) => {
                        RequirementKind::Skill(SkillMinimum { skill, level })
                    }
                    (ReqKindWire::Members, None, None) => RequirementKind::MembersWorld,
                    _ => return Err(invalid(format!("requirement {} is malformed", row.id))),
                };
                Ok(Requirement {
                    id: this.key(&row.id),
                    at: RequirementAt::Action(id.clone()),
                    kind,
                    source,
                })
            })?;
            let op = wire.op.map(|op| (op.slot, self.strings.intern(&op.label)));
            let placeholder = Knowledge::Known(Arc::<[GatherSpot]>::from(Vec::new()));
            methods.push(GatherMethod {
                id,
                skill,
                resources,
                targets,
                products,
                tools,
                tick_arm,
                consumes,
                requirements,
                spots: placeholder,
            });
            extras.push(MethodExtra {
                op,
                forbidden: wire.forbidden_states.into_boxed_slice(),
                zones: Box::default(),
                buckets: Box::default(),
                first_spot: 0,
            });
            span_states.push(wire.spots);
        }

        // Placements: parse every map row once, then hand each method the rows of its resource targets.
        let (files, placed) = self.parse_placements(&facts.placements, &table)?;
        let mut rows_by_entity: HashMap<EntityKey, Vec<u32>> = HashMap::new();
        for (index, row) in placed.iter().enumerate() {
            rows_by_entity
                .entry(row.key)
                .or_default()
                .push(index as u32);
        }
        let movements = self.movements(facts.movements)?;
        let mut next_spot = 0u32;
        for ((method, extra), state) in methods.iter_mut().zip(&mut extras).zip(span_states) {
            let keys = resource_keys(method);
            if matches!(state, Know::Unknown { .. }) {
                method.spots =
                    self.know(state, |_, ()| Ok(Arc::<[GatherSpot]>::from(Vec::new())))?;
                extra.first_spot = next_spot;
                continue;
            }
            if matches!(method.targets, Knowledge::Unknown(_)) {
                return Err(invalid(format!(
                    "method {} has placements without targets",
                    method.id.0
                )));
            }
            let mut order: Vec<u32> = keys
                .iter()
                .flat_map(|key| rows_by_entity.get(key).into_iter().flatten().copied())
                .collect();
            order.sort_unstable_by_key(|at| {
                let row = &placed[*at as usize];
                (
                    row.level,
                    row.x >> 6,
                    row.z >> 6,
                    row.x,
                    row.z,
                    row.key,
                    row.file,
                    row.line,
                )
            });
            let mut spots: Vec<GatherSpot> = Vec::with_capacity(order.len());
            let mut buckets: Vec<Bucket> = Vec::new();
            for (offset, at) in order.iter().enumerate() {
                let row = &placed[*at as usize];
                let entity = table.get(row.key, "placed")?;
                let (width, length) = if row.angle & 1 == 1 {
                    (entity.length, entity.width)
                } else {
                    (entity.width, entity.length)
                };
                let movement = match row.key.0 {
                    KIND_NPC => movements
                        .get(&row.key.1)
                        .cloned()
                        .ok_or_else(|| invalid(format!("npc {} has no movement row", row.key.1)))?,
                    _ => Knowledge::Known(None),
                };
                let (mx, mz) = (row.x >> 6, row.z >> 6);
                match buckets.last_mut() {
                    Some(last) if (last.level, last.mx, last.mz) == (row.level, mx, mz) => {
                        last.end = offset as u32 + 1;
                    }
                    _ => buckets.push(Bucket {
                        level: row.level,
                        mx,
                        mz,
                        start: offset as u32,
                        end: offset as u32 + 1,
                    }),
                }
                spots.push(GatherSpot {
                    id: SpotId(
                        next_spot
                            .checked_add(offset as u32)
                            .ok_or_else(|| invalid("placement ids overflow"))?,
                    ),
                    entity: match row.key.0 {
                        KIND_LOC => EntityId::Loc(row.key.1),
                        _ => EntityId::Npc(row.key.1),
                    },
                    origin: WorldTile {
                        x: row.x,
                        z: row.z,
                        level: row.level,
                    },
                    width,
                    length,
                    movement,
                    source: SourceSpan {
                        file: Arc::clone(&files[row.file as usize]),
                        first: row.line,
                        last: row.line,
                    },
                });
            }
            extra.first_spot = next_spot;
            next_spot = next_spot
                .checked_add(spots.len() as u32)
                .ok_or_else(|| invalid("placement ids overflow"))?;
            extra.buckets = buckets.into_boxed_slice();
            let rows: Arc<[GatherSpot]> = spots.into();
            method.spots = match state {
                Know::Known { .. } => Knowledge::Known(rows),
                Know::Partial { gaps, .. } => {
                    if gaps.is_empty() {
                        return Err(invalid("a partial fact must carry at least one gap"));
                    }
                    Knowledge::Partial {
                        known: rows,
                        gaps: gaps
                            .into_iter()
                            .map(|gap| self.gap(gap))
                            .collect::<Result<Arc<[Gap]>, _>>()?,
                    }
                }
                Know::Unknown { .. } => unreachable!("handled above"),
            };
        }

        // Zones name methods by id; each method keeps the indices of its own rules.
        let mut zones: Vec<ZoneRule> = Vec::with_capacity(facts.zones.len());
        let mut method_zones: Vec<Vec<u16>> = vec![Vec::new(); methods.len()];
        for wire in facts.zones {
            let index = u16::try_from(zones.len()).map_err(|_| invalid("too many zone rules"))?;
            if wire.min_x > wire.max_x || wire.min_z > wire.max_z {
                return Err(invalid("zone rectangle is inverted"));
            }
            for name in &wire.methods {
                let at = *by_id
                    .get(name.as_str())
                    .ok_or_else(|| invalid(format!("zone names unknown method {name}")))?;
                method_zones[at].push(index);
            }
            zones.push(ZoneRule {
                level: wire.level,
                min_x: wire.min_x,
                min_z: wire.min_z,
                max_x: wire.max_x,
                max_z: wire.max_z,
                effect: match wire.effect {
                    EffectWire::YieldIntercepted => ZoneEffect::YieldIntercepted,
                    EffectWire::ProductSubstituted => ZoneEffect::ProductSubstituted,
                    EffectWire::StateGated => ZoneEffect::StateGated,
                },
                sources: self.spans(&wire.sources)?,
            });
        }
        for (extra, indices) in extras.iter_mut().zip(method_zones) {
            extra.zones = indices.into_boxed_slice();
        }

        // Entities the extraction saw but offers no method for.
        let mut loose = Vec::with_capacity(facts.loose.len());
        for wire in facts.loose {
            let (key, entity) = match wire.kind {
                KindWire::Loc => ((KIND_LOC, wire.id), EntityId::Loc(wire.id)),
                KindWire::Npc => ((KIND_NPC, wire.id), EntityId::Npc(wire.id)),
            };
            table.get(key, "loose")?;
            let class = match wire.class {
                LooseClassWire::Depleted => LooseClass::Depleted,
                LooseClassWire::Unclassified => LooseClass::Unclassified,
            };
            let gap = wire.gap.map(|gap| self.gap(gap)).transpose()?;
            if class == LooseClass::Unclassified && gap.is_none() {
                return Err(invalid(format!(
                    "unclassified {key:?} must say why it is unclassified"
                )));
            }
            loose.push(LooseEntity {
                skill: match wire.skill {
                    SkillWire::Woodcutting => GatherSkill::Woodcutting,
                    SkillWire::Mining => GatherSkill::Mining,
                    SkillWire::Fishing => GatherSkill::Fishing,
                },
                entity,
                class,
                gap,
            });
        }

        let rocks = rock_classes(&methods, &loose)?;
        Ok(GatherCatalog {
            hazard_npcs,
            incidental_gem_ids,
            methods: methods.into_boxed_slice(),
            by_id,
            extras: extras.into_boxed_slice(),
            zones: zones.into_boxed_slice(),
            aliases: table
                .0
                .iter()
                .map(|entity| (entity.key, Arc::clone(&entity.alias)))
                .collect(),
            loose: loose.into_boxed_slice(),
            rocks,
        })
    }

    fn respawn(&mut self, wire: RespawnWire) -> Result<RespawnFact, FactError> {
        let source = self.span(&wire.source)?;
        let scale = self.know(wire.scale, |this, scale| {
            if scale.min_ticks > scale.max_ticks {
                return Err(invalid("respawn scale bounds are inverted"));
            }
            Ok(RespawnScale {
                rule: this.key(&scale.rule),
                min_ticks: scale.min_ticks,
                max_ticks: scale.max_ticks,
                sources: this.spans(&scale.sources)?,
            })
        })?;
        Ok(RespawnFact {
            raw: wire.raw,
            scale,
            source,
        })
    }

    fn movements(
        &mut self,
        wires: Vec<MovementWire>,
    ) -> Result<HashMap<i32, Knowledge<Option<SceneRegionInput>>>, FactError> {
        let mut out = HashMap::with_capacity(wires.len());
        for wire in wires {
            let region = self.know(wire.region, |_, region| {
                Ok(region.map(|region| SceneRegionInput {
                    min_x: region.min_x,
                    min_z: region.min_z,
                    max_x: region.max_x,
                    max_z: region.max_z,
                    level: region.level,
                }))
            })?;
            if out.insert(wire.npc, region).is_some() {
                return Err(invalid(format!("npc {} has two movement rows", wire.npc)));
            }
        }
        Ok(out)
    }

    fn parse_placements(
        &mut self,
        files: &[PlacementFile],
        table: &Table,
    ) -> Result<(Vec<Arc<str>>, Vec<Placed>), FactError> {
        let mut names = Vec::with_capacity(files.len());
        let mut placed = Vec::with_capacity(files.iter().map(|file| file.rows.len()).sum());
        for (index, file) in files.iter().enumerate() {
            let bad =
                |row: &str| invalid(format!("{}: malformed placement row {row:?}", file.file));
            let (mx, mz) = file
                .file
                .strip_prefix("maps/m")
                .and_then(|rest| rest.strip_suffix(".jm2"))
                .and_then(|rest| rest.split_once('_'))
                .and_then(|(mx, mz)| Some((mx.parse::<i32>().ok()?, mz.parse::<i32>().ok()?)))
                .ok_or_else(|| invalid(format!("{}: not a map file name", file.file)))?;
            names.push(self.strings.intern(file.file));
            for row in &file.rows {
                let bad_row = || bad(row);
                let mut parts = row.split(' ');
                let (Some(line), Some(level), Some(lx), Some(lz), Some(entity), Some(angle), None) = (
                    parts.next(),
                    parts.next(),
                    parts.next(),
                    parts.next(),
                    parts.next(),
                    parts.next(),
                    parts.next(),
                ) else {
                    return Err(bad_row());
                };
                let number = |text: &str| text.parse::<i32>().map_err(|_| bad_row());
                let (line, level, lx, lz, angle) = (
                    number(line)?,
                    number(level)?,
                    number(lx)?,
                    number(lz)?,
                    number(angle)?,
                );
                if line < 1
                    || !(0..4).contains(&level)
                    || !(0..64).contains(&lx)
                    || !(0..64).contains(&lz)
                    || !(0..4).contains(&angle)
                {
                    return Err(bad_row());
                }
                let (kind, id) = entity.split_at(entity.len().min(1));
                let key = (
                    match kind {
                        "l" => KIND_LOC,
                        "n" => KIND_NPC,
                        _ => return Err(bad_row()),
                    },
                    id.parse::<i32>().map_err(|_| bad_row())?,
                );
                table.get(key, "placed")?;
                placed.push(Placed {
                    file: index as u32,
                    line: line as u32,
                    level,
                    x: mx * 64 + lx,
                    z: mz * 64 + lz,
                    key,
                    angle: angle as u8,
                });
            }
        }
        Ok((names, placed))
    }
}

fn parse_entities(lines: &[&str]) -> Result<Table, FactError> {
    let mut entities = Vec::with_capacity(lines.len());
    for line in lines {
        let bad = || invalid(format!("entity row {line:?} is malformed"));
        let mut parts = line.split(' ');
        let kind = match parts.next() {
            Some("loc") => KIND_LOC,
            Some("npc") => KIND_NPC,
            Some("obj") => KIND_OBJ,
            _ => return Err(bad()),
        };
        let id: i32 = parts
            .next()
            .and_then(|id| id.parse().ok())
            .ok_or_else(bad)?;
        let alias = parts
            .next()
            .filter(|alias| !alias.is_empty())
            .ok_or_else(bad)?;
        let (width, length) = if kind == KIND_LOC {
            let mut dimension = || -> Result<u16, FactError> {
                let value: u16 = parts
                    .next()
                    .and_then(|part| part.parse().ok())
                    .ok_or_else(bad)?;
                if (1..=255).contains(&value) {
                    Ok(value)
                } else {
                    Err(bad())
                }
            };
            (dimension()?, dimension()?)
        } else {
            (1, 1)
        };
        if parts.next().is_some() {
            return Err(bad());
        }
        entities.push(Entity {
            key: (kind, id),
            alias: Arc::from(alias),
            width,
            length,
        });
    }
    entities.sort_unstable_by_key(|entity| entity.key);
    if let Some(pair) = entities.windows(2).find(|pair| pair[0].key == pair[1].key) {
        return Err(invalid(format!("duplicate entity row {:?}", pair[0].key)));
    }
    Ok(Table(entities))
}

fn checked_entity_ids(
    ids: Vec<i32>,
    table: &Table,
    kind: u8,
    what: &str,
) -> Result<Arc<[i32]>, FactError> {
    if ids.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(invalid(format!("{what} ids must be sorted and unique")));
    }
    for id in &ids {
        table.get((kind, *id), what)?;
    }
    Ok(ids.into())
}

/// Sorted, distinct entity keys of a method's resource-class targets: the entities whose placements are its spots.
fn resource_keys(method: &GatherMethod) -> Vec<EntityKey> {
    let mut keys: Vec<EntityKey> = super::catalog::known_rows(&method.targets)
        .iter()
        .filter(|target| target.class == TargetClass::Resource)
        .map(|target| entity_key(target.entity))
        .collect();
    keys.sort_unstable();
    keys.dedup();
    keys
}

/// Every mining loc the extraction saw, classified once: target classes from methods (ambiguous method links are
/// dropped, never guessed) and loose depleted/unclassified rocks with their gaps.
fn rock_classes(
    methods: &[GatherMethod],
    loose: &[LooseEntity],
) -> Result<HashMap<i32, RockEntry>, FactError> {
    let mut rocks: HashMap<i32, RockEntry> = HashMap::new();
    let mut add = |loc: i32,
                   class: TargetClass,
                   method: Option<usize>,
                   gap: Option<Gap>|
     -> Result<(), FactError> {
        match rocks.get_mut(&loc) {
            None => {
                rocks.insert(loc, RockEntry { class, method, gap });
            }
            Some(existing) if existing.class == class => {
                if existing.method != method {
                    existing.method = None;
                }
            }
            Some(_) => return Err(invalid(format!("rock loc {loc} has two classes"))),
        }
        Ok(())
    };
    for (index, method) in methods.iter().enumerate() {
        if method.skill != GatherSkill::Mining {
            continue;
        }
        for target in super::catalog::known_rows(&method.targets) {
            if let EntityId::Loc(loc) = target.entity {
                add(loc, target.class, Some(index), None)?;
            }
        }
    }
    for entity in loose {
        if entity.skill != GatherSkill::Mining {
            continue;
        }
        if let EntityId::Loc(loc) = entity.entity {
            let class = match entity.class {
                LooseClass::Depleted => TargetClass::Depleted,
                LooseClass::Unclassified => TargetClass::Unclassified,
            };
            add(loc, class, None, entity.gap.clone())?;
        }
    }
    Ok(rocks)
}

