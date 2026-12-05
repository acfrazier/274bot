use crate::scripts::SettingView;
use serde_json::Value;

/// Options shared by the panel and TUI, including read-time aliases and
/// preserved values that are no longer present in the selected facts.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ParameterOptions {
    pub(super) values: Vec<String>,
    pub(super) labels: Vec<String>,
    /// Number of trailing display-only values that are not picker choices.
    pub(super) preserved: usize,
    pub(super) aliases: Vec<(String, String)>,
    pub(super) case_insensitive: bool,
}

impl ParameterOptions {
    /// Stored option keys, including preserved display-only rows.
    pub fn values(&self) -> &[String] {
        &self.values
    }

    /// Labels parallel to [`Self::values`].
    pub fn labels(&self) -> &[String] {
        &self.labels
    }

    /// Number of trailing display-only values that are not picker choices.
    pub fn preserved(&self) -> usize {
        self.preserved
    }

    pub(super) fn canonical_option<'a>(&'a self, value: &'a str) -> &'a str {
        if self.values.iter().any(|option| option == value) {
            return value;
        }
        if self.case_insensitive {
            if let Some(option) = self
                .values
                .iter()
                .find(|option| option.eq_ignore_ascii_case(value))
            {
                return option;
            }
        }
        self.aliases
            .iter()
            .find(|(alias, _)| alias.eq_ignore_ascii_case(value))
            .map(|(_, canonical)| canonical.as_str())
            .unwrap_or(value)
    }

    pub fn matches_option(&self, value: &str, option: &str) -> bool {
        self.canonical_option(value) == option
    }

    fn is_preserved_value(&self, preserved: &[String], value: &str) -> bool {
        preserved
            .iter()
            .any(|option| self.matches_option(value, option))
    }

    pub fn value_for(&self, value: &str) -> String {
        self.canonical_option(value).to_owned()
    }

    pub fn label_for<'a>(&'a self, value: &'a str) -> &'a str {
        let canonical = self.canonical_option(value);
        self.values
            .iter()
            .position(|option| option == canonical)
            .and_then(|index| self.labels.get(index))
            .map(String::as_str)
            .unwrap_or(value)
    }

    /// The text a scalar picker shows for the stored value `stored` of
    /// `def`. A blank value of a field whose source gives blank a meaning
    /// reads as that meaning (see [`crate::scripts::SettingView::blank_label`]), never
    /// as "None" and never as the first choice; any other value reads as its
    /// option label.
    pub fn scalar_label<'a>(&'a self, def: SettingView<'a>, stored: &'a str) -> &'a str {
        if stored.is_empty() && !self.values.iter().any(String::is_empty) {
            if let Some(blank) = def.blank_label() {
                return blank;
            }
        }
        self.label_for(stored)
    }

    /// Values eligible for scalar picker controls. Preserved entries remain
    /// in `values` for display and array removal, but never appear here.
    pub fn selectable(&self) -> &[String] {
        &self.values[..self.values.len().saturating_sub(self.preserved)]
    }

    /// Whether `values[index]` is a picker choice rather than a preserved
    /// display-only row.
    pub fn is_selectable_index(&self, index: usize) -> bool {
        index < self.selectable().len()
    }

    /// Toggle `values[index]` in a `string[]` selection for both front ends.
    /// A preserved row can be removed but never added. Returns whether the
    /// selection changed.
    pub fn toggle_array_choice(&self, selected: &mut Vec<String>, index: usize) -> bool {
        let Some(option) = self.values.get(index) else {
            return false;
        };
        if selected
            .iter()
            .any(|value| self.matches_option(value, option))
        {
            selected.retain(|value| !self.matches_option(value, option));
            true
        } else if self.is_selectable_index(index) {
            selected.push(option.clone());
            true
        } else {
            false
        }
    }

    /// Whether a `string[]` picker has choices or a saved preserved row to
    /// remove. The iterator keeps this policy allocation-free for both UIs.
    pub fn can_edit_array<'a>(&self, selected: impl IntoIterator<Item = &'a str>) -> bool {
        if !self.is_empty() {
            return true;
        }
        let preserved = &self.values[self.selectable().len()..];
        selected
            .into_iter()
            .any(|value| self.is_preserved_value(preserved, value))
    }

    /// Borrow labels for stored values that are preserved rows (no longer
    /// choices, e.g. an unavailable quest with its reason).
    pub fn preserved_stored_labels<'a>(
        &'a self,
        stored: &'a Value,
    ) -> impl Iterator<Item = &'a str> + 'a {
        let preserved = &self.values[self.selectable().len()..];
        std::iter::once(stored.as_str())
            .flatten()
            .chain(
                stored
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            )
            .filter(move |value| self.is_preserved_value(preserved, value))
            .map(move |value| self.label_for(value))
    }

    /// Match one option's label or value with an ASCII case-insensitive
    /// substring query. This is allocation-free for use while drawing lists.
    pub fn matches_query(&self, index: usize, query: &str) -> bool {
        let Some(value) = self.values.get(index) else {
            return false;
        };
        let label = self
            .labels
            .get(index)
            .map_or(value.as_str(), String::as_str);
        ascii_contains_case_insensitive(value, query)
            || ascii_contains_case_insensitive(label, query)
    }

    /// Return the next selectable value, wrapping and skipping refused rows.
    pub fn next_selectable(&self, value: &str) -> Option<&str> {
        let values = self.selectable();
        if values.is_empty() {
            return None;
        }
        let current = values
            .iter()
            .position(|option| option.as_str() == self.canonical_option(value));
        let index = current.map_or(0, |current| (current + 1) % values.len());
        Some(values[index].as_str())
    }

    pub fn is_empty(&self) -> bool {
        self.selectable().is_empty()
    }
    pub fn normalize_value(&self, value: &Value) -> Value {
        match value {
            Value::String(value) => Value::String(self.value_for(value)),
            Value::Array(values) => Value::Array(
                values
                    .iter()
                    .map(|value| match value.as_str() {
                        Some(value) => Value::String(self.value_for(value)),
                        None => value.clone(),
                    })
                    .collect(),
            ),
            _ => value.clone(),
        }
    }
}

fn ascii_contains_case_insensitive(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}
