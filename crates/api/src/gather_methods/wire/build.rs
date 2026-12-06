//! The catalog build: one phase per part of the decoded family, each a small
//! function so every validation error stays a typed `FactError`.

mod methods;
mod place;
mod zones;

use crate::gather_methods::catalog::{
    GatherCatalog, GatherMethod, GatherSkill, LooseClass, LooseEntity, MethodExtra, KIND_LOC,
    KIND_NPC, KIND_OBJ,
};
use crate::gather_methods::wire::decoder::Decoder;
use crate::gather_methods::wire::entities::{checked_entity_ids, parse_entities, rock_classes};
use crate::gather_methods::wire::invalid;
use crate::gather_methods::wire::types::{KindWire, Know, SkillWire};
use crate::gather_methods::wire::types2::{Facts, LooseWire, MethodWire, Table};
use crate::selected::{EntityId, FactError};
use std::collections::HashMap;
use std::sync::Arc;

/// The methods phase output: converted methods, their per-method extras and
/// the id index the zone phase resolves names through.
struct Built {
    methods: Vec<GatherMethod>,
    extras: Vec<MethodExtra>,
    by_id: HashMap<Arc<str>, usize>,
    span_states: Vec<Know<()>>,
}

impl Decoder {
    pub(super) fn build(mut self, facts: Facts) -> Result<GatherCatalog, FactError> {
        let table = parse_entities(&facts.entities)?;
        let hazard_npcs = checked_entity_ids(facts.hazard_npcs, &table, KIND_NPC, "hazard NPC")?;
        let incidental_gem_ids =
            checked_entity_ids(facts.incidental_gem_ids, &table, KIND_OBJ, "incidental gem")?;
        let mut built = self.build_methods(facts.methods, &table)?;
        self.attach_placements(&mut built, facts.placements, facts.movements, &table)?;
        let zones = self.build_zones(facts.zones, &built.by_id, &mut built.extras)?;
        let loose = self.build_loose(facts.loose, &table)?;
        let rocks = rock_classes(&built.methods, &loose)?;
        Ok(GatherCatalog {
            hazard_npcs,
            incidental_gem_ids,
            methods: built.methods.into_boxed_slice(),
            by_id: built.by_id,
            extras: built.extras.into_boxed_slice(),
            zones: zones.into_boxed_slice(),
            aliases: table.aliases().into_boxed_slice(),
            loose: loose.into_boxed_slice(),
            rocks,
        })
    }

    fn build_methods(&mut self, wires: Vec<MethodWire>, table: &Table) -> Result<Built, FactError> {
        let mut built = Built {
            methods: Vec::with_capacity(wires.len()),
            extras: Vec::with_capacity(wires.len()),
            by_id: HashMap::with_capacity(wires.len()),
            span_states: Vec::with_capacity(wires.len()),
        };
        for wire in wires {
            let (method, extra, span_state) = self.build_method(wire, table, &mut built.by_id)?;
            built.methods.push(method);
            built.extras.push(extra);
            built.span_states.push(span_state);
        }
        Ok(built)
    }

    fn build_loose(
        &mut self,
        wires: Vec<LooseWire>,
        table: &Table,
    ) -> Result<Vec<LooseEntity>, FactError> {
        let mut loose = Vec::with_capacity(wires.len());
        for wire in wires {
            loose.push(self.loose_entity(wire, table)?);
        }
        Ok(loose)
    }

    fn loose_entity(&mut self, wire: LooseWire, table: &Table) -> Result<LooseEntity, FactError> {
        let (key, entity) = match wire.kind {
            KindWire::Loc => ((KIND_LOC, wire.id), EntityId::Loc(wire.id)),
            KindWire::Npc => ((KIND_NPC, wire.id), EntityId::Npc(wire.id)),
        };
        table.get(key, "loose")?;
        let class = match wire.class {
            super::types::LooseClassWire::Depleted => LooseClass::Depleted,
            super::types::LooseClassWire::Unclassified => LooseClass::Unclassified,
        };
        let gap = wire.gap.map(|gap| self.gap(gap)).transpose()?;
        if class == LooseClass::Unclassified && gap.is_none() {
            return Err(invalid(format!(
                "unclassified {key:?} must say why it is unclassified"
            )));
        }
        Ok(LooseEntity {
            skill: skill_of(wire.skill),
            entity,
            class,
            gap,
        })
    }
}

pub(super) fn skill_of(skill: SkillWire) -> GatherSkill {
    match skill {
        SkillWire::Woodcutting => GatherSkill::Woodcutting,
        SkillWire::Mining => GatherSkill::Mining,
        SkillWire::Fishing => GatherSkill::Fishing,
    }
}
