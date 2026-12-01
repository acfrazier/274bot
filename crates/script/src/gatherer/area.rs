use super::settings::{GathererSettings, Location};
use api::gather_methods::SceneRegionInput;
use api::snapshot::WorldTile;

/// A retained work area; Auto resolves its anchor through the sliced search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AreaMode {
    Start,
    Site,
    Custom,
    Auto,
}

impl AreaMode {
    pub fn parse(value: &str) -> Option<Self> {
        if value.eq_ignore_ascii_case("start") {
            Some(Self::Start)
        } else if value.eq_ignore_ascii_case("custom") {
            Some(Self::Custom)
        } else if value.eq_ignore_ascii_case("auto") {
            Some(Self::Auto)
        } else if value.eq_ignore_ascii_case("site") {
            Some(Self::Site)
        } else {
            None
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Site => "site",
            Self::Custom => "custom",
            Self::Auto => "auto",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkArea {
    pub mode: AreaMode,
    pub anchor: WorldTile,
    pub radius: u16,
}

impl WorkArea {
    /// Capture an exact Start square without Gatherer settings.
    pub const fn at_start(anchor: WorldTile, radius: u16) -> Self {
        Self {
            mode: AreaMode::Start,
            anchor,
            radius,
        }
    }

    /// Resolve an area from settings and the retained Start anchor. A Start
    /// area has no stable anchor until the first ready local-player frame.
    pub fn resolve(
        settings: &GathererSettings,
        retained_anchor: Option<WorldTile>,
        here: Option<WorldTile>,
    ) -> Result<Self, AreaError> {
        let mode: AreaMode = settings.location_mode()?.into();
        let anchor = match mode {
            AreaMode::Start => retained_anchor.or(here).ok_or(AreaError::NotReady)?,
            AreaMode::Custom => settings.custom_tile.ok_or(AreaError::Invalid)?,
            AreaMode::Auto | AreaMode::Site => retained_anchor.ok_or(AreaError::NotReady)?,
        };
        Ok(Self {
            mode,
            anchor,
            radius: settings.radius,
        })
    }

    pub const fn region(self) -> SceneRegionInput {
        let radius = self.radius as i32;
        SceneRegionInput {
            min_x: self.anchor.x.saturating_sub(radius),
            min_z: self.anchor.z.saturating_sub(radius),
            max_x: self.anchor.x.saturating_add(radius),
            max_z: self.anchor.z.saturating_add(radius),
            level: self.anchor.level,
        }
    }

    pub const fn contains(self, tile: WorldTile) -> bool {
        let region = self.region();
        tile.level == region.level
            && tile.x >= region.min_x
            && tile.x <= region.max_x
            && tile.z >= region.min_z
            && tile.z <= region.max_z
    }

    pub fn label(self) -> String {
        format!(
            "{} ({},{},{}) r{}",
            self.mode.name(),
            self.anchor.x,
            self.anchor.z,
            self.anchor.level,
            self.radius
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AreaError {
    Invalid,
    NotReady,
}

impl From<Location> for AreaMode {
    fn from(value: Location) -> Self {
        match value {
            Location::Start => Self::Start,
            Location::Site => Self::Site,
            Location::Custom => Self::Custom,
            Location::Auto => Self::Auto,
        }
    }
}
