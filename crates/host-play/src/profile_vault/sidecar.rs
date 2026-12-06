use std::path::PathBuf;

use crate::local_state::LocalStateService;

pub(super) fn update_path(service: &LocalStateService, server: &str) -> PathBuf {
    service
        .root()
        .state_dir()
        .join(format!("{server}.vault-next"))
}

pub(super) fn discard_sidecar(service: &LocalStateService, server: &str) {
    // Once the replacement is durable, a leftover encrypted sidecar is harmless.
    let _ = std::fs::remove_file(update_path(service, server));
}
