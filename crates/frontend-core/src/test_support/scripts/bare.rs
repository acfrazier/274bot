//! A script library with nothing imported, for front-end tests that read the
//! cards a build ships.

use std::path::Path;

use crate::scripts::Scripts;

/// A [`Scripts`] over private stores under `directory`: no imports, no
/// catalog, only the cards the build itself offers.
pub fn bare_scripts(directory: &Path) -> Scripts {
    #[cfg(feature = "js")]
    {
        super::install_catalog_cards();
        Scripts::new(script_js::JsLibrary::with_cache(
            super::catalogue_references_at(&directory.join("state")),
            directory.join("js-cache"),
        ))
    }
    #[cfg(not(feature = "js"))]
    {
        let _ = directory;
        Scripts::new()
    }
}
