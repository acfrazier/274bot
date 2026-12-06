use std::sync::Arc;

/// Paint reach from a bound profile. First use checks the grid geometry.
pub struct WalkReachSource(Arc<host_play::profile::DeferredReach>);

impl WalkReachSource {
    pub(crate) fn from_host(source: Arc<host_play::profile::DeferredReach>) -> Self {
        Self(source)
    }

    /// Decode and verify on first paint demand, then share cached bits.
    pub fn get(&self) -> Option<Arc<[u64]>> {
        self.0.get()
    }
}
