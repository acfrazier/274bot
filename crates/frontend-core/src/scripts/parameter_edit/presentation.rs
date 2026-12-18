use serde_json::{Map, Value};

use super::ParameterOptions;
use crate::scripts::{ParamType, SettingView};

impl<'a> SettingView<'a> {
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
    def.ty() == ParamType::StringArray
        && options.can_edit_array(
            bag.get(def.id())
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        )
}
