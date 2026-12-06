//! Dialogue options, answer selection and the request args.

use super::*;

/// `prefer` entries one conversation can remember when `answer_once` is set:
/// one bit per entry in the driver's fixed-size mask.
pub const ANSWER_ONCE_PREFER_MAX: usize = u32::BITS as usize;

#[derive(Clone)]
pub struct DialogueOptions {
    pub prefer: Arc<[Arc<str>]>,
    pub choose: Option<i32>,
    pub line_rules: Arc<[LineRule]>,
    pub strict: bool,
    /// Skip a `prefer` entry that already answered a page in this conversation; `line_rules` and
    /// `choose` are unaffected.
    pub answer_once: bool,
    /// Chat continue clicks only: a Main document or modal ends the driver
    /// without a click, so it is left to its owner.
    pub chat_only: bool,
    /// Authored end gap in quiet ticks after the chat closes; `None` uses
    /// [`DIALOG_GAP_TICKS`].
    pub gap_ticks: Option<u16>,
    /// A content row's first-page allowance in observed ticks after the accepted Talk; `None` keeps
    /// the generic deadline.
    pub first_page_allowance_ticks: Option<u16>,
    /// Let the engine approach a visible NPC when the live flood proves a
    /// route. Prerequisite recovery keeps its explicit approach walk.
    pub local_approach: bool,
}

impl Default for DialogueOptions {
    fn default() -> Self {
        static PREFER: std::sync::LazyLock<Arc<[Arc<str>]>> =
            std::sync::LazyLock::new(|| Arc::from([]));
        static RULES: std::sync::LazyLock<Arc<[LineRule]>> =
            std::sync::LazyLock::new(|| Arc::from([]));
        Self {
            prefer: Arc::clone(&PREFER),
            choose: None,
            line_rules: Arc::clone(&RULES),
            strict: false,
            answer_once: false,
            chat_only: false,
            gap_ticks: None,
            first_page_allowance_ticks: None,
            local_approach: false,
        }
    }
}

impl DialogueOptions {
    pub(crate) fn continue_only() -> Self {
        Self {
            strict: true,
            ..Self::default()
        }
    }

    /// Continue clicks on Chat pages only; a menu fails strict, and a Main modal ends the driver
    /// untouched.
    pub(crate) fn chat_continue_only() -> Self {
        Self {
            strict: true,
            chat_only: true,
            ..Self::default()
        }
    }

    /// Select the answer for one page; a selection names the `prefer` entry it used so the caller
    /// marks it only once the receipt is accepted and the page advances.
    pub(super) fn select(&self, obs: &ChatObs<'_>, used: u32) -> Option<Selection> {
        match self.line_rule_pick(obs) {
            Some(pick) => pick,
            None => self.choose_or_prefer(obs, used),
        }
    }

    /// The answer of the first line rule whose line is on the page. `None` when no rule
    /// applies, and `Some(None)` when the rule names no selectable option.
    fn line_rule_pick(&self, obs: &ChatObs<'_>) -> Option<Option<Selection>> {
        let rule = self
            .line_rules
            .iter()
            .find(|rule| line_matches(obs, &rule.when_line))?;
        match matching_option(obs.options, &rule.choose, self.strict) {
            Ok(Some(index)) => Some(Some(Selection::option(index))),
            Err(()) => Some(None),
            Ok(None) if self.strict => Some(None),
            Ok(None) => None,
        }
    }

    fn choose_or_prefer(&self, obs: &ChatObs<'_>, used: u32) -> Option<Selection> {
        if let Some(option) = self.choose {
            return (option > 0 && option as usize <= obs.options.len())
                .then(|| Selection::option_fixed(option));
        }
        if self.strict {
            self.strict_prefer(obs, used)
        } else {
            Some(self.lenient_prefer(obs, used))
        }
    }

    fn strict_prefer(&self, obs: &ChatObs<'_>, used: u32) -> Option<Selection> {
        for (index, fragment) in self.prefer.iter().enumerate() {
            if self.answer_once && prefer_used(used, index) {
                continue;
            }
            match matching_option(obs.options, fragment, true) {
                Ok(Some(option)) => {
                    return Some(Selection {
                        option: (option + 1) as i32,
                        prefer: self.answer_once.then_some(index),
                    })
                }
                Err(()) => return None,
                Ok(None) => {}
            }
        }
        None
    }

    /// The first lenient preference that matches, or the page's last option when none does.
    fn lenient_prefer(&self, obs: &ChatObs<'_>, used: u32) -> Selection {
        let found = self
            .prefer
            .iter()
            .enumerate()
            .find_map(|(index, fragment)| {
                if self.answer_once && prefer_used(used, index) {
                    return None;
                }
                let option = matching_option(obs.options, fragment, false)
                    .ok()
                    .flatten()?;
                Some((index, option))
            });
        match found {
            Some((index, option)) => Selection {
                option: (option + 1) as i32,
                prefer: self.answer_once.then_some(index),
            },
            None => Selection::option_fixed(obs.options.len() as i32),
        }
    }
}

/// Whether a page text carries the line a rule waits for.
fn line_matches(obs: &ChatObs<'_>, when_line: &str) -> bool {
    obs.texts.iter().any(|text| text_matches(text, when_line))
}

/// One chosen answer and the `prefer` entry that chose it, if any.
#[derive(Debug, Clone, Copy)]
pub(in crate::quester::families) struct Selection {
    pub(super) option: i32,
    pub(super) prefer: Option<usize>,
}

impl Selection {
    pub(super) fn option(index: usize) -> Self {
        Self {
            option: (index + 1) as i32,
            prefer: None,
        }
    }

    pub(super) fn option_fixed(option: i32) -> Self {
        Self {
            option,
            prefer: None,
        }
    }
}

/// Whether `prefer[index]` already answered a page in this conversation.
/// An index outside the mask width is never used; compilation rejects it.
pub(in crate::quester::families) fn prefer_used(used: u32, index: usize) -> bool {
    used & 1u32.checked_shl(index as u32).unwrap_or(0) != 0
}

#[derive(Clone)]
pub struct DialogueArgs {
    pub target: DialogueTarget,
    pub options: DialogueOptions,
}
