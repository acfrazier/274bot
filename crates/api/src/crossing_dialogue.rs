//! Dialogues that a loc op plays instead of its crossing, derived from the engine's content scripts.
//!
//! The generator reads each loc op handler and the labels it jumps to. A row means: while `when` holds (and no
//! `unless` group does), the handler plays a dialogue instead of its crossing. The row lists every answer of that
//! dialogue that lets the crossing happen (`answers`), each with the variables it writes, the conditions it passes
//! after the row's own, and whether the same click or the next one crosses. The generator ranks no answer: the
//! caller chooses ([`CrossingDialogue::answer_for`]), and several answers with no choice are an error.
//! A row is data, never a script: the navigation executor answers the dialogue it describes and clicks again.

use crate::snapshot::{ChatLineView, ChatOptionView};
use serde::Deserialize;
use std::fmt::Write as _;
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

/// Whether `expected` is exactly `options`, comparing each option the way chat
/// options display them.
fn choice_matches(expected: &[Arc<str>], options: &[ChatOptionView]) -> bool {
    expected.len() == options.len()
        && expected
            .iter()
            .zip(options)
            .all(|(expected, live)| same_option(&live.text, expected))
}

/// Option texts compare without case, surrounding space and a closing full stop, as chat options display them.
fn same_option(live: &str, expected: &str) -> bool {
    live.trim()
        .trim_end_matches('.')
        .eq_ignore_ascii_case(expected.trim().trim_end_matches('.'))
}

/// Whether `fragment` occurs in `text` without regard to case, as a Quester dialogue `prefer` entry matches an
/// option (`script::quester::families::dialogue`).
fn contains_ignore_case(text: &str, fragment: &str) -> bool {
    fragment.is_empty()
        || text
            .as_bytes()
            .windows(fragment.len())
            .any(|part| part.eq_ignore_ascii_case(fragment.as_bytes()))
}

/// Whether any line of `step`'s page matches a modal text.
fn page_matches<T: AsRef<str>>(step: &Step, modal_texts: &[T]) -> bool {
    match step {
        Step::Page { lines, .. } => lines
            .iter()
            .any(|line| crate::snapshot::chat_page_matches(modal_texts, line)),
        Step::Choice { .. } => false,
    }
}
/// Whether the option `step` picks contains `fragment`, as a `prefer` entry
/// matches an option.
fn choice_picks(step: &Step, fragment: &str) -> bool {
    match step {
        Step::Choice { options, pick, .. } => options
            .get(usize::from(*pick))
            .is_some_and(|option| contains_ignore_case(option, fragment)),
        Step::Page { .. } => false,
    }
}
impl Answer {
    /// The 1-based position of the option that this answer picks on `options`, when `options` is exactly the
    /// option list of one of its choices. `None` when the page is not part of this answer's dialogue: the
    /// caller fails closed instead of guessing.
    pub fn answer(&self, options: &[ChatOptionView]) -> Option<i32> {
        self.steps.iter().find_map(|step| {
            let Step::Choice {
                options: expected,
                pick,
                ..
            } = step
            else {
                return None;
            };
            choice_matches(expected, options).then_some(i32::from(*pick) + 1)
        })
    }

    /// Whether the page shown now is a page of this answer's dialogue (any visible line of it).
    pub fn shows_page<T: AsRef<str>>(&self, modal_texts: &[T]) -> bool {
        self.steps
            .iter()
            .any(|step| page_matches(step, modal_texts))
    }

    /// Whether the page shown now is the last step of this answer's dialogue, when that step is a page.
    pub fn shows_last_page<T: AsRef<str>>(&self, modal_texts: &[T]) -> bool {
        match self.steps.last() {
            Some(Step::Page { lines, .. }) => lines
                .iter()
                .any(|line| crate::snapshot::chat_page_matches(modal_texts, line)),
            _ => false,
        }
    }

    /// Whether the dialogue ends with a choice, so that answering it is the last step.
    pub fn ends_with_choice(&self) -> bool {
        matches!(self.steps.last(), Some(Step::Choice { .. }))
    }

    /// Whether a chat line newer than `after` matches one of this answer's
    /// content-derived chance-roll failure messages.
    pub fn matches_failure_line(&self, lines: &[ChatLineView], after: i32) -> bool {
        let Some(retry) = &self.retry else {
            return false;
        };
        lines.iter().any(|line| {
            line.sequence > after && line_matches_any(&line.text, &retry.failure_messages)
        })
    }

    /// Whether a preference fragment names an option this answer picks.
    fn picks(&self, fragment: &str) -> bool {
        self.steps.iter().any(|step| choice_picks(step, fragment))
    }

    /// The options this answer picks and the variables it writes, for a message that names the answer.
    fn describe(&self) -> String {
        let mut text = String::new();
        for step in self.steps.iter() {
            if let Step::Choice { options, pick, .. } = step {
                if let Some(option) = options.get(usize::from(*pick)) {
                    if !text.is_empty() {
                        text.push_str(" > ");
                    }
                    text.push('"');
                    text.push_str(option);
                    text.push('"');
                }
            }
        }
        if text.is_empty() {
            text.push_str("no choice");
        }
        for (at, write) in self.writes.iter().enumerate() {
            text.push_str(if at == 0 { " (writes " } else { ", " });
            text.push_str(&write.varp);
            match write.value {
                Some(value) => write!(text, " = {value}").expect("writing to a String"),
                None => text.push_str(" = ?"),
            }
            if at + 1 == self.writes.len() {
                text.push(')');
            }
        }
        text
    }
}

fn line_matches_any(text: &str, messages: &[Arc<str>]) -> bool {
    messages.iter().any(|message| text == message.as_ref())
}

impl CrossingDialogue {
    /// Whether this row belongs to the loc type and op of a transport edge.
    pub fn is_for(&self, loc_id: i32, op: i32) -> bool {
        self.loc_id == loc_id && i32::from(self.op) == op
    }

    /// The answer to take. A row with one answer takes it. With several, the caller's `prefer` fragments (the
    /// Quester dialogue preference, in order) narrow them: a fragment that names an option some remaining
    /// answer picks keeps those answers, and one that names none is skipped. Exactly one answer must remain;
    /// otherwise the caller has not chosen and the error names what is left.
    pub fn answer_for(&self, prefer: &[Arc<str>]) -> Result<&Answer, AmbiguousAnswers> {
        let all = if self.answers.len() >= MAX_ANSWERS {
            u64::MAX
        } else {
            (1u64 << self.answers.len()) - 1
        };
        let mut live = all;
        for fragment in prefer {
            if live.count_ones() <= 1 {
                break;
            }
            let kept = self
                .answers
                .iter()
                .enumerate()
                .filter(|(at, answer)| live & (1 << at) != 0 && answer.picks(fragment))
                .fold(0u64, |mask, (at, _)| mask | (1 << at));
            if kept != 0 {
                live = kept;
            }
        }
        if live.count_ones() == 1 {
            if let Some(answer) = self.answers.get(live.trailing_zeros() as usize) {
                return Ok(answer);
            }
        }
        let answers = self
            .answers
            .iter()
            .enumerate()
            .filter(|(at, _)| live & (1 << at) != 0)
            .map(|(_, answer)| answer.describe())
            .collect::<Vec<_>>()
            .join("; ");
        Err(AmbiguousAnswers {
            loc_id: self.loc_id,
            op: self.op,
            at: Arc::clone(&self.source),
            count: live.count_ones() as usize,
            answers: answers.into(),
        })
    }
}
