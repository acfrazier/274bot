//! Deploy fingerprint: static release label plus the crate version.
//!
//! Visible line is `beta 3 · 0.3.0`. Hover is the crate version alone.
//! Bump [`RELEASE`] by hand when the public name changes.

/// Public name on the dim line. Not derived from git or Cargo.toml.
pub const RELEASE: &str = "beta 3";
/// Crate version (`Cargo.toml`), shown on the dim line and on hover.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// `beta 3 · 0.3.0`
pub fn line(release: &str, version: &str) -> String {
    format!("{release} · {version}")
}

/// Panel dim-line text.
pub fn build_line() -> String {
    line(RELEASE, VERSION)
}

/// Hover: the crate version.
pub fn build_tooltip() -> String {
    VERSION.to_string()
}

