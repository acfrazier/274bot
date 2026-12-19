#[cfg(feature = "test-support")]
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use client::config::{Cache, ObjType};
use client::dash3d::store::ModelStore;
use client::graphics::{Pix32, Pix3DDraw};
use parking_lot::RwLock;

static CLIENT_CACHE: LazyLock<RwLock<Option<Weak<Cache>>>> = LazyLock::new(|| RwLock::new(None));
static CLIENT_CACHE_PTR: AtomicUsize = AtomicUsize::new(0);
static ITEM_ICON_PIX3D: LazyLock<Mutex<Pix3DDraw>> =
    LazyLock::new(|| Mutex::new(Pix3DDraw::default()));
#[cfg(feature = "test-support")]
struct ClientCacheTestOverride {
    active: bool,
    cache: Option<Weak<Cache>>,
}

#[cfg(feature = "test-support")]
std::thread_local! {
    static CLIENT_CACHE_TEST_OVERRIDE: RefCell<ClientCacheTestOverride> =
        const { RefCell::new(ClientCacheTestOverride { active: false, cache: None }) };
}

#[cfg(feature = "test-support")]
fn with_test_cache<R>(f: impl FnOnce(&mut Option<Weak<Cache>>) -> R) -> Option<R> {
    CLIENT_CACHE_TEST_OVERRIDE.with(|override_cache| {
        let mut override_cache = override_cache.borrow_mut();
        if !override_cache.active {
            return None;
        }
        Some(f(&mut override_cache.cache))
    })
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
#[must_use]
pub struct ClientAdapterCacheTestIsolation(std::marker::PhantomData<std::rc::Rc<()>>);

#[cfg(feature = "test-support")]
impl Drop for ClientAdapterCacheTestIsolation {
    fn drop(&mut self) {
        let _ = CLIENT_CACHE_TEST_OVERRIDE.try_with(|override_cache| {
            let mut override_cache = override_cache.borrow_mut();
            override_cache.active = false;
            override_cache.cache = None;
        });
    }
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn isolate_client_adapter_cache_for_tests() -> ClientAdapterCacheTestIsolation {
    CLIENT_CACHE_TEST_OVERRIDE.with(|override_cache| {
        let mut override_cache = override_cache.borrow_mut();
        assert!(
            !override_cache.active,
            "client adapter cache test isolation cannot be nested"
        );
        override_cache.active = true;
        override_cache.cache = None;
    });
    ClientAdapterCacheTestIsolation(std::marker::PhantomData)
}

fn publish_to(current: &mut Option<Weak<Cache>>, cache: &Arc<Cache>) {
    if current
        .as_ref()
        .is_some_and(|current| current.as_ptr() == Arc::as_ptr(cache))
    {
        return;
    }
    *current = Some(Arc::downgrade(cache));
}

pub(super) fn publish(cache: &Arc<Cache>) {
    #[cfg(feature = "test-support")]
    {
        api::snapshot::register_item_icon_resolver(resolve_item_icon_pixels);
        if with_test_cache(|current| publish_to(current, cache)).is_some() {
            return;
        }
    }
    let ptr = Arc::as_ptr(cache) as usize;
    if CLIENT_CACHE_PTR.load(Ordering::Acquire) == ptr {
        return;
    }
    api::snapshot::register_item_icon_resolver(resolve_item_icon_pixels);
    let mut current = CLIENT_CACHE.write();
    publish_to(&mut current, cache);
    CLIENT_CACHE_PTR.store(ptr, Ordering::Release);
}

fn resolve_item_icon_pixels(id: i32) -> Option<api::snapshot::ItemIconPixels> {
    client_adapter_cache().and_then(|cache| cache.item_icon_pixels(id))
}

struct Pix32Backing(Arc<Pix32>);

impl api::snapshot::ItemIconBacking for Pix32Backing {
    fn width(&self) -> i32 {
        self.0.wi
    }

    fn height(&self) -> i32 {
        self.0.hi
    }

    fn data(&self) -> &[i32] {
        &self.0.data
    }
}

/// Shared immutable item pixels for a synchronous ClientAdapter read.
#[doc(hidden)]
pub type ItemIconPixels = api::snapshot::ItemIconPixels;

fn wrap_icon(sprite: Arc<Pix32>) -> ItemIconPixels {
    ItemIconPixels::new(Arc::new(Pix32Backing(sprite)))
}

/// The process-wide client cache used by native ClientAdapter readers.
#[doc(hidden)]
#[derive(Clone)]
pub struct ClientAdapterCache(Arc<Cache>);

impl ClientAdapterCache {
    /// Find the shared count-one item sprite, rendering it into the canonical
    /// ModelStore only on a miss. Each caller gets the immutable shared Arc.
    pub fn item_icon_pixels(&self, id: i32) -> Option<ItemIconPixels> {
        if id < 0 {
            return None;
        }
        if let Some(sprite) = cached_item_sprite(id) {
            return Some(wrap_icon(sprite));
        }

        let mut pix3d = ITEM_ICON_PIX3D
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if ObjType::get_sprite(&self.0, &mut pix3d, id, 0, 1).is_none() {
            *pix3d = Pix3DDraw::default();
            return None;
        }
        drop(pix3d);

        cached_item_sprite(id).map(wrap_icon)
    }
}

/// Upgrade the selected client cache handle; GameSnapshot refreshes it from the
/// same Client whose facts are posted to the isolate. Test-support scopes use
/// a per-thread handle so parallel tests cannot replace one another's cache.
#[doc(hidden)]
pub fn client_adapter_cache() -> Option<ClientAdapterCache> {
    shared_cache().map(ClientAdapterCache)
}

/// The selected cache handle itself, for the read-only config accessors.
pub(super) fn shared_cache() -> Option<Arc<Cache>> {
    #[cfg(feature = "test-support")]
    if let Some(cache) = with_test_cache(|current| current.as_ref().and_then(Weak::upgrade)) {
        return cache;
    }
    CLIENT_CACHE.read().as_ref().and_then(Weak::upgrade)
}

fn cached_item_sprite(id: i32) -> Option<Arc<Pix32>> {
    let mut store = ModelStore::instance().lock().ok()?;
    let sprite = store.sprite(id)?;
    (sprite.ohi == 1 || sprite.ohi == -1).then_some(sprite)
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn set_client_adapter_cache_for_tests(cache: Arc<Cache>) {
    publish(&cache);
}
#[cfg(feature = "test-support")]
fn is_same_cache(current: Option<&Weak<Cache>>, cache: &Arc<Cache>) -> bool {
    current.is_some_and(|held| held.as_ptr() == Arc::as_ptr(cache))
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn clear_client_adapter_cache_for_tests(cache: &Arc<Cache>) {
    if with_test_cache(|current| {
        if is_same_cache(current.as_ref(), cache) {
            *current = None;
        }
    })
    .is_some()
    {
        return;
    }
    let mut current = CLIENT_CACHE.write();
    if is_same_cache(current.as_ref(), cache) {
        *current = None;
        CLIENT_CACHE_PTR.store(0, Ordering::Release);
    }
}
