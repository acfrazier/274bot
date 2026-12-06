//! The Luau library: the cards the runtime can start, the files still
//! restoring, the last refusal, and the per-file Start preparation the
//! scripts queue behind.

use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use super::card::LuauCard;
use super::failure::LuauLoadFailure;
use super::file::{FilePreparation, LuauFile, PreparedLuauFile};

pub(in crate::scripts) const IMPORTS_KEY: &str = "luau_imports";

pub(super) struct StartDemand {
    pub(super) profile: String,
    pub(super) kind: super::super::StartKind,
    pub(super) tallied: bool,
    pub(super) assignment: Option<script::ScriptSel>,
    pub(super) had_arm: bool,
    pub(super) latched: bool,
}

pub(in crate::scripts) struct StartPreparation {
    pub(super) lookup: String,
    pub(super) file: FilePreparation,
    pub(super) ready: Option<PreparedLuauFile>,
    pub(super) published: bool,
    pub(super) demands: VecDeque<StartDemand>,
}

#[derive(Default)]
pub(in crate::scripts) struct LuauLibrary {
    enabled: bool,
    cards: Vec<LuauCard>,
    pub(super) last_refusal: Option<LuauLoadFailure>,
    restore: VecDeque<FilePreparation>,
}

impl LuauLibrary {
    pub(super) fn preparation(&self, path: &Path, for_start: bool) -> FilePreparation {
        FilePreparation {
            path: Arc::new(path.to_path_buf()),
            for_start,
            task: None,
        }
    }

    pub(in crate::scripts) fn restore_pending(&self) -> bool {
        !self.restore.is_empty()
    }

    pub(super) fn poll_restore(&mut self) {
        let Some(result) = self.restore.front_mut().and_then(FilePreparation::poll) else {
            return;
        };
        self.restore.pop_front();
        match result {
            Ok(prepared) => self.register(prepared.card),
            Err(error) => self.last_refusal = Some(error),
        }
    }

    pub(in crate::scripts) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(in crate::scripts) fn visible_cards(&self) -> &[LuauCard] {
        if self.enabled {
            &self.cards
        } else {
            &[]
        }
    }

    pub(in crate::scripts) fn card(&self, identity: &str) -> Option<&LuauCard> {
        self.cards
            .iter()
            .find(|card| card.identity_matches(identity))
    }

    pub(in crate::scripts) fn last_refusal(&self) -> Option<&LuauLoadFailure> {
        self.last_refusal.as_ref()
    }
    #[cfg(feature = "js")]
    pub(in crate::scripts) fn clear_refusal(&mut self) {
        self.last_refusal = None;
    }

    pub(in crate::scripts) fn set_disabled(&mut self) {
        self.enabled = false;
        self.restore.clear();
    }

    pub(in crate::scripts) fn restore(&mut self, references: Option<&Value>) {
        self.enabled = true;
        self.cards.clear();
        self.last_refusal = None;
        self.restore.clear();
        let mut seen = HashSet::new();
        let Some(paths) = references.and_then(Value::as_array) else {
            return;
        };
        for path in paths.iter().filter_map(Value::as_str) {
            if seen.insert(path) {
                self.restore
                    .push_back(self.preparation(Path::new(path), false));
            }
        }
    }

    pub(in crate::scripts) fn read_file(
        &mut self,
        path: &Path,
    ) -> Result<LuauFile, LuauLoadFailure> {
        match LuauFile::read(path) {
            Ok(file) => {
                self.last_refusal = None;
                Ok(file)
            }
            Err(error) => {
                self.last_refusal = Some(error.clone());
                Err(error)
            }
        }
    }

    pub(in crate::scripts) fn register(&mut self, card: LuauCard) {
        if let Some(existing) = self
            .cards
            .iter_mut()
            .find(|existing| existing.path == card.path)
        {
            *existing = card;
        } else {
            self.cards.push(card);
        }
        self.last_refusal = None;
    }
}
