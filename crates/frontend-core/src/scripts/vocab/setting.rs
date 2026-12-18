//! One setting field of a card's settings schema, as the editors read it,
//! and the parameter value formatting the editors share.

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

/// One setting field of a card's settings schema.
#[derive(Debug, Clone, Copy)]
pub struct SettingView<'a>(&'a script::SettingDef);

impl<'a> SettingView<'a> {
    pub(crate) fn new(def: &'a script::SettingDef) -> Self {
        Self(def)
    }

    /// A view over a script setting definition (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_script(def: &'a script::SettingDef) -> Self {
        Self(def)
    }

    pub(crate) fn def(&self) -> &'a script::SettingDef {
        self.0
    }

    /// Whether this field shows for `bag` (its `showIf` condition holds).
    pub fn visible(&self, bag: &serde_json::Map<String, serde_json::Value>) -> bool {
        script::setting_visible(self.0.show_if.as_deref(), bag)
    }

    /// `value` coerced to this field's declared type.
    pub fn coerce(&self, value: &serde_json::Value) -> serde_json::Value {
        script::coerce_setting_value(&self.0.ty, value)
    }

    /// The field id (the bag key).
    pub fn id(&self) -> &'a str {
        &self.0.id
    }

    /// The field's declared parameter type.
    pub fn ty(&self) -> ParamType<'a> {
        match self.0.ty.as_str() {
            "boolean" => ParamType::Boolean,
            "number" => ParamType::Number,
            "string" => ParamType::String,
            "string[]" => ParamType::StringArray,
            "tile" => ParamType::Tile,
            "list" => ParamType::List,
            other => ParamType::Invalid(other),
        }
    }

    /// The default value text.
    pub fn default(&self) -> Option<&'a str> {
        self.0.default.as_deref()
    }

    /// The display label.
    pub fn label(&self) -> Option<&'a str> {
        self.0.label.as_deref()
    }

    /// The label, or the id when there is none.
    pub fn display_label(&self) -> &'a str {
        self.0.label.as_deref().unwrap_or(&self.0.id)
    }

    /// Minimum and maximum of a number field. A number is edited as free
    /// text within these bounds; there is no step grid and no rounding.
    pub fn bounds(&self) -> (Option<&'a str>, Option<&'a str>) {
        (self.0.min.as_deref(), self.0.max.as_deref())
    }

    /// The declared options.
    pub fn options(&self) -> &'a [String] {
        &self.0.options
    }

    /// The declared option labels (parallel to [`Self::options`]).
    pub fn option_labels(&self) -> &'a [String] {
        &self.0.option_labels
    }

    /// The display group.
    pub fn group(&self) -> Option<&'a str> {
        self.0.group.as_deref()
    }

    /// The visibility condition.
    pub fn show_if(&self) -> Option<&'a str> {
        self.0.show_if.as_deref()
    }

    /// Where the options come from at run time.
    pub fn options_from(&self) -> Option<OptionsSource<'a>> {
        Some(match self.0.options_from.as_deref()? {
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

    /// How a blank (`""`) stored value of a string field reads, when the
    /// field's source gives blank a meaning. A blank `loadout` is the
    /// default-loadout sentinel (the first stored loadout at Start); a blank
    /// value of another loadouts or named-banks field is shown as blank (a
    /// strict manifest card also reports it as invalid for named-banks).
    /// Blank never reads as "None".
    pub fn blank_label(&self) -> Option<&'static str> {
        if self.ty() != ParamType::String {
            return None;
        }
        match self.options_from() {
            Some(OptionsSource::Loadouts) if self.0.id == "loadout" => {
                Some("(default: first loadout)")
            }
            Some(OptionsSource::Loadouts | OptionsSource::NamedBanks) => Some("(blank)"),
            _ => None,
        }
    }

    /// What a loadouts field shows while no loadout is stored. A blank stored
    /// value keeps its meaning (the default-loadout sentinel) and adds that
    /// there is nothing to pick.
    pub fn no_loadouts_text(&self, stored: &str) -> String {
        match self.blank_label().filter(|_| stored.is_empty()) {
            Some(blank) => format!("{blank} · no loadouts available"),
            None => "no loadouts available".to_owned(),
        }
    }

    /// The help text.
    pub fn help(&self) -> Option<&'a str> {
        self.0.help.as_deref()
    }

    /// Whether the field has a selected-item option descriptor.
    pub fn has_item_options(&self) -> bool {
        self.0.item_option_spec.is_some()
    }
}

/// A parameter value as the editors show it.
pub fn format_setting_value(value: &serde_json::Value) -> String {
    script::format_setting_value(value)
}
