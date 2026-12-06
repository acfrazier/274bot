//! Gatherer settings: the decoded option set and the enums it names.
//!
//! Validation lives in `settings/validate.rs`, method admission in
//! `settings/methods.rs`, and the setting schema in `settings/schema.rs`.

mod methods;
mod schema;
mod validate;

pub(in crate::gatherer) use methods::resolve_methods_for_prepare;
pub(crate) use methods::{admit_quest_method, method_requirements};
pub use methods::{has_members_requirement, method_level};
pub use schema::schema;

use api::gather_methods::GatherSkill;
use api::snapshot::WorldTile;
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skill {
    Woodcutting,
    Mining,
    Fishing,
}

impl Skill {
    pub fn parse(value: &str) -> Option<Self> {
        if value.eq_ignore_ascii_case("woodcutting") {
            Some(Self::Woodcutting)
        } else if value.eq_ignore_ascii_case("mining") {
            Some(Self::Mining)
        } else if value.eq_ignore_ascii_case("fishing") {
            Some(Self::Fishing)
        } else {
            None
        }
    }

    pub const fn catalog(self) -> GatherSkill {
        match self {
            Self::Woodcutting => GatherSkill::Woodcutting,
            Self::Mining => GatherSkill::Mining,
            Self::Fishing => GatherSkill::Fishing,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Woodcutting => "Woodcutting",
            Self::Mining => "Mining",
            Self::Fishing => "Fishing",
        }
    }

    pub const fn stat_name(self) -> &'static str {
        stat_name_of(self.catalog())
    }
}

/// The client's stat name for a gathering skill, as the stat table spells it.
pub const fn stat_name_of(skill: GatherSkill) -> &'static str {
    match skill {
        GatherSkill::Woodcutting => "woodcutting",
        GatherSkill::Mining => "mining",
        GatherSkill::Fishing => "fishing",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Location {
    Start,
    Site,
    Custom,
    Auto,
}

impl Location {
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
pub enum TargetPreference {
    BestTier,
    Nearest,
}

impl TargetPreference {
    pub fn parse(value: &str) -> Option<Self> {
        if value.eq_ignore_ascii_case("best tier") || value.eq_ignore_ascii_case("best-tier") {
            Some(Self::BestTier)
        } else if value.eq_ignore_ascii_case("nearest") {
            Some(Self::Nearest)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GathererSettings {
    #[serde(default = "default_skill")]
    pub skill: String,
    #[serde(default = "default_wc_resources")]
    pub woodcutting_resources: Vec<String>,
    #[serde(default = "default_mining_resources")]
    pub mining_resources: Vec<String>,
    #[serde(default = "default_fishing_method")]
    pub fishing_method: String,
    #[serde(default = "default_target_preference")]
    pub target_preference: String,
    #[serde(default = "default_tick_method")]
    pub tick_method: String,
    #[serde(default = "default_location")]
    pub location: String,
    #[serde(default)]
    pub site: String,
    #[serde(default)]
    pub custom_tile: Option<WorldTile>,
    #[serde(default = "default_radius")]
    pub radius: u16,
    #[serde(default = "default_disposition")]
    pub disposition: String,
    #[serde(default = "default_bank")]
    pub bank: String,
    #[serde(default = "default_bait_target")]
    pub bait_target: i32,
    #[serde(default = "default_buy_tools")]
    pub buy_tools: bool,
    #[serde(default)]
    pub food: String,
    #[serde(default)]
    pub food_target: i32,
    #[serde(default)]
    pub eat_below: i32,
    #[serde(default)]
    pub coin_target: i32,
    #[serde(default = "default_reserve_teleport")]
    pub reserve_teleport: String,
    #[serde(default)]
    pub reserve_casts: i32,
    #[serde(default)]
    pub allow_teleports: bool,
    #[serde(default)]
    pub allow_wilderness: bool,
    #[serde(default)]
    pub allow_danger_zones: bool,
    #[serde(default = "default_death_policy")]
    pub death_policy: String,
    #[serde(default = "default_max_deaths")]
    pub max_deaths: u8,
}

fn default_skill() -> String {
    "Woodcutting".into()
}
fn default_wc_resources() -> Vec<String> {
    vec!["normal".into()]
}
fn default_mining_resources() -> Vec<String> {
    vec!["copper".into(), "tin".into()]
}
fn default_fishing_method() -> String {
    "fishing.saltfish.op1".into()
}
fn default_target_preference() -> String {
    "Best tier".into()
}
fn default_tick_method() -> String {
    "Off".into()
}
fn default_location() -> String {
    "Start".into()
}
fn default_radius() -> u16 {
    12
}
fn default_disposition() -> String {
    "Bank".into()
}
fn default_bank() -> String {
    "Nearest".into()
}
fn default_bait_target() -> i32 {
    100
}
fn default_reserve_teleport() -> String {
    "Off".into()
}
fn default_death_policy() -> String {
    "Recover".into()
}
fn default_max_deaths() -> u8 {
    crate::native::death::default_max_deaths()
}

fn default_buy_tools() -> bool {
    true
}

impl Default for GathererSettings {
    fn default() -> Self {
        Self {
            skill: default_skill(),
            woodcutting_resources: default_wc_resources(),
            mining_resources: default_mining_resources(),
            fishing_method: default_fishing_method(),
            target_preference: default_target_preference(),
            tick_method: default_tick_method(),
            location: default_location(),
            site: String::new(),
            custom_tile: None,
            radius: default_radius(),
            disposition: default_disposition(),
            bank: default_bank(),
            bait_target: default_bait_target(),
            buy_tools: default_buy_tools(),
            food: String::new(),
            food_target: 0,
            eat_below: 0,
            coin_target: 0,
            reserve_teleport: default_reserve_teleport(),
            reserve_casts: 0,
            allow_teleports: false,
            allow_wilderness: false,
            allow_danger_zones: false,
            death_policy: default_death_policy(),
            max_deaths: default_max_deaths(),
        }
    }
}

impl GathererSettings {
    pub fn skill_kind(&self) -> Skill {
        Skill::parse(&self.skill).expect("validated GathererSettings skill")
    }

    pub fn resources_for(&self, skill: Skill) -> &[String] {
        match skill {
            Skill::Woodcutting => &self.woodcutting_resources,
            Skill::Mining => &self.mining_resources,
            Skill::Fishing => std::slice::from_ref(&self.fishing_method),
        }
    }

    pub fn location_mode(&self) -> Result<Location, crate::gatherer::area::AreaError> {
        Location::parse(&self.location).ok_or(crate::gatherer::area::AreaError::Invalid)
    }

    pub fn target_preference_kind(&self) -> TargetPreference {
        TargetPreference::parse(&self.target_preference).expect("validated targetPreference")
    }

    pub fn restart_required_changed(&self, other: &Self) -> bool {
        self.skill != other.skill
            || self.woodcutting_resources != other.woodcutting_resources
            || self.mining_resources != other.mining_resources
            || self.fishing_method != other.fishing_method
            || self.tick_method != other.tick_method
            || self.location != other.location
            || self.site != other.site
            || self.custom_tile != other.custom_tile
    }

    pub fn boundary_changed(&self, other: &Self) -> bool {
        self.target_preference != other.target_preference
            || self.radius != other.radius
            || self.disposition != other.disposition
            || self.allow_teleports != other.allow_teleports
            || self.bank != other.bank
            || self.bait_target != other.bait_target
            || self.buy_tools != other.buy_tools
            || self.food != other.food
            || self.food_target != other.food_target
            || self.eat_below != other.eat_below
            || self.coin_target != other.coin_target
            || self.reserve_teleport != other.reserve_teleport
            || self.reserve_casts != other.reserve_casts
            || self.allow_wilderness != other.allow_wilderness
            || self.allow_danger_zones != other.allow_danger_zones
    }

    pub fn resources_field(&self) -> &'static str {
        match self.skill_kind() {
            Skill::Woodcutting => "woodcuttingResources",
            Skill::Mining => "miningResources",
            Skill::Fishing => "fishingMethod",
        }
    }
}
