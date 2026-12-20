//! 274 client library for the 274bot host (`FR-client-bothost`
//! `r274-bh-modular`). wgpu GPU 3D by default; `BOT_CPU=1` is CpuPix3D.
//! No bot action API — packet timing and `doAction` stay Java-shaped.

pub mod client;
pub mod config;
pub mod content_identity;
pub mod core;
pub mod dash3d;
pub mod datastruct;
pub mod graphics;
pub mod io;
pub mod login_rsa;
pub mod map_cache;
pub mod render;
pub mod session;
pub mod sound;
#[cfg(test)]
mod test_allocator;
#[cfg(test)]
pub(crate) mod test_support;
pub mod tls;
pub mod transport;
pub mod unpack;
pub mod util;
pub mod wordfilter;
pub use client::client::{
    CheatAdmission, CheatRefusal, CheatSend, ClientAdoptionError, JagFileSpec, TryMoveArgs,
};
pub use login_rsa::{
    active_pair, JAVA_LOGIN_RSAE, JAVA_LOGIN_RSAN, PROD_LOGIN_RSAE, PROD_LOGIN_RSAN,
};
pub use session::{ClientConfigFlags, ClientSessionConfig, ClientSessionProfile};
pub use transport::{
    cache_dir, config_jag, content_dir, engine_dir, operator_home, private_pem, unpack_dir,
    Transport,
};

/// Whether verbose client-side diagnostics are on (`BOT_DEBUG=1`), cached
/// once per process. Used by the scene-build / on-demand paths to dump the
/// loc stream they actually receive, so a live run can be compared against
/// the packed cache data. Render dumps are [`render_debug_enabled`].
fn bot_debug_value() -> bool {
    std::env::var("BOT_DEBUG").is_ok_and(|value| value == "1")
}

pub fn debug_enabled() -> bool {
    use std::sync::LazyLock;
    static ON: LazyLock<bool> = LazyLock::new(bot_debug_value);
    *ON
}

/// GPU/CPU render dumps (`[gpu-emit]`, `[winding]`, atlas, …). Separate
/// from [`debug_enabled`] so nav live traces are not drowned. `BOT_RENDER_DEBUG=1`.
fn render_debug_value() -> bool {
    std::env::var("BOT_RENDER_DEBUG").is_ok_and(|value| value == "1")
}

pub fn render_debug_enabled() -> bool {
    use std::sync::LazyLock;
    static ON: LazyLock<bool> = LazyLock::new(render_debug_value);
    *ON
}

pub mod profiling;
