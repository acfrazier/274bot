//! Frozen cook-location inputs: the curated bank cook surfaces, the surface
//! kinds and the pairing constants, generated from the local game-data sources;
//! the placed surfaces themselves are selected content.

use crate::selected::FactError;
use crate::snapshot::WorldTile;
use serde::Deserialize;

/// Which cooking branch a surface takes: an oven burns less than a fire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CookSurfaceKind {
    Oven,
    Fire,
}

impl CookSurfaceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Oven => "oven",
            Self::Fire => "fire",
        }
    }
}

/// One hand-walked bank cook surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CookCamp {
    pub bank: &'static str,
    pub stand: WorldTile,
    pub approach: Option<WorldTile>,
    pub loc: WorldTile,
    pub loc_name: &'static str,
    pub kind: CookSurfaceKind,
    pub label: &'static str,
}

#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
mod generated {
    use super::*;
    include!(concat!(env!("OUT_DIR"), "/cook_catalog.rs"));
    include!(concat!(env!("OUT_DIR"), "/fish_camp_cook_plans.rs"));
}

/// The loc a fish-camp cook surface uses (`CookSurfaceKind`, `data/cookingRanges.ts:9`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FishCookKind {
    /// A `Range`.
    Range,
    /// A `Fire`.
    Fire,
    /// A `Fireplace`.
    Fireplace,
}

impl FishCookKind {
    /// The `kind` string the script API publishes.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Range => "range",
            Self::Fire => "fire",
            Self::Fireplace => "fireplace",
        }
    }
}

/// One curated fish-camp cook surface (`CookingSurface`, `data/cookingRanges.ts:11-23`), generated from the
/// pinned source. `approach_first` records that the literal wrote `approach` before `stand`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FishCookSurface {
    /// The literal wrote `approach` as its first key.
    pub approach_first: bool,
    /// Waypoint walked first, when the surface has one.
    pub approach: Option<WorldTile>,
    /// Final stand next to the surface.
    pub stand: WorldTile,
    /// The loc's south-west tile, when the literal sets it.
    pub loc: Option<WorldTile>,
    /// Loc query name.
    pub loc_name: &'static str,
    /// Surface kind.
    pub kind: FishCookKind,
    /// Display label.
    pub label: Option<&'static str>,
    /// Free-text notes.
    pub notes: Option<&'static str>,
}

/// One camp's plan in [`fish_camp_cook_plans`] (`data/cookingRanges.ts:99-167`): indexes into
/// [`fish_camp_cook_surfaces`], so a surface two roles share is one entry (`CATHERBY_RANGE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FishCampCookPlan {
    /// Fishing camp name.
    pub camp: &'static str,
    /// Surface near the pier (cook, then bank).
    pub pier: Option<usize>,
    /// Surface near the bank (bank raw, then cook).
    pub bank: Option<usize>,
}

/// Which surface a cook mode prefers (`CookSurfaceRole`, `data/cookingRanges.ts:77`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookRole {
    /// Near the fishing spot.
    Pier,
    /// Near the bank booth.
    Bank,
}

/// The curated fish-camp cook surfaces, in table order.
pub fn fish_camp_cook_surfaces() -> Result<&'static [FishCookSurface], FactError> {
    #[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
    {
        Ok(generated::FISH_CAMP_COOK_SURFACES)
    }
    #[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
    {
        Err(crate::selected::local_game_data_unavailable())
    }
}

/// The curated fish-camp cook plans, in table order.
pub fn fish_camp_cook_plans() -> Result<&'static [FishCampCookPlan], FactError> {
    #[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
    {
        Ok(generated::FISH_CAMP_COOK_PLANS)
    }
    #[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
    {
        Err(crate::selected::local_game_data_unavailable())
    }
}

/// Frozen `cookSurfaceForFishCamp` (`data/cookingRanges.ts:169-181`) as an index into
/// [`fish_camp_cook_surfaces`]: the bank role takes `bank ?? pier`, the pier role `pier ?? bank`.
pub fn fish_camp_cook_surface_index(
    camp: &str,
    role: CookRole,
) -> Result<Option<usize>, FactError> {
    let Some(plan) = fish_camp_cook_plans()?
        .iter()
        .find(|plan| plan.camp == camp)
    else {
        return Ok(None);
    };
    Ok(match role {
        CookRole::Bank => plan.bank.or(plan.pier),
        CookRole::Pier => plan.pier.or(plan.bank),
    })
}

/// [`fish_camp_cook_surface_index`] resolved to its surface.
pub fn fish_camp_cook_surface(
    camp: &str,
    role: CookRole,
) -> Result<Option<&'static FishCookSurface>, FactError> {
    let surfaces = fish_camp_cook_surfaces()?;
    Ok(fish_camp_cook_surface_index(camp, role)?.and_then(|index| surfaces.get(index)))
}

/// One cook surface placed in the selected map pack.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CookSurface {
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub name: String,
    pub debugname: String,
    pub kind: CookSurfaceKind,
}

impl CookSurface {
    pub fn tile(&self) -> WorldTile {
        WorldTile {
            x: self.x,
            z: self.z,
            level: self.level,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CookSurfaceFacts {
    pub rows: Vec<CookSurface>,
}

pub fn cook_camps() -> Result<&'static [CookCamp], FactError> {
    #[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
    {
        Ok(generated::COOK_CAMPS)
    }
    #[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
    {
        Err(crate::selected::local_game_data_unavailable())
    }
}

pub fn default_obstacles() -> Result<&'static [&'static str], FactError> {
    #[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
    {
        Ok(generated::DEFAULT_OBSTACLES)
    }
    #[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
    {
        Err(crate::selected::local_game_data_unavailable())
    }
}

pub fn max_surface_cheb() -> Result<i32, FactError> {
    #[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
    {
        Ok(generated::MAX_SURFACE_CHEB)
    }
    #[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
    {
        Err(crate::selected::local_game_data_unavailable())
    }
}

pub fn derived_arrive_radius() -> Result<i32, FactError> {
    #[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
    {
        Ok(generated::DERIVED_ARRIVE_RADIUS)
    }
    #[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
    {
        Err(crate::selected::local_game_data_unavailable())
    }
}
