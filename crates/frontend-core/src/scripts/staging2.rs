use std::path::PathBuf;

use crate::command::Subject;

use super::staging::{PendingApplicationCommand, PendingApplicationWait, PendingStartCommand};
#[cfg(feature = "js")]
use super::StagedReloadTarget;
#[cfg(feature = "js")]
use super::{CardSource, CatalogActionKind, StagedCatalogAction};
use super::{
    ParameterEditKey, ScriptChoice, Scripts, StagedParameterDiscard, StagedSyncCommand,
    SyncCommandInput,
};

impl Scripts {
    #[cfg(feature = "js")]
    /// Stage catalogue work for `ImportCatalog`.
    pub fn stage_catalog_action(&mut self, kind: CatalogActionKind, root: Option<PathBuf>) {
        self.staged_catalog_action = Some(StagedCatalogAction { kind, root });
    }

    #[cfg(feature = "js")]
    pub(crate) fn take_staged_catalog_action(&mut self) -> Option<StagedCatalogAction> {
        self.staged_catalog_action.take()
    }

    #[cfg(feature = "js")]
    /// Stage an explicit defer/clear choice for the catalogue import.
    pub fn stage_defer_catalog(&mut self, deferred: bool) {
        self.staged_defer_catalog = Some(deferred);
    }

    #[cfg(feature = "js")]
    pub(crate) fn take_staged_defer_catalog(&mut self) -> Option<bool> {
        self.staged_defer_catalog.take()
    }

    pub(crate) fn stage_sync_command(
        &mut self,
        command: SyncCommandInput,
        source: &str,
        selection: &ScriptChoice,
    ) {
        self.staged_sync = Some(StagedSyncCommand {
            command,
            source: source.to_owned(),
            selection: selection.duplicate(),
        });
    }

    pub(crate) fn take_staged_sync_command(&mut self) -> Option<StagedSyncCommand> {
        self.staged_sync.take()
    }

    /// Stage the catalog root used by the next Start.
    pub fn stage_start_catalog_root(&mut self, root: Option<PathBuf>) {
        self.staged_start_catalog_root = root;
    }

    pub(crate) fn take_staged_start_catalog_root(&mut self) -> Option<PathBuf> {
        self.staged_start_catalog_root.take()
    }

    #[cfg(feature = "js")]
    pub fn stage_reload_target(&mut self, target: Option<(CardSource, String)>) {
        self.staged_reload_target =
            target.map(|(source, lookup)| StagedReloadTarget { source, lookup });
    }

    #[cfg(feature = "js")]
    pub(crate) fn take_staged_reload_target(&mut self) -> Option<(CardSource, String)> {
        self.staged_reload_target
            .take()
            .map(|target| (target.source, target.lookup))
    }

    #[cfg(feature = "js")]
    pub fn stage_transpile_target(&mut self, source: CardSource, lookup: &str) {
        self.staged_transpile_target = Some((source, lookup.to_owned()));
    }

    #[cfg(feature = "js")]
    pub(crate) fn take_staged_transpile_target(&mut self) -> Option<(CardSource, String)> {
        self.staged_transpile_target.take()
    }

    pub(crate) fn register_start_command(
        &mut self,
        profile: String,
        request: api::identity::RequestId,
        subject: Subject,
    ) {
        self.pending_start_commands
            .entry(profile)
            .or_default()
            .push(PendingStartCommand { request, subject });
    }

    /// Stage the focused parameter edit for `DiscardParameterText`.
    pub fn stage_parameter_discard(&mut self, key: ParameterEditKey) {
        self.staged_parameter_discard = Some(StagedParameterDiscard::Field(key));
    }

    /// Stage all drafts for one profile, including cards no longer displayed.
    /// Accepted writes still block Start until their terminal result.
    pub fn stage_profile_parameter_discard(&mut self, profile: &str) {
        self.staged_parameter_discard = Some(StagedParameterDiscard::Profile(profile.to_owned()));
    }

    pub(crate) fn take_staged_parameter_discard(&mut self) -> Option<StagedParameterDiscard> {
        self.staged_parameter_discard.take()
    }

    pub(crate) fn await_application_command(
        &mut self,
        request: api::identity::RequestId,
        wait: PendingApplicationWait,
    ) {
        self.pending_application_commands
            .push(PendingApplicationCommand { request, wait });
    }
}
