// Focused Client implementation slice.
use super::super::*;

impl Client {
    pub(super) fn init_snapshot(&mut self) -> bool {
        // P1a ordered cache preparation + process-wide boot inject: validate
        // the selected version's snapshot, fetch only genuinely missing pack
        // files through the update-server fetch, unpack from the local store
        // or fill from this client's OnDemand worker when the store is absent
        // or incomplete, then inject once for the whole process. Concurrent
        // clients share one attempt (including a failed one); `first` gates
        // the status line so slots do not repeat it. Non-fatal: a snapshot
        // that cannot be prepared keeps the OnDemand fallback below.
        let (asset_transport, asset_host, asset_port) = self.session_asset_endpoint();
        let snapshot_loaded = match crate::unpack::boot_snapshot(
            &self.session_cache_dir(),
            &self.session_unpack_dir(),
            Some(crate::unpack::FetchEndpoint {
                transport: asset_transport,
                host: &asset_host,
                port: asset_port,
            }),
            self.on_demand
                .as_mut()
                .map(|od| od as &mut dyn crate::unpack::EntrySource),
        ) {
            crate::unpack::SnapshotBoot::Ready {
                loaded,
                first,
                published,
            } => {
                if first {
                    let action = if published { "prepared" } else { "reusing" };
                    eprintln!(
                        "{}bot: {action} cache snapshot ({} models, {} anim records)",
                        self.revision().as_i32(),
                        loaded.models,
                        loaded.anim_records
                    );
                }
                true
            }
            crate::unpack::SnapshotBoot::Degraded { reason, first } => {
                if first {
                    eprintln!(
                        "{}bot: cache snapshot unavailable: {reason}; using OnDemand fallback",
                        self.revision().as_i32()
                    );
                }
                false
            }
        };
        // Fallback when the snapshot is absent: unpack every model already in
        // the local file store (idx1) the server served — no
        // OnDemand/server round-trip — so a random-event model (the Maze
        // walls) is available at boot. The OnDemand request below still
        // fetches anything the live cache lacks.
        if !snapshot_loaded {
            if let Some(od) = self.on_demand.as_ref() {
                od.unpack_models_from_cache(&self.session_cache_dir());
            }
        }
        snapshot_loaded
    }
}
