//! Authored prerequisite-step facts for the navigation runner.
//!
//! The catalog contains authored semantic rows. A row proves a gate only when
//! every value established by the row lies inside that gate's stage window.

use crate::selected::{FactKey, InclusiveRange, QuestGate, StageWindow, Truth};
use crate::WorldTile;
use serde::{Deserialize, Serialize};
mod cache;
mod wire;

pub(crate) use cache::{cached, prepare};

use std::fmt;
use std::sync::Arc;

/// API-owned transport identity, deliberately independent of nav policy types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossingKind {
    Door,
    Ladder,
    Stairs,
    Boat,
    Teleport,
    AgilityShortcut,
    Glider,
    SpiritTree,
    Npc,
    EssenceExit,
}

/// Stable identity of one directed content crossing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrossingId {
    pub loc_id: i32,
    pub option: u8,
    /// Loc interaction anchor, not the tile on which the player stands.
    pub at: WorldTile,
    /// Exact content-proven interaction stand for this direction.
    pub takeoff: WorldTile,
    pub to: WorldTile,
    pub kind: CrossingKind,
}

/// A gate diagnosis in route order, including the exact edge that refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionableGate {
    pub gate: QuestGate,
    pub truth: Truth,
    pub leg: u16,
    pub crossing: CrossingId,
}

/// Content citation serialized as the authored `file:first-last` string.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PrereqSource(pub Arc<str>);

impl fmt::Display for PrereqSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrereqCrossing {
    pub crossing: CrossingId,
    pub pass: PassEvidence,
    pub delay: CrossingDelay,
    pub source: PrereqSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PassEvidence {
    pub message: Arc<str>,
    pub landing: WorldTile,
    pub proves: InclusiveRange,
    pub source: PrereqSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrossingDelay {
    pub ticks: u16,
    #[serde(default)]
    pub source: Option<PrereqSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AfterRule {
    pub proves: InclusiveRange,
    pub after: InclusiveRange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewedWrite {
    pub write: PrereqSource,
    pub sets: i32,
    pub guard: PrereqSource,
    pub guard_text: Arc<str>,
    pub called_from: Arc<str>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    pub refuse: Arc<[RefusalPage]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefusalPage {
    pub page: Arc<str>,
    pub then: RefusalThen,
    pub proves: InclusiveRange,
    pub source: PrereqSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalThen {
    Talk,
    Precondition(QuestGate),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrereqTarget {
    pub npc: i32,
    pub op: u8,
    pub anchor: WorldTile,
    pub leash: u16,
    pub source: PrereqSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PrereqPrecondition {
    Gate {
        gate: QuestGate,
        source: PrereqSource,
    },
    OwnedAnywhere {
        item: FactKey,
        otherwise: OwnedElse,
        source: PrereqSource,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnedElse {
    Reclaim,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchOutcome {
    Advice,
    Start,
    Reclaimed,
    Satisfied,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchExit {
    Close,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OpenerRequirement {
    FreeSlots { count: u8, otherwise: BranchExit },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TalkBranch {
    pub opener: Arc<str>,
    pub outcome: BranchOutcome,
    #[serde(default)]
    pub effect_page: Option<Arc<str>>,
    #[serde(default)]
    pub terminal: Option<Arc<str>>,
    pub proves: InclusiveRange,
    pub source: PrereqSource,
    #[serde(default)]
    pub requires_at_opener: Option<OpenerRequirement>,
    #[serde(default)]
    pub exit: Option<BranchExit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepeatAfter {
    #[serde(default)]
    pub reclaimed: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Talk {
    pub strict: bool,
    pub prefer: Arc<[Arc<str>]>,
    pub line_rules: Arc<[LineRule]>,
    pub branches: Arc<[TalkBranch]>,
    #[serde(default)]
    pub repeat_after: Option<RepeatAfter>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LineRule {
    pub page: Arc<str>,
    pub choice: Arc<str>,
    pub source: PrereqSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepMemory {
    Durable,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentSwitch {
    PrereqDialogue,
    QuestStart,
}

/// One authored (gate, step) row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrereqStep {
    pub id: Arc<str>,
    pub crossings: Arc<[PrereqCrossing]>,
    pub establishes: StageWindow,
    pub after: Arc<[AfterRule]>,
    pub reviewed_writes: Arc<[ReviewedWrite]>,
    pub probe: Probe,
    pub target: PrereqTarget,
    pub preconditions: Arc<[PrereqPrecondition]>,
    pub talk: Talk,
    pub memory: StepMemory,
    pub consent: ConsentSwitch,
}

impl PrereqStep {
    /// Return the unique matching entry and its stable index within this row.
    pub fn crossing(&self, crossing: &CrossingId) -> Option<(u8, &PrereqCrossing)> {
        let mut matches = self
            .crossings
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.crossing == *crossing);
        let (index, entry) = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        u8::try_from(index).ok().map(|index| (index, entry))
    }

    /// Content identity source for runner diagnostics is the matched crossing's citation.
    pub fn source(&self, crossing: &CrossingId) -> Option<&PrereqSource> {
        self.crossing(crossing).map(|(_, entry)| &entry.source)
    }
    /// Authored range that holds after a page establishes `possible`.
    pub fn after_for(&self, possible: InclusiveRange) -> Option<InclusiveRange> {
        let mut matches = self.after.iter().filter(|rule| rule.proves == possible);
        let after = matches.next()?.after;
        matches.next().is_none().then_some(after)
    }
}

/// A source-pinned journal page that establishes one account signal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrereqJournal {
    pub id: Arc<str>,
    /// Canonical quest whose page the native journal owner reads.
    pub quest: FactKey,
    pub establishes: StageWindow,
    pub after: Arc<[AfterRule]>,
    pub reviewed_writes: Arc<[ReviewedWrite]>,
    pub rules: Arc<[JournalRule]>,
    pub source: PrereqSource,
}

/// Every normalized `all` substring must occur in the same acquired journal
/// page, and no `none` substring may occur in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JournalRule {
    pub all: Arc<[Arc<str>]>,
    /// Text a page of this rule's stages never shows. It separates a stage
    /// whose lines later stages restate word for word from those later stages.
    #[serde(default)]
    pub none: Arc<[Arc<str>]>,
    pub proves: InclusiveRange,
    pub source: PrereqSource,
}

impl JournalRule {
    /// Whether the normalized journal `page` satisfies this rule.
    pub fn matches(&self, page: &str) -> bool {
        self.all.iter().all(|needle| page.contains(needle.as_ref()))
            && !self
                .none
                .iter()
                .any(|needle| page.contains(needle.as_ref()))
    }
}
/// A prerequisite table violates a structural catalog invariant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PrereqCatalogError {
    /// Row ordinals cannot represent this many rows.
    #[error("too many prerequisite rows")]
    TooManyRows,
    /// A row has no identity or has an unsupported crossing count.
    #[error("invalid prerequisite row identity or crossing count")]
    InvalidRowIdentity,
    /// Two entries in one row identify the same directed crossing.
    #[error("duplicate crossing identity in prerequisite row")]
    DuplicateCrossing,
    /// A crossing's proved range has reversed bounds.
    #[error("invalid prerequisite crossing facts")]
    InvalidCrossingFacts,
    /// An establishment or preservation range has reversed bounds.
    #[error("invalid prerequisite stage range")]
    InvalidStageRange,
    /// A journal row lacks a nonempty rule or an exact preservation rule.
    #[error("invalid prerequisite journal facts")]
    InvalidJournalFacts,
}

/// Immutable, verified table indexed by content row ordinal.
#[derive(Debug, Clone)]
pub struct PrereqCatalog {
    entries: Arc<PrereqEntries>,
}

#[derive(Debug)]
struct PrereqEntries {
    rows: Box<[PrereqStep]>,
    journals: Box<[PrereqJournal]>,
    establishable_windows: Arc<[StageWindow]>,
}

impl PrereqCatalog {
    /// Validate the row identities, directed crossings, and stage ranges.
    pub fn from_rows(rows: Vec<PrereqStep>) -> Result<Self, PrereqCatalogError> {
        Self::from_entries(rows, Vec::new())
    }

    /// Validate dialogue and journal evidence in one ordinal space.
    pub fn from_entries(
        rows: Vec<PrereqStep>,
        journals: Vec<PrereqJournal>,
    ) -> Result<Self, PrereqCatalogError> {
        if rows.len().saturating_add(journals.len()) > usize::from(u16::MAX) {
            return Err(PrereqCatalogError::TooManyRows);
        }
        for row in &rows {
            check_row(row)?;
        }
        for journal in &journals {
            check_journal(journal)?;
        }
        let establishable_windows = establishable_windows(&rows, &journals);
        Ok(Self {
            entries: Arc::new(PrereqEntries {
                rows: rows.into_boxed_slice(),
                journals: journals.into_boxed_slice(),
                establishable_windows,
            }),
        })
    }

    /// Match both the established window and the exact directed crossing.
    pub fn for_gate(&self, gate: &QuestGate, crossing: &CrossingId) -> Option<(u16, &PrereqStep)> {
        self.entries
            .rows
            .iter()
            .enumerate()
            .find_map(|(index, row)| {
                if proves(&row.establishes, gate) && row.crossing(crossing).is_some() {
                    Some((
                        u16::try_from(index).expect("catalog row count was checked"),
                        row,
                    ))
                } else {
                    None
                }
            })
    }

    /// Find a page that can establish this signal without a world interaction.
    pub fn for_journal(&self, gate: &QuestGate) -> Option<(u16, &PrereqJournal)> {
        let ordinal = |index: usize| {
            u16::try_from(self.entries.rows.len() + index).expect("catalog row count was checked")
        };
        let (QuestGate::Window(required) | QuestGate::WindowOrComplete(required)) = gate else {
            return None;
        };
        let strict = self
            .entries
            .journals
            .iter()
            .enumerate()
            .find(|(_, journal)| proves(&journal.establishes, gate));
        let mut found = strict;
        if found.is_none() {
            found = self
                .entries
                .journals
                .iter()
                .enumerate()
                .find(|(_, journal)| window_rule_matches(journal, required));
        }
        let (index, journal) = found?;
        Some((ordinal(index), journal))
    }

    /// Iterate rows with their stable ordinal for refusal and page facts.
    pub fn iter(&self) -> impl Iterator<Item = (u16, &PrereqStep)> {
        self.entries.rows.iter().enumerate().map(|(index, row)| {
            (
                u16::try_from(index).expect("catalog row count was checked"),
                row,
            )
        })
    }

    pub fn len(&self) -> usize {
        self.entries.rows.len() + self.entries.journals.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.rows.is_empty() && self.entries.journals.is_empty()
    }

    /// Allocation-free clone of the precomputed establishment set.
    pub fn establishable_windows(&self) -> Arc<[StageWindow]> {
        Arc::clone(&self.entries.establishable_windows)
    }

    pub fn reference(&self, row: u16, entry: u8) -> Option<(&PrereqStep, &PrereqCrossing)> {
        let step = self.entries.rows.get(usize::from(row))?;
        let crossing = step.crossings.get(usize::from(entry))?;
        Some((step, crossing))
    }

    /// Look up a journal entry by its canonical `id`.
    pub fn journal_by_id(&self, id: &str) -> Option<&PrereqJournal> {
        self.entries
            .journals
            .iter()
            .find(|journal| journal.id.as_ref() == id)
    }
}

/// Canonical authored journal entry id for Legends' Guild main-door stage access.
pub const LEGENDS_GUILD_ACCESS_JOURNAL_ID: &str = "legends:guild-access";

/// Look up the Quest List display name and stage window of
/// [`LEGENDS_GUILD_ACCESS_JOURNAL_ID`] from `catalog` and `identity`.
pub fn legends_guild_access_gate<'a>(
    catalog: &'a PrereqCatalog,
    identity: &'a crate::game_data::QuestIdentityFacts,
) -> Option<(&'a str, &'a StageWindow)> {
    let journal = catalog.journal_by_id(LEGENDS_GUILD_ACCESS_JOURNAL_ID)?;
    let row = identity
        .rows
        .iter()
        .find(|row| row.id == journal.establishes.quest.0.as_ref())?;
    Some((row.display.as_str(), &journal.establishes))
}

fn valid_range(range: &InclusiveRange) -> bool {
    !matches!((range.min, range.max), (Some(min), Some(max)) if min > max)
}

/// True only when every stage established by the row satisfies this gate.
pub fn proves(established: &StageWindow, gate: &QuestGate) -> bool {
    let (QuestGate::Window(required) | QuestGate::WindowOrComplete(required)) = gate else {
        return false;
    };
    established.quest == required.quest
        && established.signal == required.signal
        && required.values.test(&established.values) == Truth::True
}

/// Validate one dialogue row: its identity, directed crossings, and stage
/// ranges.
fn check_row(row: &PrereqStep) -> Result<(), PrereqCatalogError> {
    if row.id.is_empty()
        || row.crossings.is_empty()
        || row.crossings.len() > usize::from(u8::MAX) + 1
    {
        return Err(PrereqCatalogError::InvalidRowIdentity);
    }
    for (index, entry) in row.crossings.iter().enumerate() {
        if row.crossings[..index]
            .iter()
            .any(|previous| previous.crossing == entry.crossing)
        {
            return Err(PrereqCatalogError::DuplicateCrossing);
        }
        if !valid_range(&entry.pass.proves) {
            return Err(PrereqCatalogError::InvalidCrossingFacts);
        }
    }
    if !valid_range(&row.establishes.values)
        || row
            .after
            .iter()
            .any(|rule| !valid_range(&rule.proves) || !valid_range(&rule.after))
    {
        return Err(PrereqCatalogError::InvalidStageRange);
    }
    Ok(())
}

/// Validate one journal page: its identity, rule texts, proved ranges, and
/// the exact preservation rule behind every proved window.
fn check_journal(journal: &PrereqJournal) -> Result<(), PrereqCatalogError> {
    if journal.id.is_empty()
        || journal.quest.0.is_empty()
        || journal.rules.is_empty()
        || journal.rules.len() > usize::from(u16::MAX)
        || !valid_range(&journal.establishes.values)
        || journal
            .rules
            .iter()
            .any(|rule| !valid_journal_rule(journal, rule))
        || journal
            .after
            .iter()
            .any(|rule| !valid_range(&rule.proves) || !valid_range(&rule.after))
    {
        return Err(PrereqCatalogError::InvalidJournalFacts);
    }
    Ok(())
}

/// Whether one journal rule is valid: nonempty `all`/`none` texts, a valid
/// proved range, and exactly one preservation rule for that range.
fn valid_journal_rule(journal: &PrereqJournal, rule: &JournalRule) -> bool {
    !rule.all.is_empty()
        && !rule.all.iter().any(|text| text.trim().is_empty())
        && !rule.none.iter().any(|text| text.trim().is_empty())
        && valid_range(&rule.proves)
        && journal
            .after
            .iter()
            .filter(|after| after.proves == rule.proves)
            .count()
            == 1
}

/// Every window the rows and journals establish, plus every window a
/// journal rule proves (a journal read proves those too, and `for_journal`
/// serves the same windows).
fn establishable_windows(rows: &[PrereqStep], journals: &[PrereqJournal]) -> Arc<[StageWindow]> {
    let mut windows: Vec<StageWindow> = rows
        .iter()
        .map(|row| row.establishes.clone())
        .chain(journals.iter().map(|journal| journal.establishes.clone()))
        .collect();
    for journal in journals {
        for rule in journal.rules.iter() {
            let window = StageWindow {
                quest: journal.establishes.quest.clone(),
                signal: journal.establishes.signal.clone(),
                values: rule.proves,
            };
            if !windows.contains(&window) {
                windows.push(window);
            }
        }
    }
    windows.into()
}

/// Whether a journal page establishes `required`'s quest and signal and
/// proves one of its stages with a rule.
fn window_rule_matches(journal: &PrereqJournal, required: &StageWindow) -> bool {
    journal.establishes.quest == required.quest
        && journal.establishes.signal == required.signal
        && journal
            .rules
            .iter()
            .any(|rule| required.values.test(&rule.proves) == Truth::True)
}
