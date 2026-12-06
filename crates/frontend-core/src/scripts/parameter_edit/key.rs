use super::edit::ParameterEdit;
use crate::scripts::ScriptChoice;
use serde_json::Value;

/// Identity of one editable field in one profile's selected card.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct ParameterEditKey {
    pub(super) profile: Option<String>,
    pub(super) card: String,
    field: String,
}

impl ParameterEditKey {
    pub fn new(profile: Option<&str>, selection: &ScriptChoice, field: &str) -> Self {
        Self::for_sel(profile, selection.as_script(), field)
    }

    fn for_sel(profile: Option<&str>, selection: &script::ScriptSel, field: &str) -> Self {
        let card = match selection {
            script::ScriptSel::Compiled(id) => script::compiled_identity_key(*id),
            script::ScriptSel::Loaded(source, lookup) => {
                let source = match source {
                    script::ScriptSource::Catalog => "catalog",
                    script::ScriptSource::File => "file",
                    script::ScriptSource::Builtin => "builtin",
                };
                format!("{source}:{lookup}")
            }
        };
        Self {
            profile: profile.map(str::to_owned),
            card,
            field: field.to_owned(),
        }
    }

    pub(super) fn matches(
        &self,
        profile: Option<&str>,
        selection: &script::ScriptSel,
        field: &str,
    ) -> bool {
        if self.profile.as_deref() != profile || self.field != field {
            return false;
        }
        let (source, identity) = match selection {
            script::ScriptSel::Compiled(id) => ("compiled", id.0),
            script::ScriptSel::Loaded(source, identity) => (
                match source {
                    script::ScriptSource::Catalog => "catalog",
                    script::ScriptSource::File => "file",
                    script::ScriptSource::Builtin => "builtin",
                },
                identity.as_str(),
            ),
        };
        self.card
            .strip_prefix(source)
            .and_then(|rest| rest.strip_prefix(':'))
            == Some(identity)
    }

    pub(crate) fn matches_selection(&self, selection: &ScriptChoice, field: &str) -> bool {
        self.matches(self.profile.as_deref(), selection.as_script(), field)
    }

    /// Owned HashMap key for a first insert. Not [`Clone`].
    pub(crate) fn duplicate(&self) -> Self {
        Self {
            profile: self.profile.clone(),
            card: self.card.clone(),
            field: self.field.clone(),
        }
    }
}

pub(super) fn cached_parameter_key<'a>(
    cache: &'a mut Vec<ParameterEditKey>,
    scope: &mut Option<(Option<String>, script::ScriptSel)>,
    profile: Option<&str>,
    selection: &script::ScriptSel,
    field: &str,
) -> &'a ParameterEditKey {
    if scope
        .as_ref()
        .is_none_or(|(cached_profile, cached_selection)| {
            cached_profile.as_deref() != profile || cached_selection != selection
        })
    {
        cache.clear();
        *scope = Some((profile.map(str::to_owned), selection.clone()));
    }
    if let Some(index) = cache
        .iter()
        .position(|key| key.matches(profile, selection, field))
    {
        return &cache[index];
    }
    cache.push(ParameterEditKey::for_sel(profile, selection, field));
    cache.last().expect("cached parameter key")
}
pub(super) fn edit_mut_or_insert<'a>(
    edits: &'a mut std::collections::HashMap<ParameterEditKey, ParameterEdit>,
    key: &ParameterEditKey,
    initial_text: &str,
    baseline_value: &Option<Value>,
) -> &'a mut ParameterEdit {
    if !edits.contains_key(key) {
        edits.insert(
            key.duplicate(),
            ParameterEdit::new(initial_text, baseline_value.clone()),
        );
    }
    edits.get_mut(key).expect("inserted parameter edit")
}
