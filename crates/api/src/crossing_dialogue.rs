//! Dialogues that a loc op plays instead of its crossing, derived from the engine's content scripts.
//!
//! The generator reads each loc op handler and the labels it jumps to. A row means: while `when` holds (and no
//! `unless` group does), the handler plays a dialogue instead of its crossing. The row lists every answer of that
//! dialogue that lets the crossing happen (`answers`), each with the variables it writes, the conditions it passes
//! after the row's own, and whether the same click or the next one crosses. The generator ranks no answer: the
//! the caller chooses one by its `prefer` fragments, and several answers with no choice are an error.
//! A row is data, never a script: the navigation executor answers the dialogue it describes and clicks again.

use serde::Deserialize;
use std::sync::Arc;

/// A comparison operator of a derived condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Compare {
    /// `=`
    #[serde(rename = "=")]
    Equal,
    /// `!=`
    #[serde(rename = "!=")]
    NotEqual,
    /// `<`
    #[serde(rename = "<")]
    Less,
    /// `>`
    #[serde(rename = ">")]
    Greater,
    /// `<=`
    #[serde(rename = "<=")]
    LessEqual,
    /// `>=`
    #[serde(rename = ">=")]
    GreaterEqual,
}

/// The coordinate axis a side test compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    /// West to east.
    X,
    /// South to north.
    Z,
}

/// One condition of a handler's `if`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Condition {
    /// A server variable compared with a constant.
    Varp {
        /// The variable's content name.
        name: Arc<str>,
        /// The comparison.
        op: Compare,
        /// The constant.
        value: i32,
    },
    /// The player's coordinate on `axis` compared with the loc's.
    Side {
        /// The compared axis.
        axis: Axis,
        /// The comparison of the player's coordinate with the loc's.
        op: Compare,
    },
    /// An npc of this type stands within `radius` tiles of the player.
    NpcNear {
        /// The npc's content name.
        npc: Arc<str>,
        /// The npc type id.
        npc_id: i32,
        /// The search radius in tiles.
        radius: u8,
    },
    /// Whether the world admits members-only content.
    Membership {
        /// The membership value required by the handler.
        members: bool,
    },
    /// The content's `check_axis(coord, loc_coord, loc_angle)` result.
    AxisMatch {
        /// The result required by the handler.
        matches: bool,
    },
}

/// Who speaks a dialogue page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speaker {
    /// An npc chat head.
    Npc,
    /// The player's chat head.
    Player,
    /// A plain message box.
    Box,
}

/// One step of the dialogue along the path that lets the crossing happen.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    /// A page the player continues.
    Page {
        /// Who speaks.
        speaker: Speaker,
        /// The page's visible lines, colour and animation tags removed.
        lines: Arc<[Arc<str>]>,
        /// The content line (`file:line`) that shows the page.
        source: Arc<str>,
    },
    /// A choice page.
    Choice {
        /// The option texts in display order.
        options: Arc<[Arc<str>]>,
        /// The zero-based option that lets the crossing happen.
        pick: u8,
        /// The content line (`file:line`) that shows the choice.
        source: Arc<str>,
    },
}

/// What the player does after the dialogue ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Then {
    /// The same click crosses once the dialogue ends.
    Crosses,
    /// The handler ended without its own work and the answer's writes make the next click cross: click the loc
    /// again unless the crossing already happened.
    ClickAgain,
}

impl Then {
    /// How many more clicks the dialogue allows once it has ended. A click-again answer made the next click
    /// reach the crossing; a dialogue that plays again is not retried.
    pub fn extra_clicks(self) -> u8 {
        match self {
            Self::Crosses => 0,
            Self::ClickAgain => 1,
        }
    }
}

/// A variable an answer's path writes: one interpreted effect of the answer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Write {
    /// The variable's content name.
    pub varp: Arc<str>,
    /// The written constant; `None` when the content writes a value the generator cannot read.
    pub value: Option<i32>,
    /// The content line (`file:line`) of the write.
    pub source: Arc<str>,
}

/// Content-derived retry facts for an answer whose crossing includes a chance
/// roll (`stat_random(...) = false`) that fails in place.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChanceRetry {
    /// Chat lines printed by the failed chance roll arm (`mes("...")`).
    pub failure_messages: Arc<[Arc<str>]>,
    /// Hitpoint damage dealt by a failed roll (`~damage_self(n)`), or 0 when none.
    #[serde(default)]
    pub failure_damage: u8,
    /// Content line (`file:line`) of the chance roll.
    pub source: Arc<str>,
}

/// One way of answering the dialogue that lets the crossing happen.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    /// The dialogue along this answer's path.
    pub steps: Arc<[Step]>,
    /// The variables the path writes.
    pub writes: Arc<[Write]>,
    /// Conditions the path passes after the row's own, all of which hold on this path.
    pub when: Arc<[Condition]>,
    /// Groups of conditions after the row's own that do not hold together on this path.
    pub unless: Arc<[Arc<[Condition]>]>,
    /// What follows the dialogue.
    pub then: Then,
    /// Chance-roll failure retry facts when the crossing rolls `stat_random`
    /// and may fail in place after the dialogue completes.
    #[serde(default)]
    pub retry: Option<ChanceRetry>,
}

/// One loc op handler arm that plays a dialogue instead of crossing.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrossingDialogue {
    /// The loc's content name.
    pub loc: Arc<str>,
    /// The loc type id.
    pub loc_id: i32,
    /// The op number (1 to 5).
    pub op: u8,
    /// The handler's `if` that plays the dialogue (`file:first-last`).
    pub source: Arc<str>,
    /// Conditions that all hold while the dialogue plays.
    pub when: Arc<[Condition]>,
    /// Earlier arms of the handler: while all conditions of one group hold, that arm plays instead.
    pub unless: Arc<[Arc<[Condition]>]>,
    /// Every answer that lets the crossing happen. The generator ranks none of them: the caller chooses.
    pub answers: Arc<[Answer]>,
}

/// The generated rows of one revision.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CrossingDialogueFacts {
    pub(crate) rows: Arc<[CrossingDialogue]>,
}

/// A row the generator wrote that cannot be played.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("crossing dialogue for loc {loc_id} op {op} ({at}): {reason}")]
pub struct InvalidCrossingDialogue {
    loc_id: i32,
    op: u8,
    at: Arc<str>,
    reason: &'static str,
}

/// The most answers one row may hold: the answer choice is a bit set.
pub const MAX_ANSWERS: usize = u64::BITS as usize;

/// The caller's choice among a row's answers: dialogue `prefer` option text fragments in order (the Quester
/// Path's walk step `dialogue`). A thin pointer, so the walk requests and runs that carry it stay small.
pub type AnswerPreference = Arc<Box<[Arc<str>]>>;

/// The error for `row` at `reason`.
fn invalid_row(row: &CrossingDialogue, reason: &'static str) -> InvalidCrossingDialogue {
    InvalidCrossingDialogue {
        loc_id: row.loc_id,
        op: row.op,
        at: Arc::clone(&row.source),
        reason,
    }
}

/// Check every answer of `row` has steps and every step is playable.
fn validate_answers(row: &CrossingDialogue) -> Result<(), InvalidCrossingDialogue> {
    for answer in row.answers.iter() {
        if answer.steps.is_empty() {
            return Err(invalid_row(row, "an answer without dialogue steps"));
        }
        for step in answer.steps.iter() {
            match step {
                Step::Page { lines, .. } if lines.is_empty() => {
                    return Err(invalid_row(row, "a page without lines"));
                }
                Step::Choice { options, pick, .. }
                    if options.len() < 2 || usize::from(*pick) >= options.len() =>
                {
                    return Err(invalid_row(
                        row,
                        "a choice whose pick is not one of its options",
                    ));
                }
                _ => {}
            }
        }
        if let Some(retry) = &answer.retry {
            if answer.then != Then::Crosses {
                return Err(invalid_row(
                    row,
                    "chance retry is only valid on a same-click crossing answer",
                ));
            }
            if retry.failure_messages.is_empty()
                || retry.failure_messages.iter().any(|msg| msg.is_empty())
            {
                return Err(invalid_row(
                    row,
                    "chance retry requires non-empty failure messages",
                ));
            }
        }
    }
    Ok(())
}

/// Check one row is playable: a valid loc op, answers within the bit set, and
/// every answer playable.
fn validate_row(row: &CrossingDialogue) -> Result<(), InvalidCrossingDialogue> {
    if row.loc_id <= 0 || !(1..=5).contains(&row.op) {
        return Err(invalid_row(row, "no loc op"));
    }
    if row.answers.is_empty() {
        return Err(invalid_row(row, "no answers"));
    }
    if row.answers.len() > MAX_ANSWERS {
        return Err(invalid_row(row, "too many answers"));
    }
    validate_answers(row)
}

impl CrossingDialogueFacts {
    /// Check every row; the first unplayable row is an error.
    pub(crate) fn validate(&self) -> Result<(), InvalidCrossingDialogue> {
        for row in self.rows.iter() {
            validate_row(row)?;
        }
        Ok(())
    }

    /// The rows, in loc id order, shared without a copy.
    pub fn rows(&self) -> Arc<[CrossingDialogue]> {
        Arc::clone(&self.rows)
    }
}

/// The caller's dialogue preference leaves several answers that let the crossing happen, or none of its
/// fragments picks one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "crossing dialogue for loc {loc_id} op {op} ({at}) has {count} answers that let the crossing happen \
     and the caller's dialogue preference does not pick one: {answers}"
)]
pub struct AmbiguousAnswers {
    /// The loc type id.
    pub loc_id: i32,
    /// The op number.
    pub op: u8,
    /// The row's handler `if` (`file:first-last`).
    pub at: Arc<str>,
    /// How many answers the preference left.
    pub count: usize,
    /// The remaining answers, each as the options it picks and the variables it writes.
    pub answers: Arc<str>,
}
