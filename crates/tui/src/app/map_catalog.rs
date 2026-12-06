use std::sync::Arc;

use frontend_core::walk_map::WalkCatalogue;
use nav_planner::map::poi::PoiRecord;
use nav_planner::router::FindOptions;

use crate::map::ObservedMark;

use super::types::{MapCatalogueStatus, TuiApp};

impl TuiApp {
    /// Resolve fresh durable globals and the one-shot permission through
    /// the shared projection used to render the same controls.
    pub fn map_find_options(&mut self) -> FindOptions {
        self.refresh_walk_permissions();
        self.walk_permissions
            .manual_options(self.map_route_through_zones)
    }

    /// Shared model adapters may publish a ready catalogue after activation.
    /// This does not decode PNGs and is intentionally separate from `draw`.
    pub fn set_map_catalogue(&mut self, pois: Vec<PoiRecord>, coverage: impl Into<String>) {
        self.map_pois = pois;
        self.map_coverage = coverage.into();
        self.map_catalogue_status = MapCatalogueStatus::Ready;
        self.update_map_search();
    }

    /// Retain the frontend-owned catalogue; draw and search borrow it.
    pub fn bind_walk_catalogue(&mut self, catalogue: Arc<WalkCatalogue>) {
        let messages: Vec<_> = catalogue.coverage_messages().collect();
        let coverage = if messages.is_empty() {
            format!(
                "coverage: client {:?}  navpois {:?}",
                catalogue.client_status(),
                catalogue.service_status()
            )
        } else {
            format!("coverage: {}", messages.join("; "))
        };
        if let Some(context) = self.map_model.context() {
            self.map_model
                .bind(context.with_overlay(Some(catalogue.key())));
        }
        self.map_catalogue = Some(catalogue);
        self.map_pois.clear();
        self.map_coverage = coverage;
        self.map_catalogue_status = MapCatalogueStatus::Ready;
        self.update_map_search();
    }

    pub fn set_map_unavailable(&mut self, reason: impl Into<String>) {
        self.map_catalogue_status = MapCatalogueStatus::Unavailable;
        self.map_coverage = reason.into();
        self.map_pois.clear();
        self.map_catalogue = None;
        self.map_search_index.clear();
        self.map_search_results.clear();
    }

    pub(crate) fn observed_marks(&self) -> Vec<ObservedMark> {
        self.map_observed
            .iter()
            .map(|obs| ObservedMark {
                x: obs.tile().x,
                z: obs.tile().z,
                level: obs.tile().level,
            })
            .collect()
    }
}
