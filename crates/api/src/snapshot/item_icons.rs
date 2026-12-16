//! Read-only item icon pixel hook populated by `client-adapter` when a live
//! client cache is active, keeping `api` and `script-js` free of `client`.

use std::sync::{Arc, OnceLock};

/// Shared immutable backing for one decoded item icon sprite.
#[doc(hidden)]
pub trait ItemIconBacking: Send + Sync {
    fn width(&self) -> i32;
    fn height(&self) -> i32;
    fn data(&self) -> &[i32];
}

/// Shared immutable item pixels for a synchronous ClientAdapter read.
#[doc(hidden)]
pub struct ItemIconPixels(Arc<dyn ItemIconBacking>);

impl ItemIconPixels {
    /// Wrap a backing sprite handle.
    pub fn new(backing: Arc<dyn ItemIconBacking>) -> Self {
        Self(backing)
    }

    /// Sprite width in pixels.
    pub fn width(&self) -> i32 {
        self.0.width()
    }

    /// Sprite height in pixels.
    pub fn height(&self) -> i32 {
        self.0.height()
    }

    /// Row-major packed RGB pixels.
    pub fn data(&self) -> &[i32] {
        self.0.data()
    }
}

type Resolver = fn(i32) -> Option<ItemIconPixels>;
static RESOLVER: OnceLock<Resolver> = OnceLock::new();

/// Register the process-wide item icon resolver from `client-adapter`.
#[doc(hidden)]
pub fn register_item_icon_resolver(resolver: Resolver) {
    let _ = RESOLVER.set(resolver);
}

/// Resolve an item icon sprite from the active client cache, if registered.
#[doc(hidden)]
pub fn item_icon_pixels(id: i32) -> Option<ItemIconPixels> {
    RESOLVER.get().and_then(|resolver| resolver(id))
}
