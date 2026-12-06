//! The methods phase: one wire method into its typed record, plus the
//! tick-arm validation every method carries.

mod tools;

use self::tools::{check_tool_coverage, checked_item, tool_facts_from_wire, tool_use};
use super::skill_of;
use crate::gather_methods::catalog::{
    GatherMethod, GatherSpot, GatherTarget, GatherYield, MethodExtra, RespawnFact, TargetClass,
    TickArm, TickArmKind, TickRollSignal, KIND_LOC, KIND_NPC,
};
use crate::gather_methods::wire::decoder::Decoder;
use crate::gather_methods::wire::invalid;
use crate::gather_methods::wire::types::{
    AmountWire, ClassWire, KindWire, Know, ReqKindWire, TickArmKindWire, TickRollSignalWire,
    YieldWire,
};
use crate::gather_methods::wire::types2::{
    MethodWire, RequirementWire, Table, TargetWire, TickArmWire,
};
use crate::selected::{
    EntityId, FactError, FactKey, ItemAmount, Knowledge, Requirement, RequirementAt,
    RequirementKind, SkillMinimum,
};
use std::collections::HashMap;
use std::sync::Arc;

impl Decoder {
    pub(super) fn build_method(
        &mut self,
        wire: MethodWire,
        table: &Table,
        by_id: &mut HashMap<Arc<str>, usize>,
    ) -> Result<(GatherMethod, MethodExtra, Know<()>), FactError> {
        let id = self.key(&wire.id);
        if by_id.insert(Arc::clone(&id.0), by_id.len()).is_some() {
            return Err(invalid(format!("duplicate method id {}", wire.id)));
        }
        let skill = skill_of(wire.skill);
        let resources = interned_resources(self, &wire.resources);
        let targets = self.cells(wire.targets, |this, target| {
            target_from_wire(this, table, target)
        })?;
        let products = self.cells(wire.products, |_, row| product_of(table, row))?;
        let tools = self.cells(wire.tools, |_, row| tool_use(table, row))?;
        let tick_arm = self.tick_arm(wire.tick_arm, table, &wire.id)?;
        check_tool_coverage(&wire.id, skill, &tools, &tick_arm)?;
        let consumes = self.cells(wire.consumes, |_, row| consumed_of(table, row))?;
        let requirements = self.cells(wire.requirements, |this, row| {
            requirement_from_wire(this, &id, row)
        })?;
        let op = wire.op.map(|op| (op.slot, self.strings.intern(&op.label)));
        let method = GatherMethod {
            id,
            skill,
            resources,
            targets,
            products,
            tools,
            tick_arm,
            consumes,
            requirements,
            spots: Knowledge::Known(Arc::<[GatherSpot]>::from(Vec::new())),
        };
        let extra = MethodExtra {
            op,
            forbidden: wire.forbidden_states.into_boxed_slice(),
            zones: Box::default(),
            buckets: Box::default(),
            first_spot: 0,
        };
        Ok((method, extra, wire.spots))
    }

    pub(super) fn tick_arm(
        &mut self,
        wire: TickArmWire,
        table: &Table,
        method_id: &str,
    ) -> Result<TickArm, FactError> {
        validate_tick_arm(method_id, &wire)?;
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
        } = wire;
        let tool_facts = tool_facts_from_wire(method_id, tool_facts_wire, table)?;
        Ok(TickArm {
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
        })
    }
}

fn interned_resources(decoder: &mut Decoder, resources: &[String]) -> Arc<[FactKey]> {
    let mut out = Vec::with_capacity(resources.len());
    for wire in resources {
        out.push(decoder.key(wire));
    }
    out.into()
}

fn product_of(table: &Table, row: YieldWire) -> Result<GatherYield, FactError> {
    Ok(GatherYield {
        item: checked_item(table, row.item, "product")?,
        level: row.level,
    })
}

fn consumed_of(table: &Table, row: AmountWire) -> Result<ItemAmount, FactError> {
    Ok(ItemAmount {
        item: checked_item(table, row.item, "consumed item")?,
        count: row.count,
    })
}

fn target_from_wire(
    decoder: &mut Decoder,
    table: &Table,
    target: TargetWire,
) -> Result<GatherTarget, FactError> {
    let (key, entity) = match target.kind {
        KindWire::Loc => ((KIND_LOC, target.id), EntityId::Loc(target.id)),
        KindWire::Npc => ((KIND_NPC, target.id), EntityId::Npc(target.id)),
    };
    table.get(key, "target")?;
    let respawn = decoder.know(target.respawn, respawn_opt)?;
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
}

fn requirement_from_wire(
    decoder: &mut Decoder,
    id: &FactKey,
    row: RequirementWire,
) -> Result<Requirement, FactError> {
    let source = decoder.span(&row.source)?;
    let kind = match (row.kind, row.skill, row.level) {
        (ReqKindWire::Skill, Some(skill), Some(level)) => {
            RequirementKind::Skill(SkillMinimum { skill, level })
        }
        (ReqKindWire::Members, None, None) => RequirementKind::MembersWorld,
        _ => return Err(invalid(format!("requirement {} is malformed", row.id))),
    };
    Ok(Requirement {
        id: decoder.key(&row.id),
        at: RequirementAt::Action(id.clone()),
        kind,
        source,
    })
}

fn validate_tick_arm(method_id: &str, wire: &TickArmWire) -> Result<(), FactError> {
    if wire.act_min_d > 1
        || wire.native_arm == Some(0)
        || wire.fletch_anim <= 0
        || [wire.skill_anim, wire.roll_anim, wire.cast_anim]
            .into_iter()
            .flatten()
            .any(|animation| animation <= 0)
    {
        return Err(invalid(format!(
            "method {} has invalid tick-arm timing or animation",
            method_id
        )));
    }
    Ok(())
}

fn respawn_opt(
    decoder: &mut Decoder,
    fact: Option<crate::gather_methods::wire::types2::RespawnWire>,
) -> Result<Option<RespawnFact>, FactError> {
    fact.map(|fact| decoder.respawn(fact)).transpose()
}
