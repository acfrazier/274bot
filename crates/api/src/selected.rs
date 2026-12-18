//! Shared selected-fact values. Loading is off-pump; gates never guess missing facts.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

pub use crate::domain::ClientRevision;
use serde::{Deserialize, Deserializer, Serialize};

/// Case-sensitive content identity, serialized as a string (never a display name).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct FactKey(pub Arc<str>);

impl FactKey {
    /// Allocate an owned key off-pump. Family decoders share repeated text through
    /// a scoped [`FactStrings`], never a process-lifetime intern table.
    pub fn new(text: &str) -> Self {
        Self(Arc::from(text))
    }
}

impl<'de> Deserialize<'de> for FactKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = std::borrow::Cow::<'de, str>::deserialize(deserializer)?;
        Ok(Self::new(&text))
    }
}

#[cfg(feature = "path-schema")]
impl schemars::JsonSchema for FactKey {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "FactKey".into()
    }

    fn json_schema(_generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({ "type": "string", "minLength": 1 })
    }
}

/// Decode-local string interning for keys, source paths and gap codes.
/// Drop after preparation: only the returned Arcs then retain their strings.
#[derive(Default)]
pub struct FactStrings {
    strings: HashSet<Arc<str>>,
}

impl FactStrings {
    pub fn intern(&mut self, text: &str) -> Arc<str> {
        if let Some(value) = self.strings.get(text) {
            return Arc::clone(value);
        }
        let value: Arc<str> = Arc::from(text);
        self.strings.insert(Arc::clone(&value));
        value
    }
}

pub(crate) static QUESTS_FAMILY: LazyLock<FactKey> = LazyLock::new(|| FactKey::new("quests"));
pub(crate) static GATHERING_FAMILY: LazyLock<FactKey> = LazyLock::new(|| FactKey::new("gathering"));
pub(crate) static PREREQ_STEPS_FAMILY: LazyLock<FactKey> =
    LazyLock::new(|| FactKey::new("prereq_steps"));
pub(crate) static RECIPES_FAMILY: LazyLock<FactKey> = LazyLock::new(|| FactKey::new("recipes"));
pub(crate) static LOCAL_GAME_DATA_FAMILY: LazyLock<FactKey> =
    LazyLock::new(|| FactKey::new("local_game_data"));

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceSpan {
    pub file: Arc<str>,
    pub first: u32,
    pub last: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gap {
    pub code: Arc<str>,
    pub sources: Arc<[SourceSpan]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Knowledge<T> {
    Known(T),
    Partial { known: T, gaps: Arc<[Gap]> },
    Unknown(Gap),
}

impl<T> Knowledge<T> {
    /// Missing coverage cannot authorize a gate, even if the known subset passes.
    pub fn test(&self, predicate: impl FnOnce(&T) -> Truth) -> Truth {
        match self {
            Self::Known(value) => predicate(value),
            Self::Partial { .. } | Self::Unknown(_) => Truth::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Truth {
    True,
    False,
    #[default]
    Unknown,
}

impl std::ops::Not for Truth {
    type Output = Self;
    fn not(self) -> Self {
        match self {
            Self::True => Self::False,
            Self::False => Self::True,
            Self::Unknown => Self::Unknown,
        }
    }
}

impl Truth {
    pub fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::False, _) | (_, Self::False) => Self::False,
            (Self::True, Self::True) => Self::True,
            _ => Self::Unknown,
        }
    }

    pub fn or(self, other: Self) -> Self {
        match (self, other) {
            (Self::True, _) | (_, Self::True) => Self::True,
            (Self::False, Self::False) => Self::False,
            _ => Self::Unknown,
        }
    }

    pub fn all(values: impl IntoIterator<Item = Self>) -> Self {
        values
            .into_iter()
            .try_fold(Self::True, |acc, value| {
                let next = acc.and(value);
                if next == Self::False {
                    Err(next)
                } else {
                    Ok(next)
                }
            })
            .unwrap_or(Self::False)
    }

    pub fn any(values: impl IntoIterator<Item = Self>) -> Self {
        values
            .into_iter()
            .try_fold(Self::False, |acc, value| {
                let next = acc.or(value);
                if next == Self::True {
                    Err(next)
                } else {
                    Ok(next)
                }
            })
            .unwrap_or(Self::True)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FactError {
    FamilyUnavailable(FactKey),
    UnknownKey(FactKey),
    Schema {
        expected: u16,
        actual: u16,
    },
    Invalid {
        source: SourceSpan,
        reason: Arc<str>,
    },
}

/// The refusal every compiled catalog table gives when this build embeds no local game data.
#[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
pub(crate) fn local_game_data_unavailable() -> FactError {
    FactError::FamilyUnavailable((*LOCAL_GAME_DATA_FAMILY).clone())
}

/// An invalid fact in `file`, located at span zero because the family file
/// itself carries no row span.
pub(crate) fn invalid_family(file: &str, reason: impl Into<String>) -> FactError {
    FactError::Invalid {
        source: SourceSpan {
            file: Arc::from(file),
            first: 0,
            last: 0,
        },
        reason: Arc::from(reason.into()),
    }
}

/// Process-local identity of one operator run, stamped with the session it
/// currently executes in; `slot` comes from Play's worker lifetime owner only.
/// Intentionally not deserializable or persistable. The typed projections
/// ([`slot_key`](Self::slot_key), [`session_key`](Self::session_key),
/// [`same_run`](Self::same_run)) and the rest of the identity envelope live in
/// [`crate::identity`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RunKey {
    pub slot: u64,
    pub run: u64,
    pub session: u64,
}

impl RunKey {
    /// The next operator run of the same slot, or a refusal once the run
    /// space is exhausted; never wraps.
    pub fn next_run(self) -> Result<Self, crate::identity::IdentityError> {
        Ok(Self {
            run: self
                .run
                .checked_add(1)
                .ok_or(crate::identity::IdentityError::Exhausted(
                    crate::identity::IdentityKind::Run,
                ))?,
            ..self
        })
    }

    /// The same run re-stamped with the next session epoch, or a refusal once
    /// the epoch space is exhausted; never wraps.
    pub fn next_session(self) -> Result<Self, crate::identity::IdentityError> {
        Ok(Self {
            session: self.session.checked_add(1).ok_or(
                crate::identity::IdentityError::Exhausted(
                    crate::identity::IdentityKind::SessionEpoch,
                ),
            )?,
            ..self
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InclusiveRange {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub min: Option<i32>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub max: Option<i32>,
}

impl InclusiveRange {
    /// Evaluate every possible value, not merely a lower bound. Invalid ranges
    /// remain unknown rather than authorizing by vacuous truth.
    pub fn test(&self, possible: &Self) -> Truth {
        let (min, max) = (self.min.unwrap_or(i32::MIN), self.max.unwrap_or(i32::MAX));
        let (lo, hi) = (
            possible.min.unwrap_or(i32::MIN),
            possible.max.unwrap_or(i32::MAX),
        );
        if min > max || lo > hi {
            Truth::Unknown
        } else if lo >= min && hi <= max {
            Truth::True
        } else if hi < min || lo > max {
            Truth::False
        } else {
            Truth::Unknown
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignalRange {
    pub signal: FactKey,
    pub values: InclusiveRange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageWindow {
    pub quest: FactKey,
    pub signal: FactKey,
    pub values: InclusiveRange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuestGate {
    Complete(FactKey),
    Window(StageWindow),
    /// A window whose baked completion domain lies wholly inside the window.
    /// Either a window proof or a fresh completed quest-list row admits it.
    WindowOrComplete(StageWindow),
}

/// Active-quest gate bypass supplied by the caller (e.g. Quester v2).
///
/// Only admits `Window` / `WindowOrComplete` gates for the named quest whose
/// stage window contains `stage` (or any window when `stage` is `None`).
/// Never admits `Complete` gates or gates for unrelated quests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestBypass {
    pub quest: Arc<str>,
    pub stage: Option<i32>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntityId {
    Npc(i32),
    Loc(i32),
    Obj(i32),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemAmount {
    pub item: i32,
    pub count: u32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SkillMinimum {
    pub skill: u8,
    pub level: u16,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequirementAt {
    Start,
    Stage(FactKey),
    Action(FactKey),
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequirementKind {
    Skill(SkillMinimum),
    Item(ItemAmount),
    Quest(QuestGate),
    QuestPoints(u16),
    MembersWorld,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Requirement {
    pub id: FactKey,
    pub at: RequirementAt,
    pub kind: RequirementKind,
    pub source: SourceSpan,
}

/// Preparation-worker capability. Production constructs it only inside
/// [`Self::within`] on a WorkAdmission `Prepare` step; fixture tests can use
/// `FamilyPreparation::run` on a dedicated thread. Pump/tick callers never receive it.
/// It cannot leave that thread or be retained by a prepared card.
pub struct FamilyPreparation {
    _thread_bound: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl FamilyPreparation {
    /// Test-only off-pump preparation helper. Production callers must submit
    /// through WorkAdmission and fence the result before publication.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn run<R: Send + 'static>(
        work: impl FnOnce(&mut Self) -> R + Send + 'static,
    ) -> std::io::Result<std::thread::JoinHandle<R>> {
        std::thread::Builder::new()
            .name("card-prepare".into())
            .spawn(move || {
                work(&mut Self {
                    _thread_bound: std::marker::PhantomData,
                })
            })
    }

    /// Run preparation inline on the calling thread with a
    /// [`crate::work::PreparationPhase`] context. Production callers supply
    /// this context inside a WorkAdmission Prepare step; the public context
    /// type does not itself attest to the caller's thread or worker identity.
    /// The capability exists only for the duration of `work` and is dropped
    /// before this returns, so it cannot be retained across a yield. No
    /// thread is spawned by this method.
    pub fn within<R>(
        _step: &mut crate::work::StepContext<'_, crate::work::PreparationPhase>,
        work: impl FnOnce(&mut Self) -> R,
    ) -> R {
        work(&mut Self {
            _thread_bound: std::marker::PhantomData,
        })
    }
}
