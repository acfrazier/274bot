//! Pre-start zone disclosure cache for Quester (v2 delegates danger/wilderness gating
//! directly to card travel toggles and upfront preflight).

use crate::quester_paths::quester_registry_revision;
use crate::selection::ProfileIdentity;
use serde_json::{Map, Value};
use std::fmt::Write as _;
use std::sync::Arc;

pub const START_ZONE_SCOPE_TITLE: &str = "Start zone scope";
pub const START_ZONE_PANEL_SCROLL_HINT: &str = "Scroll this panel to read the full list.";
pub const START_ZONE_TUI_SCROLL_HINT: &str = "Scroll this list with j/k or PgUp/PgDn.";
pub const START_ZONE_UNAVAILABLE_NOTICE: &str = "The selected Quester scope is unavailable.";

/// One authored zone crossing disclosure entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuesterStartZone {
    pub id: String,
    pub step_id: Option<String>,
    pub name: String,
    pub reason: String,
    pub display_label: String,
}

/// Zone declarations scoped to one quest stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuesterStartZoneScope {
    pub quest_id: String,
    pub quest_name: String,
    pub role_id: Option<String>,
    pub stage_id: String,
    pub zones: Vec<QuesterStartZone>,
    pub display_label: String,
}

/// Complete pre-start disclosure for the selected Quester queue.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuesterStartZones {
    pub scopes: Vec<QuesterStartZoneScope>,
    unqualified_warning: Option<String>,
}

impl QuesterStartZones {
    pub fn is_empty(&self) -> bool {
        self.scopes.is_empty()
    }

    pub fn unqualified_warning(&self) -> Option<&str> {
        self.unqualified_warning.as_deref()
    }

    pub fn notice(&self) -> &'static str {
        if self.is_empty() {
            "No danger zones are declared. Quester walks avoid danger zones unless the global Danger routing setting is on."
        } else {
            "The guide asks to cross these zones. The global Danger routing setting, when on, lets every walk cross danger zones."
        }
    }

    pub fn append_plan_disclosure(&self, profile: &str, text: &mut String) {
        let _ = write!(text, "{profile}: {}", self.notice());
        if let Some(warning) = &self.unqualified_warning {
            let _ = write!(text, "\n  {warning}");
        }
        for scope in &self.scopes {
            let _ = write!(text, "\n  {}", scope.display_label);
            for zone in &scope.zones {
                let _ = write!(text, "\n    {} — {}", zone.display_label, zone.reason);
            }
        }
    }
}

/// Caches effective settings and derived disclosure by profile, generation, and revision.
#[derive(Debug, Default)]
pub struct QuesterStartZoneCache {
    profile: Option<ProfileIdentity>,
    profiles_generation: Option<u64>,
    registry_revision: Option<u64>,
    settings: Option<Map<String, Value>>,
    view: Option<Arc<Result<QuesterStartZones, String>>>,
}

impl QuesterStartZoneCache {
    pub fn settings_match(&self, profile: ProfileIdentity, generation: u64) -> bool {
        self.profile == Some(profile) && self.profiles_generation == Some(generation)
    }

    pub fn update_settings(
        &mut self,
        profile: ProfileIdentity,
        generation: u64,
        settings: Result<Map<String, Value>, String>,
    ) -> bool {
        let registry_revision = quester_registry_revision();
        self.profile = Some(profile);
        self.profiles_generation = Some(generation);
        self.registry_revision = Some(registry_revision);
        let view = match settings {
            Ok(settings) => {
                let view = resolve_selected_zones(&settings);
                self.settings = Some(settings);
                view
            }
            Err(reason) => {
                self.settings = None;
                Err(reason)
            }
        };
        let next = Some(Arc::new(view));
        let changed = self.view.as_deref() != next.as_deref();
        self.view = next;
        changed
    }

    pub fn update_unavailable(
        &mut self,
        profile: ProfileIdentity,
        generation: u64,
        reason: &str,
    ) -> bool {
        self.profile = Some(profile);
        self.profiles_generation = Some(generation);
        self.registry_revision = Some(quester_registry_revision());
        self.settings = None;
        let next = Some(Arc::new(Err(reason.to_owned())));
        let changed = self.view.as_deref() != next.as_deref();
        self.view = next;
        changed
    }

    pub fn refresh_registry(&mut self) -> bool {
        let revision = quester_registry_revision();
        if self.registry_revision == Some(revision) {
            return false;
        }
        self.registry_revision = Some(revision);
        let Some(settings) = self.settings.as_ref() else {
            return false;
        };
        let next = Some(Arc::new(resolve_selected_zones(settings)));
        let changed = self.view.as_deref() != next.as_deref();
        self.view = next;
        changed
    }

    pub fn clear(&mut self) -> bool {
        if self.view.is_none()
            && self.profile.is_none()
            && self.profiles_generation.is_none()
            && self.registry_revision.is_none()
            && self.settings.is_none()
        {
            return false;
        }
        self.profile = None;
        self.profiles_generation = None;
        self.registry_revision = None;
        self.settings = None;
        self.view = None;
        true
    }

    pub fn view(&self) -> Option<Result<&QuesterStartZones, &str>> {
        self.view.as_deref().map(|view| match view {
            Ok(zones) => Ok(zones),
            Err(reason) => Err(reason.as_str()),
        })
    }

    pub fn shared_view(&self) -> Option<Arc<Result<QuesterStartZones, String>>> {
        self.view.as_ref().map(Arc::clone)
    }
}

pub(crate) fn resolve_selected_zones(
    _bag: &Map<String, Value>,
) -> Result<QuesterStartZones, String> {
    Ok(QuesterStartZones::default())
}
