//! Scenario header grammar: the declared run shape and its admission.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use super::check::FileCheck;
use crate::{Proof, ScenarioSettings};

const MAX_ROLES: usize = 10;

/// Ordinary runs use only the immutable whole-run deadline until a profile cap is approved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuiescePolicy {
    WholeDeadlineOnly,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FilePreamble {
    Tutorial,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FileRole {
    pub fresh: Option<String>,
    pub mainland: bool,
    pub preamble: Option<FilePreamble>,
}

/// A declared free-running product subject (LD2 §5.1, §10.1).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileSubject {
    /// After `scenario.seal`, the file body keeps running as the product
    /// subject. Its normal actions open subject roots. Watches admitted
    /// before the seal observe it; they never close those roots.
    SealedBody,
}

/// Image requirement of a File scenario (LD2 §9.2).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum VisualProfile {
    /// Images are required evidence. A headless caller is refused before login.
    Required,
    /// A functional twin: a headless caller omits every image and records
    /// that; a headed caller writes them.
    Functional,
}

/// Required origin of the painted navigation path.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum NavPaintSource {
    /// The route the product script's own walk owns, not a runner Traveller.
    Product,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct FileVisual {
    pub profile: VisualProfile,
    #[serde(default)]
    pub nav_paint: Option<NavPaintSource>,
}

#[derive(Debug)]
pub struct FileScenario {
    pub name: String,
    pub case: String,
    pub deadline: Duration,
    pub idle_ticks: u32,
    pub roles: BTreeMap<String, FileRole>,
    pub settings: ScenarioSettings,
    pub terminal_shot: Option<String>,
    pub death_allowed: bool,
    pub confirmed_only: bool,
    pub limits: Vec<String>,
    pub proof: FileCheck,
    pub quiesce: QuiescePolicy,
    pub subject: Option<FileSubject>,
    pub visual: Option<FileVisual>,
    /// Whether this caller writes images. False only for a headless caller
    /// of a functional visual profile, which records each omitted image.
    pub write_images: bool,
}

/// Every header field and its Luau type, for the generated authoring surface.
pub const FILE_HEADER_FIELDS: &[(&str, &str)] = &[
    ("name", "string"),
    ("revision", "number?"),
    ("deadline_s", "number?"),
    ("idle_ticks", "number?"),
    ("cases", "{ string }?"),
    (
        "accounts",
        "{ [string]: { fresh: string?, mainland: boolean?, preamble: \"tutorial\"? } }?",
    ),
    ("headed", "boolean?"),
    (
        "view",
        "{ renderer: boolean?, full_rate: boolean?, capture: boolean?, nav_paint: boolean? }?",
    ),
    (
        "visual",
        "{ profile: \"required\" | \"functional\", nav_paint: \"product\"? }?",
    ),
    ("subject", "\"sealed-body\"?"),
    ("proof", "any"),
    ("terminal_shot", "string?"),
    ("death", "(\"fail\" | \"allowed\")?"),
    ("seeds", "(\"any\" | \"confirmed-only\")?"),
    ("limits", "{ string }?"),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    name: String,
    revision: Option<u16>,
    deadline_s: Option<u64>,
    idle_ticks: Option<u32>,
    cases: Option<Vec<String>>,
    accounts: Option<BTreeMap<String, FileRole>>,
    #[serde(default)]
    headed: bool,
    #[serde(default)]
    view: View,
    visual: Option<FileVisual>,
    subject: Option<FileSubject>,
    proof: Option<Value>,
    terminal_shot: Option<String>,
    #[serde(default)]
    death: Death,
    #[serde(default)]
    seeds: Seeds,
    #[serde(default)]
    limits: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct View {
    renderer: Option<bool>,
    full_rate: Option<bool>,
    capture: Option<bool>,
    nav_paint: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Death {
    #[default]
    Fail,
    Allowed,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Seeds {
    #[default]
    Any,
    ConfirmedOnly,
}

/// The declared header fields, kept apart so the admission helpers below
/// each read only the fields they validate.
struct HeaderFields {
    name: String,
    required: Option<u16>,
    deadline_s: Option<u64>,
    idle_ticks: Option<u32>,
    cases: Option<Vec<String>>,
    accounts: Option<BTreeMap<String, FileRole>>,
    requires_head: bool,
    view: View,
    visual: Option<FileVisual>,
    subject: Option<FileSubject>,
    proof: Option<Value>,
    terminal_shot: Option<String>,
    death: Death,
    seeds: Seeds,
    limits: Vec<String>,
}

pub fn file_scenario(
    header: Value,
    requested_case: Option<&str>,
    revision: u16,
    headed: bool,
) -> Result<FileScenario, String> {
    let header: Header =
        serde_json::from_value(header).map_err(|e| format!("scenario_header: {e}"))?;
    let fields = HeaderFields {
        name: header.name,
        required: header.revision,
        deadline_s: header.deadline_s,
        idle_ticks: header.idle_ticks,
        cases: header.cases,
        accounts: header.accounts,
        requires_head: header.headed,
        view: header.view,
        visual: header.visual,
        subject: header.subject,
        proof: header.proof,
        terminal_shot: header.terminal_shot,
        death: header.death,
        seeds: header.seeds,
        limits: header.limits,
    };
    bounded_text(&fields.name, 64, "name")?;
    validate_identity(&fields, revision, headed)?;
    // An image without a declared visual profile stays headed-only; a
    // functional profile lets a headless twin run and record the omission.
    let write_images = headed;
    validate_images(&fields, write_images)?;
    let (deadline_s, idle_ticks) = validate_durations(fields.deadline_s, fields.idle_ticks)?;
    let case = resolve_case(fields.cases.as_deref(), requested_case)?;
    let roles = validate_roles(fields.accounts)?;
    validate_limits(&fields.limits)?;
    validate_terminal_shot(fields.terminal_shot.as_ref())?;
    let proof = resolve_proof(fields.proof)?;
    let deadline = Duration::from_secs(deadline_s);
    let settings = apply_settings(&fields.view, fields.visual.as_ref(), write_images, deadline);
    Ok(FileScenario {
        name: fields.name,
        case,
        deadline,
        idle_ticks,
        roles,
        settings,
        terminal_shot: fields.terminal_shot,
        death_allowed: matches!(fields.death, Death::Allowed),
        confirmed_only: matches!(fields.seeds, Seeds::ConfirmedOnly),
        limits: fields.limits,
        proof,
        quiesce: QuiescePolicy::WholeDeadlineOnly,
        subject: fields.subject,
        visual: fields.visual,
        write_images,
    })
}

/// Name, required revision and the headed callers of headed-only fields.
fn validate_identity(fields: &HeaderFields, revision: u16, headed: bool) -> Result<(), String> {
    if let Some(required) = fields.required {
        if !matches!(required, 274 | 289 | 377) || required != revision {
            return Err(format!(
                "scenario_header.revision: required {required}, selected {revision}"
            ));
        }
    }
    if fields.requires_head && !headed {
        return Err("scenario_header.headed: a headed caller is required".into());
    }
    if !headed
        && fields
            .visual
            .is_some_and(|visual| visual.profile == VisualProfile::Required)
    {
        return Err(
            "scenario_header.visual: a required visual profile needs a headed caller".into(),
        );
    }
    Ok(())
}

/// Image output needs a headed caller or a functional visual profile; a
/// declared painted path must not be switched off by the view.
fn validate_images(fields: &HeaderFields, write_images: bool) -> Result<(), String> {
    if !write_images
        && (fields.terminal_shot.is_some() || fields.view.capture == Some(true))
        && !fields
            .visual
            .is_some_and(|visual| visual.profile == VisualProfile::Functional)
    {
        return Err(
            "scenario_header: this image output needs a headed caller or visual.profile = \"functional\""
                .into(),
        );
    }
    if fields
        .visual
        .is_some_and(|visual| visual.nav_paint.is_some())
        && fields.view.nav_paint == Some(false)
    {
        return Err("scenario_header.visual.nav_paint: view.nav_paint must not be false".into());
    }
    Ok(())
}

fn validate_durations(
    deadline_s: Option<u64>,
    idle_ticks: Option<u32>,
) -> Result<(u64, u32), String> {
    let deadline_s = deadline_s.unwrap_or(180);
    let idle_ticks = idle_ticks.unwrap_or(100);
    if !(1..=7200).contains(&deadline_s) || !(1..=12000).contains(&idle_ticks) {
        return Err("scenario_header: deadline_s must be 1–7200 and idle_ticks 1–12000".into());
    }
    Ok((deadline_s, idle_ticks))
}

/// The declared cases, de-duplicated, and the one this run plays.
fn resolve_case(cases: Option<&[String]>, requested_case: Option<&str>) -> Result<String, String> {
    let cases: Vec<String> = cases
        .map(<[String]>::to_vec)
        .unwrap_or_else(|| vec!["default".into()]);
    let mut seen = BTreeSet::new();
    for case in &cases {
        bounded_text(case, 160, "case")?;
        if !seen.insert(case.as_str()) {
            return Err(format!("scenario_header.cases: duplicate {case:?}"));
        }
    }
    let case = requested_case
        .or_else(|| cases.first().map(String::as_str))
        .ok_or("scenario_header.cases: empty list")?;
    if !seen.contains(case) {
        return Err(format!("scenario_header.cases: unknown case {case:?}"));
    }
    Ok(case.into())
}

fn validate_roles(
    accounts: Option<BTreeMap<String, FileRole>>,
) -> Result<BTreeMap<String, FileRole>, String> {
    let roles = accounts.unwrap_or_else(|| BTreeMap::from([("main".into(), FileRole::default())]));
    if !(1..=MAX_ROLES).contains(&roles.len()) {
        return Err("scenario_header.accounts: expected 1–10 roles".into());
    }
    for (role, options) in &roles {
        bounded_text(role, 160, "role")?;
        if let Some(fresh) = &options.fresh {
            if !(1..=4).contains(&fresh.len())
                || !fresh.bytes().all(|byte| byte.is_ascii_alphanumeric())
            {
                return Err(
                    "scenario_header.accounts.fresh: expected 1–4 ASCII letters or digits".into(),
                );
            }
        }
    }
    Ok(roles)
}

fn validate_limits(limits: &[String]) -> Result<(), String> {
    for limit in limits {
        bounded_text(limit, 160, "limit")?;
    }
    Ok(())
}

fn validate_terminal_shot(terminal_shot: Option<&String>) -> Result<(), String> {
    if let Some(label) = terminal_shot {
        capture_label(label).map_err(|error| format!("scenario_header.terminal_shot: {error}"))?;
    }
    Ok(())
}

fn resolve_proof(proof: Option<Value>) -> Result<FileCheck, String> {
    let proof = proof.map_or(
        Ok(FileCheck::Native(Proof::IngameScene2)),
        FileCheck::from_literal,
    )?;
    if !proof.terminal() {
        return Err("scenario_header.proof: expected a snapshot predicate".into());
    }
    Ok(proof)
}

fn apply_settings(
    view: &View,
    visual: Option<&FileVisual>,
    write_images: bool,
    deadline: Duration,
) -> ScenarioSettings {
    let mut settings = ScenarioSettings {
        deadline,
        ..ScenarioSettings::default()
    };
    if let Some(value) = view.renderer {
        settings.renderer = value;
    }
    if let Some(value) = view.capture {
        settings.capture = value && write_images;
    }
    if let Some(value) = view.full_rate {
        settings.full_rate = value;
    }
    if let Some(value) = view.nav_paint {
        settings.nav.show_nav_path = value;
    }
    if visual.is_some_and(|visual| visual.nav_paint.is_some()) {
        settings.nav.show_nav_path = true;
    }
    settings
}

/// A capture label names an image file: 1–96 ASCII letters, digits,
/// hyphens or underscores.
pub fn capture_label(label: &str) -> Result<(), String> {
    if label.is_empty()
        || label.len() > 96
        || !label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
    {
        return Err(
            "capture label must contain only letters, digits, hyphens or underscores".into(),
        );
    }
    Ok(())
}

fn bounded_text(text: &str, bound: usize, field: &str) -> Result<(), String> {
    if text.is_empty() || text.len() > bound || text.chars().any(char::is_control) {
        return Err(format!(
            "scenario_header.{field}: expected 1–{bound} bytes of printable text"
        ));
    }
    Ok(())
}
