#[cfg(feature = "js")]
use std::path::PathBuf;

use serde_json::Value;

#[cfg(feature = "js")]
use super::CardSource;
use super::{ControlActivation, ParameterEditKey, ScriptChoice};

/// A click on a script's paint (a button or select row choice) for the paint
/// `generation` it was drawn from. Host Pause, Resume and Stop rows never make one.
#[derive(Debug)]
pub struct PaintInput(pub(crate) PaintAction);

#[derive(Debug)]
pub(crate) enum PaintAction {
    Click {
        id: String,
        generation: u64,
    },
    Select {
        key: String,
        name: String,
        generation: u64,
    },
    /// A host control, before the seam checks its binding.
    Control(ControlActivation),
    /// A host control the seam refused before dispatch, and why.
    Refused(&'static str),
}

impl PaintInput {
    /// A click on the paint button `id`.
    pub(crate) fn click(id: String, generation: u64) -> Self {
        Self(PaintAction::Click { id, generation })
    }

    /// The choice `name` in the paint select row `key`.
    pub fn select(key: String, name: String, generation: u64) -> Self {
        Self(PaintAction::Select {
            key,
            name,
            generation,
        })
    }
}

#[derive(Debug)]
pub(crate) struct StagedSetting {
    pub(crate) profile: Option<String>,
    pub(crate) selection: ScriptChoice,
    pub(crate) field: String,
    pub(crate) value: Value,
}

#[derive(Debug)]
pub(crate) struct StagedParameterValidation {
    pub(crate) key: ParameterEditKey,
    pub(crate) selection: ScriptChoice,
    pub(crate) field: String,
    pub(crate) baseline_text: String,
    pub(crate) baseline_value: Option<Value>,
    pub(crate) definition: script::SettingDef,
    pub(crate) options: Vec<String>,
}

#[cfg(feature = "js")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogActionKind {
    Fill,
    Import,
    Refresh,
}

#[cfg(feature = "js")]
#[derive(Debug)]
pub(crate) struct StagedCatalogAction {
    pub(crate) kind: CatalogActionKind,
    pub(crate) root: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncCommandInput {
    Prepare,
    Apply,
}

#[derive(Debug)]
pub(crate) struct StagedSyncCommand {
    pub(crate) command: SyncCommandInput,
    pub(crate) source: String,
    pub(crate) selection: ScriptChoice,
}

#[cfg(feature = "js")]
#[derive(Debug)]
pub(super) struct StagedReloadTarget {
    pub(super) source: CardSource,
    pub(super) lookup: String,
}

#[derive(Debug)]
pub(crate) enum StagedParameterDiscard {
    Field(ParameterEditKey),
    Profile(String),
}
