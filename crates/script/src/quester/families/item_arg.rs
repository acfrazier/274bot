//! One item selector for Path arguments: a selected alias or an exact selected id.

use super::super::compile::CompileError;
use api::game_data::{GameItem, SelectedGameData};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum ItemArg {
    Alias(String),
    Exact(ExactItemArg),
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ExactItemArg {
    pub id: i32,
}

impl ItemArg {
    pub fn resolve<'a>(
        &self,
        selected: &'a SelectedGameData,
    ) -> Result<&'a GameItem, CompileError> {
        match self {
            Self::Alias(alias) => selected
                .item_by_alias(alias)
                .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias.as_str())),
            Self::Exact(item) => selected.item_by_id(item.id).ok_or_else(|| {
                CompileError::code("unresolved-obj").with_detail(item.id.to_string())
            }),
        }
    }

    pub fn id(&self, selected: &SelectedGameData) -> Result<i32, CompileError> {
        self.resolve(selected).map(|item| item.id)
    }
}
