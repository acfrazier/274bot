//! The REQS term-kind vocabulary: wire names, word shapes and list shapes.

pub(super) const INTEGER_WORD: u8 = 0;
pub(super) const STRING_WORD: u8 = 1;
pub(super) const NO_LIST: u8 = 0;
pub(super) const INTEGER_LIST: u8 = 1;
pub(super) const MAX_TERM_WORDS: usize = 8;

const NO_WORDS: &[u8] = &[];
const ONE_INTEGER: &[u8] = &[INTEGER_WORD];
const TWO_INTEGERS: &[u8] = &[INTEGER_WORD, INTEGER_WORD];
const ONE_STRING: &[u8] = &[STRING_WORD];
const QUEST_WINDOW_WORDS: &[u8] = &[
    STRING_WORD,
    STRING_WORD,
    INTEGER_WORD,
    INTEGER_WORD,
    INTEGER_WORD,
];

/// Canonical wire names, indexed by the declaration order of [`TermKind`].
const TERM_NAMES: [&str; 16] = [
    "skill_min",
    "held_min",
    "consumes",
    "returns",
    "journal_complete",
    "varp_min",
    "worn_any",
    "worn_all",
    "absent_held",
    "absent_worn",
    "members",
    "wildy_max",
    "quest_complete",
    "quest_window",
    "quest_window_or_complete",
    "state_is",
];

/// Requirement kinds understood by this reader. Names are the wire identity;
/// numeric values only identify kinds inside one REQS section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TermKind {
    SkillMin,
    HeldMin,
    Consumes,
    Returns,
    JournalComplete,
    VarpMin,
    WornAny,
    WornAll,
    AbsentHeld,
    AbsentWorn,
    Members,
    WildyMax,
    QuestComplete,
    QuestWindow,
    QuestWindowOrComplete,
    StateIs,
}

impl TermKind {
    /// The canonical kind-table order written by nav-bake.
    pub const ALL: [Self; 16] = [
        Self::SkillMin,
        Self::HeldMin,
        Self::Consumes,
        Self::Returns,
        Self::JournalComplete,
        Self::VarpMin,
        Self::WornAny,
        Self::WornAll,
        Self::AbsentHeld,
        Self::AbsentWorn,
        Self::Members,
        Self::WildyMax,
        Self::QuestComplete,
        Self::QuestWindow,
        Self::QuestWindowOrComplete,
        Self::StateIs,
    ];

    /// Canonical wire name.
    pub const fn name(self) -> &'static str {
        TERM_NAMES[self as usize]
    }

    /// The word types in the REQS kind declaration (`0` integer, `1` string).
    pub const fn word_types(self) -> &'static [u8] {
        match self {
            Self::SkillMin | Self::HeldMin | Self::Consumes | Self::Returns | Self::VarpMin => {
                TWO_INTEGERS
            }
            Self::JournalComplete | Self::QuestComplete => ONE_STRING,
            Self::WornAny | Self::WornAll | Self::AbsentHeld | Self::AbsentWorn | Self::Members => {
                NO_WORDS
            }
            Self::WildyMax => ONE_INTEGER,
            Self::QuestWindow | Self::QuestWindowOrComplete => QUEST_WINDOW_WORDS,
            Self::StateIs => TWO_INTEGERS,
        }
    }

    /// The list type in the REQS kind declaration (`0` none, `1` i32 list).
    pub const fn list_type(self) -> u8 {
        match self {
            Self::WornAny | Self::WornAll | Self::AbsentHeld | Self::AbsentWorn => INTEGER_LIST,
            _ => NO_LIST,
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}
