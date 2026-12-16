use std::path::Path;
use std::sync::Arc;

use api::host_log;
use api::hostlog::{Category, Level};
use api::identity::RequestIdMinter;
use api::loadout::Loadout;
use api::local_state::{
    AccountKey, ContentScope, DomainIdentity, ErrorCode, IdentityError, LocalStateDomain,
    StoreVersion,
};
use script::local_state::{SlotState, StatePort};

#[cfg(test)]
use super::PROVISIONAL_OPENED;
use super::{LocalStateService, ReadbackTicket, StateRoot};

/// What one `Play` composes for its slots: the process service, the launch
/// profile's namespace every account keys under, and the content scope.
/// Absent for a legacy direct connection: its slots keep bank memory for the
/// process only.
pub struct StateComposition {
    service: Arc<LocalStateService>,
    namespace: String,
    scope: ContentScope,
}

impl StateComposition {
    /// Compose `service` for accounts under `namespace` (the launch profile
    /// name) observing under `scope`.
    pub fn new(service: Arc<LocalStateService>, namespace: &str, scope: ContentScope) -> Self {
        Self {
            service,
            namespace: namespace.to_string(),
            scope,
        }
    }

    pub fn service(&self) -> &Arc<LocalStateService> {
        &self.service
    }

    /// The same namespace and scope over another `service`: a frontend's
    /// process service replacing the one a `Play` opened for itself.
    pub fn with_service(&self, service: Arc<LocalStateService>) -> Self {
        Self {
            service,
            namespace: self.namespace.clone(),
            scope: self.scope.clone(),
        }
    }

    /// The composition one `Play` builds for the profile `namespace` under
    /// `scope`, at `state_root`. With a process service `injected` it runs
    /// over that one writer and nothing else is opened; otherwise a
    /// provisional service opens its own connection on its first bank hint
    /// job. It opens the slot-facing domains a script reads through its
    /// capability, `Knowledge` included (the Underground Pass grid route):
    /// a domain left closed answers every read `NotReady` for the whole run.
    pub(crate) fn for_play(
        state_root: &Path,
        namespace: &str,
        scope: ContentScope,
        injected: Option<Arc<LocalStateService>>,
    ) -> Arc<Self> {
        let service = injected.unwrap_or_else(|| {
            #[cfg(test)]
            PROVISIONAL_OPENED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            LocalStateService::open(
                StateRoot::new(state_root.to_path_buf()),
                &[
                    LocalStateDomain::LoadoutsReferences,
                    LocalStateDomain::BankHints,
                    LocalStateDomain::ScriptRuntimeSettings,
                    LocalStateDomain::Knowledge,
                ],
                Arc::new(RequestIdMinter::new()),
            )
        });
        Arc::new(Self::new(service, namespace, scope))
    }

    pub fn scope(&self) -> &ContentScope {
        &self.scope
    }

    /// The durable account key of the slot named `username`, or why the
    /// name is not one (a name the server would refuse at login).
    pub fn account(&self, username: &str) -> Result<AccountKey, IdentityError> {
        AccountKey::try_new(&self.namespace, username)
    }

    /// The durable identity of `domain` for the slot named `username`.
    pub fn identity(
        &self,
        domain: LocalStateDomain,
        username: &str,
    ) -> Result<DomainIdentity, IdentityError> {
        self.account(username)
            .map(|account| DomainIdentity::new(domain, account, self.scope.clone()))
    }

    /// The capability the slot named `username` is bound with; `None` (with
    /// one warning line) when the name is not a login identity.
    pub fn slot_state(&self, username: &str) -> Option<Arc<SlotState>> {
        match self.account(username) {
            Ok(account) => Some(Arc::new(SlotState::new(
                Arc::clone(&self.service) as Arc<dyn StatePort>,
                account,
                self.scope.clone(),
            ))),
            Err(error) => {
                host_log!(
                    Category::Lifecycle,
                    Level::Warn,
                    slot = username,
                    "local state: {error}; the slot has no state capability"
                );
                None
            }
        }
    }

    /// Queue immutable operator loadouts for a Start without waiting for storage.
    pub(crate) fn start_loadouts(
        &self,
        username: &str,
        posted: Option<Arc<[Loadout]>>,
        runtime_settings: bool,
    ) -> Result<Box<dyn script::loadouts_store::StartLoadouts>, String> {
        self.identity(LocalStateDomain::LoadoutsReferences, username)
            .map_err(|error| format!("operator loadouts: {error}"))?;
        let key = api::local_state::LoadoutKey::OperatorPresets;
        let ticket = if posted.is_none() {
            Some(self.service.start_loadout_readback(&key).map_err(|code| {
                format!(
                    "operator loadouts: {code} ({})",
                    self.service.root().database_file().display()
                )
            })?)
        } else {
            None
        };
        let runtime = runtime_settings
            .then(|| self.identity(LocalStateDomain::ScriptRuntimeSettings, username))
            .transpose()
            .map_err(|error| format!("script runtime settings: {error}"))?;
        Ok(Box::new(StartLoadoutReadback {
            service: Arc::clone(&self.service),
            ticket,
            ready: posted.map(|rows| {
                script::local_state::OperatorLoadouts::from_rows(rows, StoreVersion::INITIAL)
            }),
            runtime: runtime.map(|identity| (identity, None)),
        }))
    }
}

struct StartLoadoutReadback {
    service: Arc<LocalStateService>,
    ticket: Option<ReadbackTicket>,
    ready: Option<script::local_state::OperatorLoadouts>,
    runtime: Option<(DomainIdentity, Option<ReadbackTicket>)>,
}

impl script::loadouts_store::StartLoadouts for StartLoadoutReadback {
    fn poll(&mut self) -> Option<Result<script::local_state::OperatorLoadouts, String>> {
        if let Some(ticket) = self.ticket {
            let key = api::local_state::LoadoutKey::OperatorPresets;
            match self.service.poll_loadout_readback(&key, ticket)? {
                Ok(snapshot) => {
                    self.ready = Some(snapshot.start_lease());
                    self.ticket = None;
                }
                Err(code) => {
                    return Some(Err(format!(
                        "operator loadouts: {code} ({})",
                        self.service.root().database_file().display()
                    )))
                }
            }
        }
        if let Some((identity, ticket)) = &mut self.runtime {
            if ticket.is_none() {
                match self.service.queue_readback(identity, None) {
                    Ok(queued) => *ticket = Some(queued),
                    Err(ErrorCode::NotReady { .. }) if self.service.is_open(identity.domain()) => {
                        return None
                    }
                    Err(code) => return Some(Err(format!("script runtime settings: {code}"))),
                }
            }
            match self
                .service
                .finish_readback(identity, ticket.expect("queued readback"), None)?
            {
                Ok(_) => self.runtime = None,
                Err(code) => {
                    return Some(Err(format!(
                        "script runtime settings: {code} ({})",
                        self.service.root().database_file().display()
                    )))
                }
            }
        }
        self.ready.take().map(Ok)
    }
}
