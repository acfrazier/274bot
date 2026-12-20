use super::*;

/// The process-wide region table: every region some bot occupies, plus a
/// short strong list of recently used ones.
#[derive(Default)]
struct RegionCache {
    active: HashMap<RegionKey, Weak<SharedRegionBase>>,
    recent: VecDeque<Arc<SharedRegionBase>>,
}

static REGIONS: LazyLock<Mutex<RegionCache>> = LazyLock::new(Mutex::default);

fn regions() -> std::sync::MutexGuard<'static, RegionCache> {
    REGIONS.lock().unwrap_or_else(|p| p.into_inner())
}

impl RegionCache {
    fn touch(&mut self, base: &Arc<SharedRegionBase>) {
        if let Some(at) = self.recent.iter().position(|r| Arc::ptr_eq(r, base)) {
            if at == 0 {
                return;
            }
            let entry = self.recent.remove(at).expect("position is in range");
            self.recent.push_front(entry);
        } else {
            self.recent.push_front(base.clone());
            self.recent.truncate(RECENT_REGIONS);
        }
    }
}

/// A live shared base for `key`, if any bot or the recent list holds one.
pub(crate) fn lookup_region(key: &RegionKey, cache: &Arc<Cache>) -> Option<Arc<SharedRegionBase>> {
    let mut table = regions();
    let found = table
        .active
        .get(key)
        .and_then(Weak::upgrade)
        .filter(|base| base.matches(key, cache))?;
    table.touch(&found);
    Some(found)
}

/// Publish a freshly built base under its key.
pub(crate) fn publish_region(base: &Arc<SharedRegionBase>) {
    let Some(key) = base.key.clone() else {
        return;
    };
    let mut table = regions();
    table.active.retain(|_, weak| weak.strong_count() > 0);
    table.active.insert(key, Arc::downgrade(base));
    table.touch(base);
}
