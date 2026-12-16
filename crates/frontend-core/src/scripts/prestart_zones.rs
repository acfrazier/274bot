//! Pre-start disclosure of the exact zone crossings selected by Quester's queue.
use crate::selection::ProfileIdentity;
use script::quester::path::{PathDocument, SequenceDocument, StepDocument};
use script::quester::queue::{Queue, QueueSettings};
use script::quester::registry::{self, PathRegistry};
use std::fmt::Write as _;
use std::sync::Arc;

pub const START_ZONE_SCOPE_TITLE: &str = "Start zone scope";
pub const START_ZONE_PANEL_SCROLL_HINT: &str = "Scroll this panel to read the full list.";
pub const START_ZONE_TUI_SCROLL_HINT: &str = "Scroll this list with j/k or PgUp/PgDn.";
pub const START_ZONE_UNAVAILABLE_NOTICE: &str = "The selected Quester scope is unavailable.";
use serde_json::{Map, Value};

/// One authored zone crossing, with the exact identifier the guide accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuesterStartZone {
    pub id: String,
    /// Step responsible for this declaration; `None` means stage scope.
    pub step_id: Option<String>,
    pub name: String,
    pub reason: String,
    /// Cached presentation label with scope and exact accepted `id`.
    pub display_label: String,
}

/// Zone declarations scoped to a guide stage, recipe, prelude, or progress reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuesterStartZoneScope {
    pub quest_id: String,
    pub quest_name: String,
    pub role_id: Option<String>,
    /// Sequence stage, or a named prelude, recipe, or progress-reader scope.
    pub stage_id: String,
    pub zones: Vec<QuesterStartZone>,
    /// Cached quest and declaration scope identity for both renderers.
    pub display_label: String,
}

/// Complete pre-start disclosure for the selected Quester queue.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuesterStartZones {
    pub scopes: Vec<QuesterStartZoneScope>,
    /// The one warning shown when the queue includes guides that live
    /// testing has not qualified. Set only when the user allowed them.
    unqualified_warning: Option<String>,
}

impl QuesterStartZones {
    pub fn is_empty(&self) -> bool {
        self.scopes.is_empty()
    }

    /// The shared warning for unqualified guides, when the user allowed them.
    pub fn unqualified_warning(&self) -> Option<&str> {
        self.unqualified_warning.as_deref()
    }

    /// The shared operator-facing explanation for this frozen disclosure.
    pub fn notice(&self) -> &'static str {
        if self.is_empty() {
            "No danger zones are declared. Quester walks avoid danger zones unless the global Danger routing setting is on."
        } else {
            "The guide asks to cross these zones. The request lets the walk cross any danger zone. The food guard is armed for the whole walk; protection runs only where a step requests it. The global Danger routing setting, when on, lets every walk cross danger zones."
        }
    }

    /// Append the shared per-profile disclosure used by plan and report text.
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

/// Caches effective settings and derived disclosure by profile, profile
/// generation, and the published registry revision.
#[derive(Debug, Default)]
pub struct QuesterStartZoneCache {
    profile: Option<ProfileIdentity>,
    profiles_generation: Option<u64>,
    registry_revision: Option<u64>,
    settings: Option<Map<String, Value>>,
    view: Option<Arc<Result<QuesterStartZones, String>>>,
}

impl QuesterStartZoneCache {
    /// Whether the durable effective settings are already cached for this
    /// profile version.
    pub fn settings_match(&self, profile: ProfileIdentity, generation: u64) -> bool {
        self.profile == Some(profile) && self.profiles_generation == Some(generation)
    }

    /// Refresh from one durable effective-settings read.
    pub fn update_settings(
        &mut self,
        profile: ProfileIdentity,
        generation: u64,
        settings: Result<Map<String, Value>, String>,
    ) -> bool {
        let (current_registry, registry_revision) = registry::snapshot_with_revision();
        self.profile = Some(profile);
        self.profiles_generation = Some(generation);
        self.registry_revision = Some(registry_revision);
        let view = match settings {
            Ok(settings) => {
                let view = resolve_selected_zones(&current_registry, &settings);
                self.settings = Some(settings);
                view
            }
            Err(reason) => {
                self.settings = None;
                Err(reason)
            }
        };
        self.view = Some(Arc::new(view));
        true
    }

    /// Store an unavailable-settings error for this profile version.
    pub fn update_unavailable(
        &mut self,
        profile: ProfileIdentity,
        generation: u64,
        reason: impl Into<String>,
    ) -> bool {
        let reason = reason.into();
        let registry_revision = registry::revision();
        if self.settings_match(profile, generation)
            && self.registry_revision == Some(registry_revision)
            && self
                .view
                .as_ref()
                .and_then(|view| view.as_ref().as_ref().err())
                .is_some_and(|previous| previous.as_str() == reason.as_str())
        {
            return false;
        }
        self.profile = Some(profile);
        self.profiles_generation = Some(generation);
        self.registry_revision = Some(registry_revision);
        self.settings = None;
        self.view = Some(Arc::new(Err(reason)));
        true
    }

    /// Re-resolve cached settings only when the registry publishes a new
    /// version. The common frame path reads one atomic and allocates nothing.
    pub fn refresh_registry(&mut self) -> bool {
        let Some(cached_revision) = self.registry_revision else {
            return false;
        };
        if registry::revision() == cached_revision {
            return false;
        }
        let (current_registry, current_revision) = registry::snapshot_with_revision();
        if current_revision == cached_revision {
            return false;
        }
        self.registry_revision = Some(current_revision);
        let Some(settings) = self.settings.as_ref() else {
            return false;
        };
        self.view = Some(Arc::new(resolve_selected_zones(
            &current_registry,
            settings,
        )));
        true
    }

    /// Clear the view when Quester is not the selected card.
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

    /// The latest complete view, or its explicit failure.
    pub fn view(&self) -> Option<Result<&QuesterStartZones, &str>> {
        self.view.as_deref().map(|view| match view {
            Ok(zones) => Ok(zones),
            Err(reason) => Err(reason.as_str()),
        })
    }

    /// Share the immutable, versioned view with a front-end without copying
    /// its text or zone list.
    pub fn shared_view(&self) -> Option<Arc<Result<QuesterStartZones, String>>> {
        self.view.as_ref().map(Arc::clone)
    }
}

pub(crate) fn resolve_selected_zones(
    registry: &PathRegistry,
    bag: &Map<String, Value>,
) -> Result<QuesterStartZones, String> {
    if bag.contains_key("allow_bank_fetch") {
        return Ok(QuesterStartZones::default());
    }
    let settings = queue_settings(bag)?;
    let allow_unqualified = settings.include_draft_guides;
    let mut queue = Queue::from_registry(registry.clone(), settings)
        .map_err(|error| format!("Quester queue settings are unavailable: {error}"))?;
    let mut view = QuesterStartZones::default();
    if allow_unqualified {
        view.unqualified_warning =
            script::quester::queue::unqualified_warning(&queue.unqualified_guides());
    }

    while let Some(position) = queue.next_candidate() {
        let id = queue
            .id(position)
            .ok_or_else(|| "selected Quester queue row has no guide id".to_owned())?;
        let bytes = queue
            .path_bytes(position)
            .ok_or_else(|| format!("selected Quester guide {id} has no current registry bytes"))?;
        let document: PathDocument = serde_json::from_slice(bytes.as_ref())
            .map_err(|error| format!("selected Quester guide {id} cannot be read: {error}"))?;
        append_document_zones(&mut view, document);
        queue.mark_done(position);
    }

    Ok(view)
}

fn queue_settings(bag: &Map<String, Value>) -> Result<QueueSettings, String> {
    Ok(QueueSettings {
        quests: string_values(bag, "quests")?,
        include_draft_guides: boolean_value(bag, "include_draft_guides")?,
        order_override: string_values(bag, "order_override")?,
        skip: string_values(bag, "skip")?,
        ..QueueSettings::default()
    })
}

fn string_values(bag: &Map<String, Value>, key: &str) -> Result<Vec<String>, String> {
    let Some(value) = bag.get(key) else {
        return Ok(Vec::new());
    };
    let Some(values) = value.as_array() else {
        return Err(format!("Quester setting {key} must be an array of strings"));
    };
    values
        .iter()
        .enumerate()
        .map(|(index, value)| match value.as_str() {
            Some(text) => Ok(text.to_owned()),
            None => Err(string_setting_error(key, index)),
        })
        .collect()
}

/// The refusal for a Quester string setting that is not a string.
fn string_setting_error(key: &str, index: usize) -> String {
    format!("Quester setting {key}[{index}] must be a string")
}

fn boolean_value(bag: &Map<String, Value>, key: &str) -> Result<bool, String> {
    match bag.get(key) {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("Quester setting {key} must be a boolean")),
    }
}

fn append_document_zones(view: &mut QuesterStartZones, document: PathDocument) {
    if let Some(header) = document.quest.as_ref() {
        for (recipe, steps) in &header.acquire {
            let mut zones = Vec::new();
            for step in steps {
                append_step_zones(&mut zones, step);
            }
            if !zones.is_empty() {
                let scope_id = format!("recipe {recipe}");
                view.scopes.push(scope(
                    &document.id.0,
                    &document.display_name,
                    None,
                    &scope_id,
                    zones,
                ));
            }
        }
    }

    for role in document.roles {
        let role_id = role.role.map(|role| role.0.to_string());
        let mut prelude_zones = Vec::new();
        for step in &role.prelude {
            append_step_zones(&mut prelude_zones, step);
        }
        if !prelude_zones.is_empty() {
            view.scopes.push(scope(
                &document.id.0,
                &document.display_name,
                role_id.as_deref(),
                "prelude",
                prelude_zones,
            ));
        }

        if let Some(progress_reader) = role.progress_reader.as_ref() {
            let mut zones = Vec::new();
            append_step_zones(&mut zones, progress_reader);
            if !zones.is_empty() {
                view.scopes.push(scope(
                    &document.id.0,
                    &document.display_name,
                    role_id.as_deref(),
                    "progress reader",
                    zones,
                ));
            }
        }

        for sequence in role.sequences {
            append_sequence_zones(
                view,
                &document.id.0,
                &document.display_name,
                role_id.as_deref(),
                sequence,
            );
        }
    }
}

/// One sequence's crossing zones and step zones as its stage scope.
fn append_sequence_zones(
    view: &mut QuesterStartZones,
    quest_id: &str,
    quest_name: &str,
    role_id: Option<&str>,
    sequence: SequenceDocument,
) {
    let mut zones = sequence
        .cross
        .into_iter()
        .map(|zone| start_zone(zone.id, zone.name, zone.reason, None))
        .collect::<Vec<_>>();
    for step in &sequence.steps {
        append_step_zones(&mut zones, step);
    }
    if !zones.is_empty() {
        view.scopes.push(scope(
            quest_id,
            quest_name,
            role_id,
            sequence.stage.0.as_ref(),
            zones,
        ));
    }
}

fn append_step_zones(zones: &mut Vec<QuesterStartZone>, step: &StepDocument) {
    append_step_args_zones(
        zones,
        step.id.0.as_ref(),
        &step.kind,
        step.comment.as_deref(),
        &step.args,
    );
}

fn append_step_args_zones(
    zones: &mut Vec<QuesterStartZone>,
    step_id: &str,
    kind: &str,
    comment: Option<&str>,
    args: &Value,
) {
    if matches!(kind, "walk" | "combat" | "gather") {
        let reason = comment
            .filter(|comment| !comment.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Required by step {step_id}"));
        if let Some(ids) = args.get("cross").and_then(Value::as_array) {
            for id in ids.iter().filter_map(Value::as_str) {
                zones.push(start_zone(
                    id.to_owned(),
                    id.to_owned(),
                    reason.clone(),
                    Some(step_id.to_owned()),
                ));
            }
        }
    }
    visit_nested_step_zones(zones, args);
}

fn visit_nested_step_zones(zones: &mut Vec<QuesterStartZone>, value: &Value) {
    if let Some(step) = nested_step(value) {
        append_step_args_zones(zones, step.id, step.kind, step.comment, step.args);
        return;
    }
    match value {
        Value::Object(object) => {
            for value in object.values() {
                visit_nested_step_zones(zones, value);
            }
        }
        Value::Array(values) => {
            for value in values {
                visit_nested_step_zones(zones, value);
            }
        }
        _ => {}
    }
}

struct NestedStep<'a> {
    id: &'a str,
    kind: &'a str,
    comment: Option<&'a str>,
    args: &'a Value,
}

fn nested_step(value: &Value) -> Option<NestedStep<'_>> {
    let object = value.as_object()?;
    let id = object.get("id")?.as_str()?;
    let kind = object.get("kind")?.as_str()?;
    object
        .get("version")?
        .as_u64()
        .and_then(|version| u16::try_from(version).ok())?;
    let args = object.get("args")?;
    object.get("skip_if")?.as_object()?;
    object.get("settle")?.as_object()?;
    Some(NestedStep {
        id,
        kind,
        comment: object.get("comment").and_then(Value::as_str),
        args,
    })
}

fn start_zone(
    id: String,
    name: String,
    reason: String,
    step_id: Option<String>,
) -> QuesterStartZone {
    let display_label = match step_id.as_deref() {
        Some(step_id) => format!("{name} [{id}] · step {step_id}"),
        None => format!("{name} [{id}]"),
    };
    QuesterStartZone {
        id,
        step_id,
        name,
        reason,
        display_label,
    }
}

fn scope(
    quest_id: &str,
    quest_name: &str,
    role_id: Option<&str>,
    stage_id: &str,
    zones: Vec<QuesterStartZone>,
) -> QuesterStartZoneScope {
    let role = role_id.map_or_else(String::new, |role| format!(" · role {role}"));
    let context = if stage_id == "prelude"
        || stage_id == "progress reader"
        || stage_id.starts_with("recipe ")
    {
        stage_id.to_owned()
    } else {
        format!("stage {stage_id}")
    };
    let display_label = format!("{quest_name} ({quest_id}) · {context}{role}");
    let mut zones = zones;
    for zone in &mut zones {
        zone.display_label = format!("{display_label} · {}", zone.display_label);
    }
    QuesterStartZoneScope {
        quest_id: quest_id.to_owned(),
        quest_name: quest_name.to_owned(),
        role_id: role_id.map(str::to_owned),
        stage_id: stage_id.to_owned(),
        zones,
        display_label,
    }
}
