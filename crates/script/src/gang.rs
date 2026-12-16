//! Arrav membership from the owned journal, never colour, role tags or hidden varps.
use crate::pair::Gang;
use api::quest_progress::JournalRead;
use api::selected::{FactKey, Gap, InclusiveRange, Knowledge, SignalRange, SourceSpan, Truth};
use std::sync::{Arc, LazyLock};

const PHOENIX_JOINED: i32 = 9;
const BLACKARM_JOINED: i32 = 3;
static UNKNOWN: LazyLock<Gap> = LazyLock::new(|| Gap {
    code: Arc::from("gang-journal-ambiguous"),
    sources: Arc::from([SourceSpan {
        file: Arc::from("scripts/quests/quest_blackarmgang/scripts/blackarmgang_journal.rs2"),
        first: 7,
        last: 198,
    }]),
});

pub struct GangEvidence {
    pub signals: Arc<[SignalRange]>,
    pub gang: Knowledge<Option<Gang>>,
    pub complete: Truth,
}
fn signal(name: &str, min: i32, max: Option<i32>) -> SignalRange {
    SignalRange {
        signal: FactKey::new(name),
        values: InclusiveRange {
            min: Some(min),
            max,
        },
    }
}

pub fn resolve(read: &JournalRead) -> GangEvidence {
    let text = crate::quest_journal::normalize_journal(&read.lines);
    resolve_normalized(&read.quest, &text)
}

pub(crate) fn resolve_normalized(quest: &FactKey, text: &str) -> GangEvidence {
    if crate::pair::PairQuest::from_path(quest.0.as_ref()) != Some(crate::pair::PairQuest::Arrav) {
        return unknown();
    }
    let phoenix = text.contains("allowed me to join the phoenix gang");
    let blackarm = text.contains("allowed me to join the black arm gang");
    let signals: Arc<[SignalRange]> = match (phoenix, blackarm) {
        (true, false) => Arc::from([
            signal("phoenixgang", PHOENIX_JOINED, None),
            signal("blackarmgang", 0, Some(BLACKARM_JOINED - 1)),
        ]),
        (false, true) => Arc::from([
            signal("phoenixgang", 0, Some(PHOENIX_JOINED - 1)),
            signal("blackarmgang", BLACKARM_JOINED, None),
        ]),
        (true, true) => return unknown(),
        (false, false) => match unjoined_signals(text) {
            Some(signals) => signals,
            None => return unknown(),
        },
    };
    let gang = from_signals(&signals);
    let complete = if text.contains("and he rewarded me for helping to return the shield of arrav")
    {
        Truth::True
    } else {
        Truth::False
    };
    GangEvidence {
        signals,
        gang,
        complete,
    }
}

/// The ranges of a journal that shows the gang quest not yet joined: either
/// not started or introduced but not yet joined. `None` when neither holds.
fn unjoined_signals(text: &str) -> Option<Arc<[SignalRange]>> {
    let not_started = text.contains("i can start this quest by speaking to reldo")
        && text.contains("or by speaking to the tramp");
    let prejoin = [
        "reldo says there is a quest hidden in one of the books",
        "i should ask reldo in the varrock palace library",
        "reldo told me that the fur trader",
        "i should find them and join",
        "join the gang in return for killing jonny the beard",
        "speak to their leader, katrine, about joining",
        "he directed me to speak to katrine",
        "she offered to let me join the gang in return for stealing two phoenix crossbows",
    ]
    .iter()
    .any(|needle| text.contains(needle));
    if not_started {
        Some(Arc::from([
            signal("phoenixgang", 0, Some(0)),
            signal("blackarmgang", 0, Some(0)),
        ]))
    } else if prejoin {
        Some(Arc::from([
            signal("phoenixgang", 0, Some(PHOENIX_JOINED - 1)),
            signal("blackarmgang", 0, Some(BLACKARM_JOINED - 1)),
        ]))
    } else {
        None
    }
}
fn unknown() -> GangEvidence {
    GangEvidence {
        signals: Arc::from([]),
        gang: Knowledge::Unknown(UNKNOWN.clone()),
        complete: Truth::Unknown,
    }
}
pub fn from_signals(signals: &[SignalRange]) -> Knowledge<Option<Gang>> {
    let joined = |name: &str, minimum: i32| joined_at(signals, name, minimum);
    match (
        joined("phoenixgang", PHOENIX_JOINED),
        joined("blackarmgang", BLACKARM_JOINED),
    ) {
        (Truth::True, Truth::False) => Knowledge::Known(Some(Gang::Phoenix)),
        (Truth::False, Truth::True) => Knowledge::Known(Some(Gang::BlackArm)),
        (Truth::False, Truth::False) => Knowledge::Known(None),
        _ => Knowledge::Unknown(UNKNOWN.clone()),
    }
}

/// The truth that the live range of `name` holds at `minimum` or above.
fn joined_at(signals: &[SignalRange], name: &str, minimum: i32) -> Truth {
    match signals.iter().find(|row| row.signal.0.as_ref() == name) {
        Some(row) => InclusiveRange {
            min: Some(minimum),
            max: None,
        }
        .test(&row.values),
        None => Truth::Unknown,
    }
}
