use std::fmt;

use nav_planner::map::{MapError, Text};

use super::catalogue::WalkCatalogue;

/// Catalogue query state. Updating is done on edit/publication, not in paint.
#[derive(Default)]
pub struct WalkSearch(host_play::walk_map::Search);

impl WalkSearch {
    pub fn update(&mut self, catalogue: &WalkCatalogue, query: &str) -> Result<bool, MapError> {
        self.0.update(&catalogue.0, query)
    }
    pub fn results(&self) -> &[usize] {
        self.0.results()
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// Stored slash-separated map name formatted for a list or canvas.
#[derive(Clone, Copy, Debug)]
pub struct WalkDisplayName<'a>(pub(super) &'a str);

impl<'a> WalkDisplayName<'a> {
    pub fn raw(self) -> &'a str {
        self.0
    }
}

impl fmt::Display for WalkDisplayName<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&host_play::walk_map::DisplayName::new(self.0), f)
    }
}

/// Append a display form into the caller's reused buffer (`/` becomes space).
pub fn display_walk_name_into(raw: &str, out: &mut String) {
    host_play::walk_map::display_name_into(raw, out);
}

/// Validate that a search query stays within the map text boundary.
pub fn validate_walk_search(query: &str) -> Result<(), MapError> {
    if query.len() > Text::MAX_BYTES {
        Err(MapError::Limit("search text"))
    } else {
        Ok(())
    }
}
