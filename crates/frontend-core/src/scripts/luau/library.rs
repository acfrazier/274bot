//! The Luau library: the cards the runtime can start, the files still
//! restoring, the last refusal, and the per-file Start preparation the
//! scripts queue behind.

use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use super::builtin::{self, BUILTIN_LUAU_SCRIPTS};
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

pub(in crate::scripts) struct LuauLibrary {
    enabled: bool,
    /// The shipped scripts: always listed and startable, never imported,
    /// persisted or removed.
    builtin: Vec<LuauCard>,
    /// The imported files, listed once the imports are restored.
    cards: Vec<LuauCard>,
    pub(super) last_refusal: Option<LuauLoadFailure>,
    restore: VecDeque<FilePreparation>,
}

impl LuauLibrary {
    pub(in crate::scripts) fn new() -> Self {
        let mut last_refusal = None;
        let mut builtin = Vec::with_capacity(BUILTIN_LUAU_SCRIPTS.len());
        for entry in BUILTIN_LUAU_SCRIPTS {
            match LuauFile::builtin(entry) {
                Ok(file) => builtin.push(file.card()),
                Err(error) => last_refusal = Some(error),
            }
        }
        Self {
            enabled: false,
            builtin,
            cards: Vec::new(),
            last_refusal,
            restore: VecDeque::new(),
        }
    }

    /// The preparation of the card `lookup` names: a shipped script from its
    /// embedded source, else the file at that path.
    pub(super) fn preparation(&self, lookup: &str, for_start: bool) -> FilePreparation {
        FilePreparation {
            path: Arc::new(Path::new(lookup).to_path_buf()),
            builtin: builtin::find(lookup),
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

    /// Every card the library lists: the shipped scripts, then the imports.
    pub(in crate::scripts) fn visible_cards(&self) -> impl Iterator<Item = &LuauCard> {
        self.builtin.iter().chain(self.imported_cards())
    }

    /// The imported files, once restored.
    pub(in crate::scripts) fn imported_cards(&self) -> &[LuauCard] {
        if self.enabled {
            &self.cards
        } else {
            &[]
        }
    }

    pub(in crate::scripts) fn card(&self, identity: &str) -> Option<&LuauCard> {
        self.builtin
            .iter()
            .chain(&self.cards)
            .find(|card| card.identity_matches(identity))
    }

    /// Why no card is known for `lookup`.
    pub(in crate::scripts) fn missing_message(lookup: &str) -> String {
        if Path::new(lookup).extension().is_none() {
            Self::unavailable_builtin_message(lookup)
        } else {
            format!("Luau script is not imported: {lookup}")
        }
    }

    /// The refusal for a shipped script this build does not offer.
    pub(in crate::scripts) fn unavailable_builtin_message(id: &str) -> String {
        format!("Built-in Luau script is not available in this build: {id}")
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
                self.restore.push_back(self.preparation(path, false));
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
        if card.is_builtin() {
            return;
        }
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
