//! The roster-world fallback of a runtime cache fill: after a connection
//! failure, the next world moves as a whole (game and asset endpoints).

use super::*;

/// The world fallback of a runtime cache fill. After a connection failure,
/// the fill moves on to the next roster world as a whole: its game endpoint
/// and its asset endpoint together. From the first failed lookup of a name
/// (`RuntimeCacheError::failed_lookup`), it passes over each later world
/// whose game host or asset host is that name. The stepped fill and the
/// one-call fill both report a failed lookup of either host.
///
/// Limit: the one-call fill (`prepare_runtime_cache`) looks up the asset
/// host again for each JAG download, and that error does not name the host.
/// So a name that looked up for `/crc` and then fails at the JAG download
/// can be looked up again for the next world that shares it. The cost is
/// one more resolver wait for each such world. Only a public (wss) roster
/// has more than one world.
pub(super) struct WorldFallback {
    count: usize,
    /// The roster index of the selected world.
    initial: usize,
    /// The number of roster worlds after `initial` that the chain passed.
    passed: usize,
    failed_lookups: Vec<String>,
}

impl WorldFallback {
    pub(super) fn new(selection: &ProfileSelection) -> Self {
        let worlds = &selection.profile.worlds;
        let count = selection.public_worlds.as_ref().map_or(1, |_| worlds.len());
        let initial = worlds
            .iter()
            .position(|world| {
                world.host == selection.game_host
                    && world.port == selection.game_port
                    && world.asset_host == selection.asset_host
                    && world.asset_port == selection.asset_port
            })
            .unwrap_or(0);
        Self {
            count,
            initial,
            passed: 0,
            failed_lookups: Vec::new(),
        }
    }

    /// After the fill of `selection` failed with `error`, select the next
    /// world in `selection`. False if `error` is not a connection failure
    /// or no world is left to try.
    pub(super) fn next(
        &mut self,
        selection: &mut ProfileSelection,
        error: &client_adapter::unpack::RuntimeCacheError,
    ) -> bool {
        if !error.is_connection() {
            return false;
        }
        if let Some(host) = error.failed_lookup() {
            self.failed_lookups.push(host.to_owned());
        }
        let worlds = &selection.profile.worlds;
        while self.passed + 1 < self.count {
            self.passed += 1;
            let world = &worlds[(self.initial + self.passed) % worlds.len()];
            if self
                .failed_lookups
                .iter()
                .any(|name| *name == world.host || *name == world.asset_host)
            {
                continue;
            }
            selection.game_host.clone_from(&world.host);
            selection.game_port = world.port;
            selection.asset_host.clone_from(&world.asset_host);
            selection.asset_port = world.asset_port;
            return true;
        }
        false
    }
}
