//! Per-stage queries: exposure, crossing, inventory, and food-route views of a stage.
use super::{CompiledSurvival, FoodRoute, FoodZone, StageSurvival};
use crate::combat::risk::SupplyExposure;
use crate::combat::tables::CombatTables;

impl FoodZone {
    fn ticks(&self, route: Option<&FoodRoute>, run: bool) -> u16 {
        route
            .and_then(|route| route.ticks(self.zone, run))
            .unwrap_or(self.walking_ticks)
    }
}

impl StageSurvival {
    pub(super) fn food_exposures<'a>(
        &'a self,
        route: Option<&'a FoodRoute>,
        run: bool,
    ) -> impl Iterator<Item = SupplyExposure> + 'a {
        self.exposures
            .iter()
            .enumerate()
            .map(move |(index, exposure)| self.food_exposure(index, *exposure, route, run))
    }

    fn food_exposure(
        &self,
        index: usize,
        mut exposure: SupplyExposure,
        route: Option<&FoodRoute>,
        run: bool,
    ) -> SupplyExposure {
        if let Some(zone) = self.food_zones.iter().find(|zone| zone.exposure == index) {
            exposure.ticks = zone.ticks(route, run);
            if route.is_some_and(|route| route.at_anchor(zone.zone, run)) {
                // Declared combat work is stage time at the anchor.
                // death_troll_thrower.rs2:8-11 keeps applayer2 between throws.
                exposure.ticks = exposure
                    .ticks
                    .saturating_add(u16::try_from(self.duration_ticks).unwrap_or(u16::MAX));
            }
        }
        exposure
    }

    pub(super) fn food_duration(&self, route: Option<&FoodRoute>, run: bool) -> u64 {
        let mut duration = self.duration_ticks;
        let mut crossing = None;
        let mut longest = 0;
        let mut crossing_route = None;
        for zone in self.food_zones.iter() {
            if crossing != Some(zone.crossing) {
                duration += u64::from(longest);
                crossing = Some(zone.crossing);
                let span = route.and_then(|route| self.crossing_span(route, zone.crossing, run));
                longest = span.unwrap_or(0);
                crossing_route = span.and(route);
            }
            longest = longest.max(zone.ticks(crossing_route, run));
        }
        duration + u64::from(longest)
    }

    fn crossing_span(&self, route: &FoodRoute, crossing: usize, run: bool) -> Option<u16> {
        route.crossing_ticks(
            self.food_zones
                .iter()
                .filter(|member| member.crossing == crossing)
                .map(|member| member.zone),
            run,
        )
    }
}

impl CompiledSurvival {
    pub fn tables(&self) -> &CombatTables {
        &self.tables
    }

    pub(in crate::quester) fn equipment_slots(&self) -> u16 {
        self.equipment_slots
    }

    pub fn stage_has_risk(&self, stage: usize) -> bool {
        self.stages
            .get(stage)
            .is_some_and(|stage| !stage.exposures.is_empty())
    }

    pub(in crate::quester) fn stage_has_crossing(&self, stage: usize) -> bool {
        self.stages
            .get(stage)
            .is_some_and(|stage| !stage.food_zones.is_empty())
    }

    pub(crate) fn stage_inventory(
        &self,
        stage: usize,
    ) -> Option<&crate::quester::compile::StageInventory> {
        self.stages.get(stage).map(|stage| &stage.inventory)
    }

    /// Name the priced NPCs only when preparation emits a stage result.
    pub(in crate::quester) fn stage_targets(&self, stage: usize) -> String {
        let Some(stage) = self.stages.get(stage) else {
            return "unknown exposure".to_owned();
        };
        let mut text = String::new();
        for (index, exposure) in stage.exposures.iter().enumerate() {
            if stage.exposures[..index]
                .iter()
                .any(|row| row.ident == exposure.ident)
            {
                continue;
            }
            if !text.is_empty() {
                text.push_str(", ");
            }
            if let Some(npc) = self.tables.npc(exposure.ident) {
                text.push_str(npc.display.as_deref().unwrap_or(&npc.config));
            } else {
                use std::fmt::Write;
                let _ = write!(&mut text, "exposure {}", exposure.ident);
            }
        }
        text
    }
}
