//! Read-only cache, collision, and map-data facade over `client`.
//!
//! Exposes offline cache decoders, collision flags, and revision identifiers
//! without re-exporting live client loops, streams, or outbound protocol codecs.
#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::disallowed_macros))]
#![warn(missing_docs)]

pub use client::config;
pub use client::map_cache;

/// Read-only collision, map, and loc placement flags (excludes live scene entities).
pub mod dash3d {
    pub use client::dash3d::{CollisionFlag, LocAngle, LocShape, MapFlag};
}

/// Read-only sprite data needed by offline map rendering.
pub mod graphics {
    pub use client::graphics::Pix8;
}

/// Read-only archive and revision types (excludes network streams and client protocols).
pub mod io {
    pub use client::io::{ClientRevision, JagFile};
}
