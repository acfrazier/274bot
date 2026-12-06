//! Index-ordered per-account quest queue and its compact status projection.
use super::pair::{AccountKey, Gang};
use super::registry::{PathBytes, PathRegistry, PathSource};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseIndex {
    pub schema: u16,
    pub paths: Vec<ReleasePath>,
}

/// Publication status for an indexed Path.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ReleasePathStatus {
    Draft,
    Qualified,
}

/// Label for a guide in a picker when live testing has not qualified it.
pub const UNQUALIFIED_PATH_REASON: &str = "Path has not been qualified by live testing.";
/// Label of the per-bot setting that lets unqualified guides run. Both
/// front ends show this text, and the Start refusal names it.
pub const ALLOW_UNQUALIFIED_LABEL: &str = "Allow unqualified guides";

/// The most guide ids a message names before it counts the rest.
const GUIDES_LISTED: usize = 8;

fn guide_list(ids: &[&str]) -> String {
    let mut text = ids
        .iter()
        .take(GUIDES_LISTED)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    if ids.len() > GUIDES_LISTED {
        text.push_str(&format!(" and {} more", ids.len() - GUIDES_LISTED));
    }
    text
}

/// Whether policy lets an unqualified guide start: the user turned on
/// "Allow unqualified guides", or this is a test build.
pub(crate) fn policy_admits_unqualified(allow_unqualified_setting: bool) -> bool {
    cfg!(feature = "test-hooks") || allow_unqualified_setting
}

/// The one warning a run shows when it includes unqualified guides. `None`
/// when `ids` is empty.
pub fn unqualified_warning(ids: &[&str]) -> Option<String> {
    (!ids.is_empty()).then(|| {
        format!(
            "Warning: these guides are unqualified. Live testing has not shown that they work: {}.",
            guide_list(ids)
        )
    })
}

/// One release roster row. A released row names its Path `file`. An
/// unavailable row names the quest and an end-user reason instead; it is never
/// compiled or started, and may keep a `file` so the authored Path stays
/// validated until the server can run it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleasePath {
    pub id: String,
    #[serde(default)]
    pub file: Option<String>,
    /// Display name of an unavailable row; released rows take it from the Path.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub unavailable: Option<String>,
    /// Release selection admits drafts only with the opt-in; test-hooks also admit them.
    #[serde(default)]
    pub status: Option<ReleasePathStatus>,
}

#[derive(Debug, Clone, Default)]
pub struct QueueSettings {
    /// Empty selects every available qualified row, plus drafts when allowed.
    pub quests: Vec<String>,
    /// Saved per-bot opt-in for unqualified guides, including empty-list selection.
    pub include_draft_guides: bool,
    /// Explicit priority rows; remaining picked rows retain release-index order.
    pub order_override: Vec<String>,
    pub skip: Vec<String>,
    pub partner_account: Option<AccountKey>,
    pub gang: Option<Gang>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum QueueStatus {
    Done,
    Running,
    Ready,
    Parked,
    Blocked,
    Unknown,
}

impl QueueStatus {
    pub const fn letter(self) -> char {
        match self {
            Self::Done => 'D',
            Self::Running => 'R',
            Self::Ready => 'Y',
            Self::Parked => 'P',
            Self::Blocked => 'B',
            Self::Unknown => '?',
        }
    }
}

/// Where a run stopped when it parked, kept after the executor is dropped so
/// the queue-level Blocked status can still name the stage and step.
#[derive(Debug)]
pub struct ParkedRun {
    pub quest: Arc<str>,
    pub stage: Option<Arc<str>>,
    pub step: Arc<str>,
    pub failure: Arc<str>,
}

#[derive(Debug, Clone)]
pub struct QueueRow {
    /// Original release-index ordinal, independent of vector position.
    pub index: u8,
    pub picked: bool,
    pub skipped: bool,
    pub status: QueueStatus,
    /// The last parked run, set only while `status` is `Parked`. Every string
    /// is shared with the compiled Path or the failure, so a park allocates
    /// one `ParkedRun` and nothing else.
    pub parked: Option<Arc<ParkedRun>>,
}

#[derive(Debug, Clone)]
pub struct Queue {
    index: PathRegistry,
    rows: Vec<QueueRow>,
    /// Positions in `rows`, with the operator override ahead of index-order tail.
    order: Vec<u8>,
    reasons: Vec<Option<Arc<str>>>,
    pub partner_account: Option<AccountKey>,
    pub gang: Option<Gang>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueConfigErrorKind {
    InvalidSetting,
    UnqualifiedPath,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueConfigError {
    pub kind: QueueConfigErrorKind,
    pub field: &'static str,
    pub message: Arc<str>,
}

impl QueueConfigError {
    fn new(field: &'static str, message: impl Into<Arc<str>>) -> Self {
        Self {
            kind: QueueConfigErrorKind::InvalidSetting,
            field,
            message: message.into(),
        }
    }

    fn unqualified_path(field: &'static str, ids: &[&str]) -> Self {
        Self {
            kind: QueueConfigErrorKind::UnqualifiedPath,
            field,
            message: Arc::from(format!(
                "Guides not qualified by live testing: {}. They run only when you turn on \"{ALLOW_UNQUALIFIED_LABEL}\" in the Quester settings.",
                guide_list(ids)
            )),
        }
    }
}

impl std::fmt::Display for QueueConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for QueueConfigError {}

impl Queue {
    pub fn from_registry(
        source: PathRegistry,
        settings: QueueSettings,
    ) -> Result<Self, QueueConfigError> {
        let allow_unqualified = policy_admits_unqualified(settings.include_draft_guides);
        Self::from_registry_with_policy(source, settings, allow_unqualified)
    }

    /// Ids of the guides this queue will run that live testing has not
    /// qualified, in queue order. Under release policy there are none
    /// unless the user turned on "Allow unqualified guides".
    pub fn unqualified_guides(&self) -> Vec<&str> {
        self.order
            .iter()
            .filter_map(|&position| {
                let row = &self.rows[usize::from(position)];
                let path = self.index.paths.get(usize::from(row.index))?;
                (row.picked
                    && !row.skipped
                    && path.unavailable.is_none()
                    && path.status != Some(ReleasePathStatus::Qualified))
                .then_some(path.id.as_str())
            })
            .collect()
    }

    fn from_registry_with_policy(
        source: PathRegistry,
        settings: QueueSettings,
        allow_unqualified: bool,
    ) -> Result<Self, QueueConfigError> {
        let index = source.index();
        validate_index(index)?;
        let positions = index
            .paths
            .iter()
            .enumerate()
            .map(|(position, path)| (path.id.as_str(), position))
            .collect::<std::collections::HashMap<_, _>>();
        let ids = SettingIds {
            picked: unique_setting_ids("quests", &settings.quests, &positions)?,
            skipped: unique_setting_ids("skip", &settings.skip, &positions)?,
            order: unique_setting_ids("order_override", &settings.order_override, &positions)?,
            pick_all: settings.quests.is_empty(),
        };
        refuse_unpicked_overrides(&settings.order_override, &ids)?;
        if !allow_unqualified {
            refuse_unqualified_settings(index, &settings, &positions)?;
        }
        let (rows, reasons) = build_rows(index, &settings, &ids, allow_unqualified)?;
        refuse_when_nothing_runnable(index, &rows, ids.pick_all)?;
        let order = build_order(&settings, &positions, &rows)?;

        Ok(Self {
            index: source,
            rows,
            order,
            reasons,
            partner_account: settings.partner_account,
            gang: settings.gang,
        })
    }

    /// Vector position (not the release-index ordinal) of the next row to
    /// evaluate or run. Unknown rows are candidates because activation compiles
    /// the Path lazily before its eligibility can be evaluated.
    pub fn next_candidate(&self) -> Option<usize> {
        self.order
            .iter()
            .map(|&position| usize::from(position))
            .find(|&position| {
                matches!(
                    self.rows[position].status,
                    QueueStatus::Unknown | QueueStatus::Ready
                )
            })
    }

    pub fn rows(&self) -> &[QueueRow] {
        &self.rows
    }

    pub fn id(&self, position: usize) -> Option<&str> {
        let row = self.rows.get(position)?;
        self.index
            .paths
            .get(usize::from(row.index))
            .map(|path| path.id.as_str())
    }

    pub fn file(&self, position: usize) -> Option<&str> {
        let row = self.rows.get(position)?;
        self.index
            .paths
            .get(usize::from(row.index))
            .and_then(|path| path.file.as_deref())
    }

    pub fn path_bytes(&self, position: usize) -> Option<PathBytes> {
        self.index.bytes(self.id(position)?)
    }

    pub fn path_source(&self, position: usize) -> PathSource {
        self.id(position)
            .map_or(PathSource::Bundled, |id| self.index.path_source(id))
    }

    pub fn path_is_draft(&self, position: usize) -> bool {
        self.rows
            .get(position)
            .and_then(|row| self.index.paths.get(usize::from(row.index)))
            .is_some_and(|path| path.status == Some(ReleasePathStatus::Draft))
    }

    pub fn path_report(&self) -> Option<&Arc<str>> {
        self.index.report()
    }

    pub fn status(&self, position: usize) -> Option<QueueStatus> {
        self.rows.get(position).map(|row| row.status)
    }

    pub fn reason(&self, position: usize) -> Option<&str> {
        let row = self.rows.get(position)?;
        self.reasons.get(position).and_then(Option::as_deref).or({
            if row.skipped {
                Some("skipped by settings")
            } else if !row.picked {
                Some("not selected")
            } else {
                None
            }
        })
    }

    pub fn mark_ready(&mut self, position: usize) {
        self.set_state(position, QueueStatus::Ready, None);
    }

    pub fn mark_running(&mut self, position: usize) {
        self.set_state(position, QueueStatus::Running, None);
    }

    pub fn mark_done(&mut self, position: usize) {
        self.set_state(position, QueueStatus::Done, None);
    }

    pub fn mark_blocked(&mut self, position: usize, reason: Arc<str>) {
        self.set_state(position, QueueStatus::Blocked, Some(reason));
    }

    pub fn mark_parked(&mut self, position: usize, run: ParkedRun) {
        let reason = Arc::clone(&run.failure);
        self.set_state(position, QueueStatus::Parked, Some(reason));
        if let Some(row) = self.rows.get_mut(position) {
            row.parked = Some(Arc::new(run));
        }
    }

    /// The last parked run on `position`, for the queue-level Blocked status.
    pub fn parked(&self, position: usize) -> Option<&ParkedRun> {
        self.rows
            .get(position)
            .and_then(|row| row.parked.as_deref())
    }

    /// A changed quest/status/equipment observation may make an earlier
    /// eligibility blocker pass. Preserve its row but require a fresh check.
    /// Rows the release index marks unavailable stay blocked.
    pub fn refresh_blocked(&mut self) {
        for (position, row) in self.rows.iter_mut().enumerate() {
            if row.picked
                && !row.skipped
                && row.status == QueueStatus::Blocked
                && self.index.paths[usize::from(row.index)]
                    .unavailable
                    .is_none()
            {
                row.status = QueueStatus::Unknown;
                self.reasons[position] = None;
            }
        }
    }

    pub fn all_done(&self) -> bool {
        self.rows
            .iter()
            .filter(|row| row.picked && !row.skipped)
            .all(|row| row.status == QueueStatus::Done)
    }

    pub fn any_blocked(&self) -> bool {
        self.rows
            .iter()
            .any(|row| row.picked && !row.skipped && row.status == QueueStatus::Blocked)
    }

    pub fn status_text(&self) -> String {
        self.rows.iter().map(|row| row.status.letter()).collect()
    }

    fn set_state(&mut self, position: usize, status: QueueStatus, reason: Option<Arc<str>>) {
        if let (Some(row), Some(reason_slot)) =
            (self.rows.get_mut(position), self.reasons.get_mut(position))
        {
            row.status = status;
            if status != QueueStatus::Parked {
                row.parked = None;
            }
            *reason_slot = reason;
        }
    }
}

pub(super) fn validate_index(index: &ReleaseIndex) -> Result<(), QueueConfigError> {
    if index.schema != 1 {
        return Err(QueueConfigError::new(
            "",
            format!("unsupported release index schema {}", index.schema),
        ));
    }
    if index.paths.is_empty() {
        return Err(QueueConfigError::new("", "release index contains no paths"));
    }
    if index.paths.len() > usize::from(u8::MAX) + 1 {
        return Err(QueueConfigError::new(
            "",
            "release index contains more than 256 paths",
        ));
    }
    let mut ids = std::collections::HashSet::with_capacity(index.paths.len());
    let mut files = std::collections::HashSet::with_capacity(index.paths.len());
    for path in &index.paths {
        validate_path_row(path)?;
        if !ids.insert(path.id.as_str()) {
            return Err(QueueConfigError::new(
                "",
                format!("duplicate release path id {:?}", path.id),
            ));
        }
        if let Some(file) = path.file.as_deref() {
            if !files.insert(file) {
                return Err(QueueConfigError::new(
                    "",
                    format!("duplicate release path file {file:?}"),
                ));
            }
        }
    }
    Ok(())
}

fn validate_path_row(path: &ReleasePath) -> Result<(), QueueConfigError> {
    let shape_ok = match (&path.unavailable, &path.name) {
        (None, None) => path.file.is_some(),
        (Some(reason), Some(name)) => !reason.is_empty() && !name.is_empty(),
        _ => false,
    };
    if path.id.is_empty() || path.file.as_deref() == Some("") || !shape_ok {
        return Err(QueueConfigError::new(
            "",
            format!(
                "release index row {:?} needs a file, or a name and an unavailable reason",
                path.id
            ),
        ));
    }
    Ok(())
}

/// The operator's id lists, each checked against the release index.
struct SettingIds<'a> {
    picked: std::collections::HashSet<&'a str>,
    skipped: std::collections::HashSet<&'a str>,
    order: std::collections::HashSet<&'a str>,
    pick_all: bool,
}

fn refuse_unpicked_overrides(
    order_override: &[String],
    ids: &SettingIds<'_>,
) -> Result<(), QueueConfigError> {
    for id in order_override {
        if !ids.pick_all && !ids.picked.contains(id.as_str()) {
            return Err(QueueConfigError::new(
                "order_override",
                format!("quest {id:?} is not in the selected quests"),
            ));
        }
    }
    Ok(())
}

fn refuse_unqualified_settings(
    index: &ReleaseIndex,
    settings: &QueueSettings,
    positions: &std::collections::HashMap<&str, usize>,
) -> Result<(), QueueConfigError> {
    let mut field = None;
    let mut refused: Vec<&str> = Vec::new();
    for (name, ids) in [
        ("quests", settings.quests.as_slice()),
        ("order_override", settings.order_override.as_slice()),
    ] {
        for id in ids {
            let path = &index.paths[positions[id.as_str()]];
            if path.unavailable.is_none() && path.status != Some(ReleasePathStatus::Qualified) {
                field.get_or_insert(name);
                if !refused.contains(&id.as_str()) {
                    refused.push(id);
                }
            }
        }
    }
    if let Some(field) = field {
        return Err(QueueConfigError::unqualified_path(field, &refused));
    }
    Ok(())
}

fn queue_row(
    ordinal: usize,
    path: &ReleasePath,
    settings: &QueueSettings,
    ids: &SettingIds<'_>,
    allow_unqualified: bool,
) -> Result<QueueRow, QueueConfigError> {
    let explicit = ids.picked.contains(path.id.as_str());
    let skipped = ids.skipped.contains(path.id.as_str());
    let qualified = path.status == Some(ReleasePathStatus::Qualified);
    let admit_unqualified = allow_unqualified
        && (settings.include_draft_guides || ids.order.contains(path.id.as_str()));
    let picked = explicit
        || (ids.pick_all && path.unavailable.is_none() && (qualified || admit_unqualified));
    let status = if path.unavailable.is_some() {
        QueueStatus::Blocked
    } else if !picked || skipped {
        QueueStatus::Parked
    } else {
        QueueStatus::Unknown
    };
    Ok(QueueRow {
        index: u8::try_from(ordinal)
            .map_err(|_| QueueConfigError::new("", "release index contains more than 256 paths"))?,
        picked,
        skipped,
        status,
        parked: None,
    })
}

/// The built queue rows, each with its unavailable reason when it has one.
type BuiltRows = (Vec<QueueRow>, Vec<Option<Arc<str>>>);

fn build_rows(
    index: &ReleaseIndex,
    settings: &QueueSettings,
    ids: &SettingIds<'_>,
    allow_unqualified: bool,
) -> Result<BuiltRows, QueueConfigError> {
    let mut rows = Vec::with_capacity(index.paths.len());
    let mut reasons = Vec::with_capacity(index.paths.len());
    for (ordinal, path) in index.paths.iter().enumerate() {
        rows.push(queue_row(ordinal, path, settings, ids, allow_unqualified)?);
        reasons.push(path.unavailable.as_deref().map(Arc::from));
    }
    Ok((rows, reasons))
}

fn refuse_when_nothing_runnable(
    index: &ReleaseIndex,
    rows: &[QueueRow],
    pick_all: bool,
) -> Result<(), QueueConfigError> {
    if pick_all
        || !rows
            .iter()
            .all(|row| !row.picked || row.skipped || row.status == QueueStatus::Blocked)
    {
        return Ok(());
    }
    let refused = index
        .paths
        .iter()
        .zip(rows)
        .filter(|(_, row)| row.picked && !row.skipped)
        .filter_map(|(path, _)| {
            Some(format!(
                "{}: {}",
                path.name.as_deref().unwrap_or(&path.id),
                path.unavailable.as_deref()?
            ))
        })
        .collect::<Vec<_>>();
    if !refused.is_empty() {
        return Err(QueueConfigError::new("quests", refused.join("; ")));
    }
    Ok(())
}

fn build_order(
    settings: &QueueSettings,
    positions: &std::collections::HashMap<&str, usize>,
    rows: &[QueueRow],
) -> Result<Vec<u8>, QueueConfigError> {
    let mut order = Vec::with_capacity(rows.len());
    for id in &settings.order_override {
        if let Some(&position) = positions.get(id.as_str()) {
            order.push(u8::try_from(position).map_err(|_| {
                QueueConfigError::new("", "release index contains more than 256 paths")
            })?);
        }
    }
    for row in rows {
        if row.picked && !row.skipped && !order.contains(&row.index) {
            order.push(row.index);
        }
    }
    Ok(order)
}

fn unique_setting_ids<'a>(
    field: &'static str,
    ids: &'a [String],
    positions: &std::collections::HashMap<&str, usize>,
) -> Result<std::collections::HashSet<&'a str>, QueueConfigError> {
    let mut unique = std::collections::HashSet::with_capacity(ids.len());
    for id in ids {
        if !positions.contains_key(id.as_str()) {
            return Err(QueueConfigError::new(
                field,
                format!("unknown quest id {id:?}"),
            ));
        }
        if !unique.insert(id.as_str()) {
            return Err(QueueConfigError::new(
                field,
                format!("duplicate quest id {id:?}"),
            ));
        }
    }
    Ok(unique)
}
