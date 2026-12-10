//! Gatherer supply admission and immutable acquisition needs.
//!
//! The acquisition core owns bank planning and wear. This module prepares
//! selected supply facts, lists needs, and decides when a trip is due.
//!
//! Submodules: `resolve` (selected item facts), `admission` (method readiness
//! and tool choice), `protect` (the keep set and bank deposit ids) and `plan`
//! (the due check and the acquisition needs).

mod admission;
mod plan;
mod protect;
mod resolve;

use resolve::{resolve_bait, resolve_food, resolve_reserve, resolve_tick_kit};

use super::settings::GathererSettings;
use crate::acquire::UNBANKABLE_ALIASES;
use crate::native::ConfigError;
use api::game_data::SelectedGameData;
use api::gather_methods::GatherCatalog;
use std::sync::Arc;

pub use admission::best_tool;
pub(crate) use admission::{
    meets_gate, method_readiness, method_ready, method_tool_candidates, MethodReadiness,
    MISSING_USABLE_TOOL,
};
pub use plan::SupplyPlan;
pub use protect::{bank_deposit_ids, protected_ids};

const COINS_ID: i32 = 995;
const MAX_RESERVE_RUNES: usize = 3;
const MAX_PROTECTED_IDS: usize = 10 + UNBANKABLE_ALIASES.len();

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupplyItemFact {
    pub id: i32,
    pub name: Arc<str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickKit {
    pub knife: SupplyItemFact,
    pub logs: SupplyItemFact,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuneCost {
    pub id: i32,
    pub name: Arc<str>,
    pub per_cast: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReserveSpell {
    pub name: Arc<str>,
    runes: [Option<RuneCost>; MAX_RESERVE_RUNES],
    rune_len: u8,
}

impl ReserveSpell {
    pub fn runes(&self) -> impl Iterator<Item = &RuneCost> {
        self.runes[..usize::from(self.rune_len)]
            .iter()
            .filter_map(Option::as_ref)
    }
}

/// Per-account facts resolved from the selected cache and gathering methods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedSupply {
    /// The selected object name and id used by Eat and food refills.
    pub food: Option<SupplyItemFact>,
    /// The selected method's single consumed bait item, when it consumes bait.
    pub bait: Option<SupplyItemFact>,
    /// Selected object name for the fixed coin id 995; absent if the cache has
    /// no coin name and no coin target was configured.
    pub coin_name: Option<Arc<str>>,
    /// Selected spell and its selected-cache rune costs; absent for `Off`.
    pub reserve: Option<ReserveSpell>,
    /// Fixed knife and normal-log kit, resolved without method applicability.
    pub tick_kit: Option<TickKit>,
}

impl PreparedSupply {
    pub fn prepare(
        settings: &mut GathererSettings,
        selected: &SelectedGameData,
        catalog: &GatherCatalog,
        methods: &[usize],
    ) -> Result<Self, ConfigError> {
        let food = resolve_food(settings, selected)?;
        let bait = resolve_bait(settings, selected, catalog, methods)?;
        let coin_name = selected
            .item_by_id(COINS_ID)
            .and_then(|item| item.name.as_deref())
            .filter(|name| !name.trim().is_empty())
            .map(Arc::from);
        if settings.coin_target > 0 && coin_name.is_none() {
            return Err(ConfigError::new(
                "coinTarget",
                "item-unavailable",
                "the selected cache has no named coins item",
            ));
        }
        let reserve = resolve_reserve(settings, selected)?;
        let tick_kit = resolve_tick_kit(settings, selected)?;
        Ok(Self {
            food,
            bait,
            coin_name,
            reserve,
            tick_kit,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolChoice {
    pub id: i32,
    pub worn: bool,
}
