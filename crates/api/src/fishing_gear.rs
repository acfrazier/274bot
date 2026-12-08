//! Fishing shop prices, the Gerrant-only item list, the whirlpool ids and the
//! two gear vendors of the rs2b0t script API
//! (`api/acquisition/ToolAcquire.ts`), generated from the local game-data
//! sources into `gather-catalog.json` and compiled by this crate's build
//! script. Immutable process-wide statics.

use crate::game_data::SelectedGameData;
use crate::selected::FactError;
use crate::snapshot::WorldTile;

#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
mod generated {
    use super::*;
    include!(concat!(env!("OUT_DIR"), "/fishing_gear.rs"));
}

/// The pinned `WHIRLPOOL_IDS` (`fishingMethods.ts`); the runtime ids come from [`whirlpool_ids`].
pub fn pinned_whirlpool_ids() -> Result<&'static [i32], FactError> {
    #[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
    {
        Ok(generated::WHIRLPOOL_IDS)
    }
    #[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
    {
        Err(crate::selected::local_game_data_unavailable())
    }
}

/// `FISHING_SHOP_COSTS` in table order (`ToolAcquire.ts`).
pub fn fishing_shop_costs() -> Result<&'static [(&'static str, i32)], FactError> {
    #[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
    {
        Ok(generated::FISHING_SHOP_COSTS)
    }
    #[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
    {
        Err(crate::selected::local_game_data_unavailable())
    }
}

/// `GERRANT_ONLY_FISHING`: the lowercase item names only Gerrant stocks (`ToolAcquire.ts`).
pub fn gerrant_only_fishing() -> Result<&'static [&'static str], FactError> {
    #[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
    {
        Ok(generated::GERRANT_ONLY_FISHING)
    }
    #[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
    {
        Err(crate::selected::local_game_data_unavailable())
    }
}

/// A gear shopkeeper (`ToolVendor`, `ToolAcquire.ts:59-67`, without the surface-hop fields these two never set).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FishingVendor {
    /// The shopkeeper's name.
    pub keeper: &'static str,
    /// Where to stand to trade.
    pub stand: WorldTile,
    /// The bank stand to restock coins at.
    pub bank_stand: WorldTile,
}

/// Gerrant, Port Sarim (`GERRANT_VENDOR`).
pub fn gerrant_vendor() -> Result<&'static FishingVendor, FactError> {
    #[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
    {
        Ok(&generated::GERRANT_VENDOR)
    }
    #[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
    {
        Err(crate::selected::local_game_data_unavailable())
    }
}

/// Harry, Catherby (`HARRY_VENDOR`).
pub fn harry_vendor() -> Result<&'static FishingVendor, FactError> {
    #[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
    {
        Ok(&generated::HARRY_VENDOR)
    }
    #[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
    {
        Err(crate::selected::local_game_data_unavailable())
    }
}

/// The two fishing gear shops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FishingShop {
    /// Gerrant, Port Sarim (`GERRANT_VENDOR`).
    Gerrant,
    /// Harry, Catherby (`HARRY_VENDOR`).
    Harry,
}

/// The generated gear vendors and the Gerrant-only item list, read together.
#[derive(Debug, Clone, Copy)]
pub struct FishingTables {
    /// Lowercase item names only Gerrant stocks (`GERRANT_ONLY_FISHING`).
    pub gerrant_only: &'static [&'static str],
    /// Harry, Catherby.
    pub harry: &'static FishingVendor,
    /// Gerrant, Port Sarim.
    pub gerrant: &'static FishingVendor,
}

/// The vendor tables, or the refusal of a build without local game data.
pub fn fishing_tables() -> Result<FishingTables, FactError> {
    Ok(FishingTables {
        gerrant_only: gerrant_only_fishing()?,
        harry: harry_vendor()?,
        gerrant: gerrant_vendor()?,
    })
}

impl FishingTables {
    /// The generated vendor row.
    pub const fn vendor(&self, shop: FishingShop) -> &'static FishingVendor {
        match shop {
            FishingShop::Gerrant => self.gerrant,
            FishingShop::Harry => self.harry,
        }
    }

    /// Frozen `fishingVendorFor` (`ToolAcquire.ts:427-441`) for a name already lowercased. Items only Gerrant
    /// stocks go to him; otherwise, given a position, the nearer of the two stands (Harry on a tie); with no
    /// position, bait and the big net go to Harry and the rest to Gerrant. `near` receives Harry's and Gerrant's
    /// rows and answers the two distances, or `None` for no position; it runs only when the position decides.
    pub fn vendor_for<E>(
        &self,
        lowered_name: &str,
        near: impl FnOnce(&FishingVendor, &FishingVendor) -> Result<Option<(f64, f64)>, E>,
    ) -> Result<FishingShop, E> {
        if self.gerrant_only.contains(&lowered_name) {
            return Ok(FishingShop::Gerrant);
        }
        if let Some((harry, gerrant)) = near(self.harry, self.gerrant)? {
            return Ok(if harry <= gerrant {
                FishingShop::Harry
            } else {
                FishingShop::Gerrant
            });
        }
        Ok(
            if lowered_name == "fishing bait" || lowered_name == "big fishing net" {
                FishingShop::Harry
            } else {
                FishingShop::Gerrant
            },
        )
    }
}

/// The NPC configs of the four whirlpools, `npc.pack:404-407` of the R289 content.
const WHIRLPOOL_CONFIGS: [&str; 4] = [
    "macro_whirlpool_freshfish",
    "macro_whirlpool_saltfish",
    "macro_whirlpool_rarefish",
    "macro_whirlpool_memberfish",
];

/// `WHIRLPOOL_IDS` derived from the selected content's NPC records, in config order. `None` when the selected
/// data has no NPC names or lacks one of the four whirlpool configs, never a partial list.
pub fn whirlpool_ids(data: &SelectedGameData) -> Option<Vec<i32>> {
    let mut ids = Vec::with_capacity(WHIRLPOOL_CONFIGS.len());
    for config in WHIRLPOOL_CONFIGS {
        ids.push(data.npc_by_config(config)?.id);
    }
    Some(ids)
}

/// `fishingShopCost` over a name (`ToolAcquire.ts:443-446`): the first
/// price-table row whose key matches the name case-insensitively, since
/// `FISHING_SHOP_COSTS` carries the display-case item names.
pub fn shop_cost(name: &str) -> Result<Option<i32>, FactError> {
    Ok(fishing_shop_costs()?
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, cost)| *cost))
}

/// Frozen `isFishingBaitPiece` (`ToolAcquire.ts:449-455`): a bait or feather stack with a restock target above 1.
/// `lowered_name` runs only past the restock test, as the frozen early return does.
pub fn is_bait_piece<E>(
    restock: f64,
    lowered_name: impl FnOnce() -> Result<String, E>,
) -> Result<bool, E> {
    if restock <= 1.0 {
        return Ok(false);
    }
    let lowered = lowered_name()?;
    Ok(lowered == "fishing bait" || lowered == "feather")
}
