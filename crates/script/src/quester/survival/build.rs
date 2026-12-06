//! Compiles a Path's survival table: stage exposures, kits, and crossing zones.
use super::{CompiledSurvival, FoodZone, StageSurvival};
use crate::combat::risk::{self, RiskTables, SupplyExposure};
use crate::combat::tables::CombatTables;
use crate::combat::{CombatRequest, CompiledKit, Target};
use crate::quester::compile::{CompileContext, CompileError, CompiledSequence, CompiledStep};
use crate::quester::path::{PathRoleDocument, QuestHeaderDocument, SequenceDocument};
use nav_planner::contract::{ZoneTableView, ZoneView};
use std::sync::Arc;

impl CompiledSurvival {
    pub(in crate::quester) fn compile(
        sequences: &[CompiledSequence],
        role: &PathRoleDocument,
        header: &QuestHeaderDocument,
        cx: &CompileContext<'_>,
        zones: Option<ZoneTableView<'_>>,
        prelude: &[CompiledStep],
    ) -> Result<Option<Arc<Self>>, CompileError> {
        if !has_obligation(sequences, role, prelude) {
            return Ok(None);
        }
        let revision = match cx.selected.revision() {
            274 => api::selected::ClientRevision::R274,
            289 => api::selected::ClientRevision::R289,
            377 => api::selected::ClientRevision::R377,
            _ => return Err(CompileError::code("combat-tables-unavailable")),
        };
        let selected = api::game_data::for_revision(revision)
            .map_err(|_| CompileError::code("combat-tables-unavailable"))?;
        let tables = CombatTables::build(selected)
            .map_err(|_| CompileError::code("combat-tables-unavailable"))?;
        let risks = RiskTables::build(&tables);
        let choices = compile_choices(header, cx)?;
        let sources = StageSources {
            role,
            header,
            cx,
            zones,
            prelude,
            risks: &risks,
        };
        let mut stages = Vec::with_capacity(sequences.len());
        for (sequence, authored) in sequences.iter().zip(&role.sequences) {
            stages.push(sources.compile_stage(sequence, authored)?);
        }
        let equipment_slots = stages
            .iter()
            .fold(0, |mask, stage| mask | stage.inventory.equipment_slots);
        Ok(Some(Arc::new(Self {
            tables,
            stages: stages.into_boxed_slice(),
            choices,
            equipment_slots,
        })))
    }
}

/// True when some sequence, prelude step, or authored step can cross or fight.
fn has_obligation(
    sequences: &[CompiledSequence],
    role: &PathRoleDocument,
    prelude: &[CompiledStep],
) -> bool {
    sequences.iter().any(sequence_obligates)
        || prelude.iter().any(step_fights)
        || role
            .sequences
            .iter()
            .flat_map(|sequence| &sequence.steps)
            .chain(&role.prelude)
            .any(|step| has_crossing(&step.args))
}

fn sequence_obligates(sequence: &CompiledSequence) -> bool {
    !sequence.cross.is_empty() || sequence.steps.iter().any(step_fights)
}

fn step_fights(step: &CompiledStep) -> bool {
    step.plan.combat_request().is_some()
}

/// True when a step's arguments name at least one crossing zone.
fn has_crossing(args: &serde_json::Value) -> bool {
    let mut present = false;
    walk_crossings(args, &mut |_| present = true);
    present
}

fn compile_choices(
    header: &QuestHeaderDocument,
    cx: &CompileContext<'_>,
) -> Result<Box<[Arc<CompiledKit>]>, CompileError> {
    let mut choices = Vec::new();
    for name in header.loadouts.keys() {
        let name = name.as_str();
        let qualified = format!("{}/{}", cx.path.0, name);
        let row = cx
            .loadouts
            .resolve(&qualified)
            .ok_or_else(|| CompileError::code("unknown-loadout"))?
            .row();
        // Utility loadouts are not alternative combat equipment.
        if row.unassigned.is_empty() && !row.worn.is_empty() {
            choices.push(crate::quester::families::combat::compile_kit(name, cx)?);
        }
    }
    Ok(choices.into_boxed_slice())
}

/// Inputs shared by every stage of one Path.
struct StageSources<'a, 'b> {
    role: &'a PathRoleDocument,
    header: &'a QuestHeaderDocument,
    cx: &'a CompileContext<'b>,
    zones: Option<ZoneTableView<'b>>,
    prelude: &'a [CompiledStep],
    risks: &'a RiskTables,
}

impl StageSources<'_, '_> {
    fn compile_stage(
        &self,
        sequence: &CompiledSequence,
        authored: &SequenceDocument,
    ) -> Result<StageSurvival, CompileError> {
        let mut build = StageBuild {
            crossings: sequence.cross.to_vec(),
            ..StageBuild::default()
        };
        for step in authored.steps.iter().chain(&self.role.prelude) {
            walk_crossings(&step.args, &mut |name| build.push_crossing(name));
        }
        for step in sequence.steps.iter().chain(self.prelude) {
            let Some(request) = step.plan.combat_request() else {
                continue;
            };
            build.add_request(request, self.risks)?;
        }
        if !build.crossings.is_empty() {
            let zones = self
                .zones
                .ok_or_else(|| CompileError::code("cross-catalog-unavailable"))?;
            build.add_crossings(zones, self.risks)?;
        }
        Ok(StageSurvival {
            exposures: build.exposures.into(),
            duration_ticks: build.duration_ticks,
            food_zones: build.food_zones.into(),
            kits: build.kits.into(),
            inventory: crate::quester::compile::stage_inventory(
                authored.steps.iter().chain(&self.role.prelude),
                self.header,
                self.cx,
            )?,
        })
    }
}

/// One stage's accumulators while its combat requests and crossings are read.
#[derive(Default)]
struct StageBuild {
    exposures: Vec<SupplyExposure>,
    duration_ticks: u64,
    food_zones: Vec<FoodZone>,
    kits: Vec<Arc<CompiledKit>>,
    crossings: Vec<Arc<str>>,
}

impl StageBuild {
    fn push_crossing(&mut self, name: &str) {
        if !self.crossings.iter().any(|known| known.as_ref() == name) {
            self.crossings.push(Arc::from(name));
        }
    }

    fn add_request(
        &mut self,
        request: &CombatRequest,
        risks: &RiskTables,
    ) -> Result<(), CompileError> {
        self.duration_ticks = self
            .duration_ticks
            .checked_add(u64::from(request.budget_ticks))
            .ok_or_else(|| CompileError::code("survival-exposure-overflow"))?;
        if let Target::Npc { types, .. } = &request.target {
            for &ident in types.iter() {
                let kind = risks.npc(ident).copied().unwrap_or_else(unknown_kind);
                self.exposures.push(SupplyExposure {
                    ident,
                    kind,
                    ticks: request.budget_ticks,
                });
            }
        } else {
            // A future player or attacker is not a known NPC type.
            // Preserve that uncertainty; it is not a zero-risk stage.
            self.exposures.push(SupplyExposure {
                ident: -1,
                kind: unknown_kind(),
                ticks: request.budget_ticks,
            });
        }
        for kit in [
            &request.kits.melee,
            &request.kits.ranged,
            &request.kits.mage,
        ]
        .into_iter()
        .flatten()
        {
            if !self.kits.iter().any(|known| Arc::ptr_eq(known, kit)) {
                self.kits.push(Arc::clone(kit));
            }
        }
        if let Some(cross) = &request.cross {
            for name in cross.iter() {
                if !self.crossings.contains(name) {
                    self.crossings.push(Arc::clone(name));
                }
            }
        }
        Ok(())
    }

    fn add_crossings(
        &mut self,
        zones: ZoneTableView<'_>,
        risks: &RiskTables,
    ) -> Result<(), CompileError> {
        for (crossing, name) in std::mem::take(&mut self.crossings).into_iter().enumerate() {
            let key = zones
                .resolve(&name)
                .ok_or_else(|| CompileError::code("unknown-cross-zone"))?;
            for zone in zones
                .covered_zones(key)
                .map_err(|_| CompileError::code("unknown-cross-zone"))?
            {
                let kind = risks.zone_kind(zone.kind());
                // Keep the original risk::supply_bound exposure. Route-speed
                // food estimates below cannot weaken admission or this bound.
                let ticks = walking_bound(zone)
                    .ok_or_else(|| CompileError::code("survival-exposure-overflow"))?;
                // Without a planned route, retain the full walking bound;
                // observing run alone must never shrink this fallback.
                let walking_ticks = ticks;
                self.food_zones.push(FoodZone {
                    exposure: self.exposures.len(),
                    zone: zone.key(),
                    crossing,
                    walking_ticks,
                });
                self.exposures.push(SupplyExposure {
                    ident: zone.kind().npc_id().unwrap_or(-1),
                    kind,
                    ticks,
                });
            }
        }
        Ok(())
    }
}

fn walk_crossings(value: &serde_json::Value, visit: &mut impl FnMut(&str)) {
    match value {
        serde_json::Value::Object(fields) => {
            for (key, value) in fields {
                if key == "cross" {
                    visit_cross_names(value, visit);
                } else {
                    walk_crossings(value, visit);
                }
            }
        }
        serde_json::Value::Array(rows) => {
            for row in rows {
                walk_crossings(row, visit);
            }
        }
        _ => {}
    }
}

/// Visits each string named under a `cross` key.
fn visit_cross_names(value: &serde_json::Value, visit: &mut impl FnMut(&str)) {
    let Some(rows) = value.as_array() else {
        return;
    };
    for name in rows.iter().filter_map(serde_json::Value::as_str) {
        visit(name);
    }
}

fn unknown_kind() -> risk::KindRisk {
    risk::KindRisk::new(risk::KindRiskSpec {
        max_hit: 0,
        rate: 1,
        r: 0,
        reach: 0,
        style: risk::Style::Melee,
        unknown: risk::UnknownKind::MissingFacts,
        poison: 0,
        attack_roll: 0,
        shared_attack: false,
        forcemulti: false,
        ap: false,
        hazard: false,
    })
}

/// The walking bound of one covered zone: its span times three, plus four.
fn walking_bound(zone: ZoneView<'_>) -> Option<u16> {
    let (x0, z0, x1, z1) = zone.bounds();
    let span = x1.checked_sub(x0)?.checked_add(z1.checked_sub(z0)?)?;
    u16::try_from(span.checked_mul(3)?.checked_add(4)?).ok()
}
