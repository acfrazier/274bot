//! The revision-289 catalogs behind a planning call, when the build embeds them.

use super::fake::{Quests, Skills, Stock};
use crate::acquire::dag::{CatalogSupply, DagNeed, DagPlan, DagStep, DagVerdict, DagWorld};
use crate::acquire::{BlockReason, SourceSet};
use api::game_data::SelectedGameData;
use api::gather_methods::GatherCatalog;
use api::recipes::RecipeCatalog;
use api::selected::ClientRevision;
use std::path::Path;
use std::sync::Arc;

pub(super) struct Real {
    pub data: Arc<SelectedGameData>,
    pub recipes: Arc<RecipeCatalog>,
    pub gather: Arc<GatherCatalog>,
}

/// The embedded 289 catalogs, or `None` where this build carries no local game data.
pub(super) fn real() -> Option<Real> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../api/data/game-data/289/recipes.json");
    api::test_support::local_asset_path("", &path.to_string_lossy(), "R289 recipes")?;
    if !api::test_support::embedded_game_data_available() {
        return None;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).expect("289 selected data");
    let recipes = crate::quester::compile::prepare_for_test({
        let data = Arc::clone(&data);
        move |worker| data.prepare_recipes(worker)
    })
    .expect("289 recipe catalog");
    let gather = crate::quester::compile::prepare_for_test({
        let data = Arc::clone(&data);
        move |worker| data.prepare_gathering(worker)
    })
    .expect("289 gather catalog");
    Some(Real {
        data,
        recipes,
        gather,
    })
}

/// Surface Wilderness envelope matching 289 `wilderness_zones.dbrow` for unit tests.
#[derive(Debug)]
struct SurfaceWilderness;

impl crate::native::WildernessLevels for SurfaceWilderness {
    fn level(&self, tile: api::snapshot::WorldTile) -> i32 {
        if tile.level == 0 && tile.z >= 3520 && (2944..=3392).contains(&tile.x) {
            (tile.z - 3520) / 8 + 1
        } else {
            0
        }
    }
}

/// A player standing in the 289 world.
pub(super) struct Player<'a> {
    pub real: &'a Real,
    pub stock: Stock,
    pub skills: Skills,
    pub members: bool,
    pub allow_wilderness: bool,
}

impl<'a> Player<'a> {
    pub(super) fn new(real: &'a Real, members: bool) -> Self {
        Self {
            real,
            stock: Stock::default(),
            skills: Skills::default(),
            members,
            allow_wilderness: false,
        }
    }

    pub(super) fn allow_wilderness(mut self, allow: bool) -> Self {
        self.allow_wilderness = allow;
        self
    }

    pub(super) fn skill(mut self, name: &'static str, level: u8) -> Self {
        self.skills.0.insert(name, level);
        self
    }

    pub(super) fn coins(mut self, gp: i32) -> Self {
        let coins = self.id("coins");
        self.stock.held.insert(coins, gp);
        self
    }

    pub(super) fn id(&self, alias: &str) -> i32 {
        self.real
            .data
            .item_by_alias(alias)
            .unwrap_or_else(|| panic!("no item {alias}"))
            .id
    }

    pub(super) fn carry(mut self, alias: &str, count: i32) -> Self {
        let id = self.id(alias);
        self.stock.held.insert(id, count);
        self
    }

    /// The plan's steps as `(item alias, step)`, leaves first.
    pub(super) fn steps<'p>(&self, plan: &'p DagPlan) -> Vec<(String, &'p DagStep)> {
        plan.steps
            .iter()
            .map(|step| (self.alias(step.item_id), step))
            .collect()
    }

    pub(super) fn alias(&self, id: i32) -> String {
        self.real
            .data
            .item_by_id(id)
            .and_then(|item| item.alias.clone())
            .unwrap_or_default()
    }

    pub(super) fn verdict(
        &self,
        alias: &str,
        target: i32,
        sources: SourceSet,
    ) -> Result<DagVerdict, BlockReason> {
        let wildy = SurfaceWilderness;
        let supply = CatalogSupply {
            data: &self.real.data,
            recipes: &self.real.recipes,
            gather: Some(&self.real.gather),
            allow_wilderness: self.allow_wilderness,
            wilderness: Some(&wildy),
        };
        let quests = Quests::default();
        let world = DagWorld {
            counts: &self.stock,
            skills: &self.skills,
            quests: &quests,
            supply: &supply,
            recipes: &self.real.recipes,
            members: self.members,
        };
        let need = DagNeed {
            item: self.id(alias),
            target,
            sources,
            protected_slots: 0,
        };
        crate::acquire::dag::plan_dag(&need, &world)
    }
}
