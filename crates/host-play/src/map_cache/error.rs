//! Error type for cache layout, publication and worker ownership.

use nav_planner::map::MapError;
use std::fmt;
use std::io::{self};
#[cfg(test)]
use std::{fs, path::PathBuf};

/// Error returned by cache layout, publication and worker ownership code.
#[derive(Debug)]
pub enum MapCacheError {
    Io(io::Error),
    Map(MapError),
    Message(String),
    Cancelled,
    NoPreparedCache,
    Busy,
    /// A [`MapDemand::ReadyImages`] demand found no published terrain; it
    /// never bakes, so the demand settles catalogue-only.
    TerrainNotBaked,
}

impl fmt::Display for MapCacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "map cache I/O: {error}"),
            Self::Map(error) => write!(f, "map cache format: {error}"),
            Self::Message(message) => f.write_str(message),
            Self::Cancelled => f.write_str("map bake cancelled"),
            Self::NoPreparedCache => {
                f.write_str("map assets unavailable: prepared client cache is absent")
            }
            Self::Busy => f.write_str("map cache is temporarily busy"),
            Self::TerrainNotBaked => f.write_str("map terrain is not baked"),
        }
    }
}

impl std::error::Error for MapCacheError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Map(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for MapCacheError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
impl From<MapError> for MapCacheError {
    fn from(error: MapError) -> Self {
        Self::Map(error)
    }
}

#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub(super) struct TestCleanup(pub(super) Option<PathBuf>);

#[cfg(test)]
impl Drop for TestCleanup {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_dir_all(path);
        }
    }
}
