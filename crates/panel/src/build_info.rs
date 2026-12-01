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

#[cfg(test)]
mod tests {
    use super::{build_line, build_tooltip, line, RELEASE, VERSION};

    #[test]
    fn line_joins_release_and_version_with_a_middle_dot() {
        assert_eq!(line("alpha 2", "0.1.7"), "alpha 2 · 0.1.7");
    }

    #[test]
    fn panel_texts_carry_the_crate_version_without_git_state() {
        assert_eq!(build_line(), format!("{RELEASE} · {VERSION}"));
        assert_eq!(build_tooltip(), VERSION);
    }
}
