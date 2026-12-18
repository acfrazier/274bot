use api::snapshot::WorldTile;

use super::{CatalogAvoidError, ZoneTableView};
use crate::router::AvoidRect;

impl ZoneTableView<'_> {
    /// Resolve a declarative catalog-avoid rule against this pack's baked
    /// group geometry and append any active rectangles to `out`.
    pub fn push_catalog_avoid(
        self,
        id: &str,
        from: WorldTile,
        to: WorldTile,
        combat_level: Option<i32>,
        out: &mut Vec<AvoidRect>,
    ) -> Result<(), CatalogAvoidError> {
        self.table
            .push_catalog_avoid(id, from, to, combat_level, out)
    }
}
