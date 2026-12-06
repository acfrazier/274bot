//! Test-support fixtures: sealed vaults over their own real state service.

use std::path::Path;
use std::sync::Arc;

use vault::Vault;

use super::create::create;
use super::store::ProfileStore;
use super::unlock::unlock;
use super::{JoinError, VaultTarget};
use crate::local_state::LocalStateService;

/// Sealed vault fixtures backed by their own real state service.
#[cfg(any(test, feature = "test-support"))]
pub fn create_fixture(path: &Path, passphrase: &str) -> Result<Vault, JoinError> {
    create_fixture_in(&fixture_service(path), "fixture", path, passphrase)
}

/// Seed an isolated fixture under the same state root and server as its caller.
#[cfg(any(test, feature = "test-support"))]
pub fn create_fixture_in(
    service: &Arc<LocalStateService>,
    server: &str,
    path: &Path,
    passphrase: &str,
) -> Result<Vault, JoinError> {
    create(service, &VaultTarget::new(server, path)?, passphrase)
        .map(|vault| fixture_writer(Arc::clone(service), vault))
}

/// Reopen a fixture over its real state service.
#[cfg(any(test, feature = "test-support"))]
pub fn unlock_fixture(path: &Path, passphrase: &str) -> Result<Vault, JoinError> {
    let service = fixture_service(path);
    unlock(&service, &VaultTarget::new("fixture", path)?, passphrase)
        .map(|vault| fixture_writer(service, vault))
}

#[cfg(any(test, feature = "test-support"))]
pub fn fixture_service(path: &Path) -> Arc<LocalStateService> {
    let root =
        crate::local_state::StateRoot::new(path.parent().unwrap_or(Path::new(".")).to_path_buf());
    LocalStateService::open_process(root)
}

#[cfg(any(test, feature = "test-support"))]
fn fixture_writer(service: Arc<LocalStateService>, mut vault: Vault) -> Vault {
    vault.set_fixture_writer(Arc::new(move |store, changes| {
        ProfileStore::joined(store, Arc::clone(&service)).commit(changes)
    }));
    vault
}
