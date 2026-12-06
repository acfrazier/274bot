//! Schema fixtures: the setting fields and whole-card schemas a params
//! pane reads, and the built-in card schemas the quester tests name.

use serde_json::{Map, Value};

use crate::scripts::SchemaRef;

fn setting_def(
    id: &str,
    ty: &str,
    default: Option<&str>,
    label: Option<&str>,
    options: &[&str],
) -> script::SettingDef {
    script::SettingDef {
        id: id.to_string(),
        ty: ty.to_string(),
        default: default.map(str::to_owned),
        label: label.map(str::to_owned),
        min: None,
        max: None,
        step: None,
        options: options.iter().map(|option| (*option).to_string()).collect(),
        option_labels: Vec::new(),
        group: None,
        show_if: None,
        options_from: None,
        csv_toggle: None,
        help: None,
        item_option_spec: None,
    }
}

/// One setting field a test declares, then a whole card schema: the
/// `Vec<SettingDef>` a params pane reads through [`SchemaRef`], plus the
/// built-in card schemas. Tests never name the script crate.
pub struct TestSchema {
    pub(super) defs: Vec<script::SettingDef>,
}

impl TestSchema {
    /// An empty schema (tests).
    pub fn empty() -> Self {
        Self { defs: Vec::new() }
    }

    /// A one-setting schema (mirrors the params-pane test helper).
    pub fn setting(
        id: &str,
        ty: &str,
        default: Option<&str>,
        label: Option<&str>,
        options: &[&str],
    ) -> Self {
        Self {
            defs: vec![setting_def(id, ty, default, label, options)],
        }
    }

    /// Append one more setting (tests).
    pub fn add_setting(
        &mut self,
        id: &str,
        ty: &str,
        default: Option<&str>,
        label: Option<&str>,
        options: &[&str],
    ) -> &mut Self {
        self.defs.push(setting_def(id, ty, default, label, options));
        self
    }

    /// The last setting, which the `set_*` modifiers below edit.
    fn last_mut(&mut self) -> &mut script::SettingDef {
        self.defs.last_mut().expect("a schema setting to modify")
    }

    /// The last setting's group (tests).
    pub fn set_group(&mut self, group: &str) -> &mut Self {
        self.last_mut().group = Some(group.to_string());
        self
    }

    /// The last setting's label (tests).
    pub fn set_label(&mut self, label: &str) -> &mut Self {
        self.last_mut().label = Some(label.to_string());
        self
    }

    /// The last setting's default (tests).
    pub fn set_default(&mut self, default: &str) -> &mut Self {
        self.last_mut().default = Some(default.to_string());
        self
    }

    /// The last setting's minimum bound (tests).
    pub fn set_min(&mut self, min: &str) -> &mut Self {
        self.last_mut().min = Some(min.to_string());
        self
    }

    /// The last setting's maximum bound (tests).
    pub fn set_max(&mut self, max: &str) -> &mut Self {
        self.last_mut().max = Some(max.to_string());
        self
    }

    /// The last setting's step (tests).
    pub fn set_step(&mut self, step: &str) -> &mut Self {
        self.last_mut().step = Some(step.to_string());
        self
    }

    /// The last setting's option labels, parallel to its options (tests).
    pub fn set_option_labels(&mut self, labels: &[&str]) -> &mut Self {
        self.last_mut().option_labels = labels.iter().map(|label| (*label).to_string()).collect();
        self
    }

    /// The last setting's visibility condition (tests).
    pub fn set_show_if(&mut self, show_if: &str) -> &mut Self {
        self.last_mut().show_if = Some(show_if.to_string());
        self
    }

    /// The last setting's dynamic option source (tests).
    pub fn set_options_from(&mut self, options_from: &str) -> &mut Self {
        self.last_mut().options_from = Some(options_from.to_string());
        self
    }

    /// The last setting's CSV toggle (tests).
    pub fn set_csv_toggle(&mut self, csv_toggle: &str) -> &mut Self {
        self.last_mut().csv_toggle = Some(csv_toggle.to_string());
        self
    }

    /// The last setting's help text (tests).
    pub fn set_help(&mut self, help: &str) -> &mut Self {
        self.last_mut().help = Some(help.to_string());
        self
    }

    /// The last setting's selected-item choice descriptor (tests).
    pub fn set_item_options(
        &mut self,
        prefix: &[&str],
        candidates: &[(&str, Option<&str>)],
        sort_keys_by_label: bool,
    ) -> &mut Self {
        self.last_mut().item_option_spec = Some(script::ItemOptionSpec {
            prefix: prefix.iter().map(|entry| (*entry).to_string()).collect(),
            candidates: candidates
                .iter()
                .map(|(key, label)| script::ItemOptionCandidate {
                    key: (*key).to_string(),
                    label: label.map(str::to_owned),
                })
                .collect(),
            sort_keys_by_label,
        });
        self
    }

    /// This schema as the panes read it (tests).
    pub fn schema_ref(&self) -> SchemaRef<'_> {
        SchemaRef::from_script(&self.defs)
    }

    /// Schema defaults over `overrides`, with the optional scenario inject
    /// (tests). Pure merge: no store involved.
    pub fn merged_bag(
        &self,
        overrides: &Map<String, Value>,
        inject: Option<&Map<String, Value>>,
    ) -> Map<String, Value> {
        script::merge_bag(&self.defs, overrides, inject)
    }

    /// The built-in gatherer card's schema (tests).
    pub fn gatherer() -> Self {
        Self {
            defs: script::gatherer::settings::schema().to_vec(),
        }
    }

    /// The built-in Quester card's schema (tests).
    pub fn quester_card() -> Self {
        Self {
            defs: (script::quester::card::CARD.schema)().to_vec(),
        }
    }
}

/// A quest the built-in Quester card refuses, if it names one (tests).
pub fn unavailable_quest(id: &str) -> Option<&'static str> {
    script::quester::card::unavailable_quest(id)
}

/// Reset the quester folder registry to its default (disabled) source, so
/// folder-source tests never leak into each other (tests).
pub fn reset_quester_registry() {
    script::quester::registry::set_source(script::quester::registry::FolderSource::default());
}
