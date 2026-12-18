use serde_json::{Map, Value};

use super::ParameterOptions;
use crate::scripts::SettingView;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParamType<'a> {
    Boolean,
    Number,
    String,
    StringArray,
    Tile,
    List,
    Invalid(&'a str),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OptionsSource<'a> {
    Loadouts,
    NamedBanks,
    GatherSites,
    GatherResources(&'a str),
    GathererFood,
    GathererTeleports,
    ReleasedPaths,
    ReleasedPathOrder,
    Catalog(&'a str),
}

impl<'a> SettingView<'a> {
    pub fn param_type(self) -> ParamType<'a> {
        match self.ty() {
            "boolean" => ParamType::Boolean,
            "number" => ParamType::Number,
            "string" => ParamType::String,
            "string[]" => ParamType::StringArray,
            "tile" => ParamType::Tile,
            "list" => ParamType::List,
            other => ParamType::Invalid(other),
        }
    }

    pub fn options_source(self) -> Option<OptionsSource<'a>> {
        Some(match self.options_from()? {
            "loadouts" => OptionsSource::Loadouts,
            "named-banks" => OptionsSource::NamedBanks,
            "gather:sites" => OptionsSource::GatherSites,
            "gatherer-food" => OptionsSource::GathererFood,
            "gatherer-teleports" => OptionsSource::GathererTeleports,
            "released-paths" => OptionsSource::ReleasedPaths,
            "released-path-order" => OptionsSource::ReleasedPathOrder,
            source => match source.strip_prefix("gather:") {
                Some(skill) => OptionsSource::GatherResources(skill),
                None => OptionsSource::Catalog(source),
            },
        })
    }

    pub fn parameter_group(self, permission: Option<bool>) -> Option<&'a str> {
        if permission.is_some() {
            Some(WALK_PERMISSION_GROUP)
        } else {
            self.group()
        }
    }
}

pub const WALK_PERMISSION_GROUP: &str = "Walk permissions";
pub const WALK_PERMISSION_HINT: &str = "Allow for this script even when the global setting is off.";
pub const INHERITED_WALK_PERMISSION: &str = "On (inherited globally; script cannot veto)";

pub fn array_editor_enabled(
    def: SettingView<'_>,
    bag: &Map<String, Value>,
    options: &ParameterOptions,
) -> bool {
    def.param_type() == ParamType::StringArray
        && options.can_edit_array(
            bag.get(def.id())
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        )
}
