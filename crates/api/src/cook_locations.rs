//! Frozen cook-location inputs: the surface kinds and the pairing constants,
//! generated from the local game-data sources; the placed surfaces themselves
//! are selected content.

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

#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/cook_catalog.rs"));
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
        WorldTile::new(self.x, self.z, self.level)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CookSurfaceFacts {
    pub rows: Vec<CookSurface>,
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
