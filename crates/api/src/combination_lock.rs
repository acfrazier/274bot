//! Four-dial combination locks (the generated `combination_locks` family).
//!
//! The Tribal Totem security door (`tribal_door2`) and the Fremennik Seer's
//! door (`combolockdoor`) share one interface shape: four letter dials, an up
//! and a down arrow for each, and one confirm button. The generator
//! (`tools/game-data/extractors/combination-locks.ts`) reads every fact from
//! the content scripts: the component ids, the letter wheel, the accepted
//! combinations, the riddle each combination answers and the text the door
//! shows for that riddle, the menu option that shows it, and the messages the
//! confirm script sends. Nothing here is typed in by hand.

use serde::Deserialize;

/// Dials on every lock.
pub const DIALS: usize = 4;

/// All locks of one revision.
#[derive(Debug, Clone, Deserialize)]
pub struct CombinationLockFacts {
    pub locks: Vec<CombinationLock>,
}

/// One lock interface.
#[derive(Debug, Clone, Deserialize)]
pub struct CombinationLock {
    /// Interface alias (`combolockdoor`).
    pub interface: String,
    /// Packed root id of the interface.
    pub interface_id: i32,
    /// Text component of each dial, dial 1 first. It shows the dial letter.
    pub dial_text: [i32; DIALS],
    /// Button that turns each dial one letter back (`change -1`).
    pub dial_down: [i32; DIALS],
    /// Button that turns each dial one letter forward (`change +1`).
    pub dial_up: [i32; DIALS],
    /// Confirm button. The script closes the interface first, then tests the dials.
    pub confirm: i32,
    /// The letter each dial value shows. A dial wraps from the last value to 0 and back.
    pub alphabet: Vec<String>,
    /// Game message the confirm script sends for the right combination.
    pub solved_message: String,
    /// Game message the confirm script sends for a wrong combination.
    pub failed_message: String,
    /// The door menu answer that shows the riddle and then opens the lock.
    /// `None` for a lock with one fixed combination.
    pub read_option: Option<String>,
    /// The `~mesbox` page the door shows just before that menu, and so the
    /// first page of the conversation. `None` for a lock with no riddle.
    pub intro_page: Option<String>,
    /// The text of the pause button every `~mesbox` page carries. The client
    /// reads it back as one more line of the page, so a page's text leaves it out.
    pub continue_label: String,
    pub answers: Vec<CombinationAnswer>,
    /// Content spans the facts were read from.
    pub source: Vec<String>,
}

/// One accepted combination.
#[derive(Debug, Clone, Deserialize)]
pub struct CombinationAnswer {
    /// The riddle that selects this combination; `None` for a fixed combination.
    pub riddle: Option<i32>,
    /// The raw `~mesbox` strings the door shows for the riddle (`|` is the
    /// content's line break). Empty for a fixed combination.
    pub pages: Vec<String>,
    /// The dial values, dial 1 first. A value indexes the lock's alphabet.
    pub dials: [i32; DIALS],
}

/// What the riddle pages seen so far say about the riddle: the riddles whose
/// text holds every page that belongs to a riddle at all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RiddleReading {
    /// `None` until a page that belongs to a riddle is seen.
    candidates: Option<Vec<i32>>,
}

impl RiddleReading {
    /// Fold one chat page (its text lines) into the reading. A page that
    /// belongs to no riddle changes nothing.
    pub fn read(&mut self, lock: &CombinationLock, page_lines: &[String]) {
        let shown = lock.riddles_showing(page_lines);
        if shown.is_empty() {
            return;
        }
        match &mut self.candidates {
            None => self.candidates = Some(shown),
            Some(candidates) => candidates.retain(|riddle| shown.contains(riddle)),
        }
    }

    /// The riddle, once exactly one riddle fits every page read.
    pub fn riddle(&self) -> Option<i32> {
        match self.candidates.as_deref() {
            Some([only]) => Some(*only),
            _ => None,
        }
    }

    /// Pages were read and no riddle fits all of them.
    pub fn contradicted(&self) -> bool {
        self.candidates.as_ref().is_some_and(Vec::is_empty)
    }

    /// Whether any page that belongs to a riddle was read.
    pub fn started(&self) -> bool {
        self.candidates.is_some()
    }
}

impl CombinationLockFacts {
    /// The lock of one interface alias.
    pub fn lock(&self, interface: &str) -> Option<&CombinationLock> {
        self.locks.iter().find(|lock| lock.interface == interface)
    }

    /// Refuse facts the machines cannot use. Run when the family is decoded.
    pub fn validate(&self) -> Result<(), String> {
        if self.locks.is_empty() {
            return Err("combination_locks present with no locks".to_string());
        }
        for (index, lock) in self.locks.iter().enumerate() {
            if self.locks[..index]
                .iter()
                .any(|earlier| earlier.interface == lock.interface)
            {
                return Err(format!(
                    "combination_locks: {} is listed twice",
                    lock.interface
                ));
            }
            lock.validate()
                .map_err(|why| format!("combination_locks: {}: {why}", lock.interface))?;
        }
        Ok(())
    }
}

impl CombinationLock {
    fn validate(&self) -> Result<(), String> {
        if self.interface.is_empty() {
            return Err("empty interface alias".to_string());
        }
        self.validate_component_ids()?;
        self.validate_alphabet()?;
        if self.continue_label.trim().is_empty() {
            return Err("empty continue label".to_string());
        }
        if self.solved_message.is_empty() || self.failed_message.is_empty() {
            return Err("a confirm message is empty".to_string());
        }
        if self.answers.is_empty() {
            return Err("no accepted combination".to_string());
        }
        self.validate_dial_values()?;
        match &self.read_option {
            None => self.validate_fixed_combination(),
            Some(option) => self.validate_riddle_lock(option),
        }
    }

    /// Every component id is positive, and no two components share a packed id.
    fn validate_component_ids(&self) -> Result<(), String> {
        let mut ids = vec![self.interface_id, self.confirm];
        ids.extend(self.dial_text);
        ids.extend(self.dial_down);
        ids.extend(self.dial_up);
        if ids.iter().any(|id| *id <= 0) {
            return Err("a component id is not positive".to_string());
        }
        ids.sort_unstable();
        if ids.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err("two components share a packed id".to_string());
        }
        Ok(())
    }

    /// At least two letters, none empty, none repeated.
    fn validate_alphabet(&self) -> Result<(), String> {
        if self.alphabet.len() < 2 || self.alphabet.iter().any(String::is_empty) {
            return Err("the alphabet needs at least two non-empty letters".to_string());
        }
        for (position, letter) in self.alphabet.iter().enumerate() {
            if self.alphabet[..position].contains(letter) {
                return Err(format!("the alphabet repeats {letter}"));
            }
        }
        Ok(())
    }

    /// Every dial value sits inside the alphabet wheel.
    fn validate_dial_values(&self) -> Result<(), String> {
        let wheel = self.alphabet.len() as i32;
        if self
            .answers
            .iter()
            .any(|answer| answer_outside_wheel(answer, wheel))
        {
            return Err("a combination value is outside the alphabet".to_string());
        }
        Ok(())
    }

    /// No riddle option means one fixed combination and no intro page.
    fn validate_fixed_combination(&self) -> Result<(), String> {
        if self.intro_page.is_some() {
            return Err("a lock with no riddle option has an intro page".to_string());
        }
        if self.answers.len() != 1
            || self.answers[0].riddle.is_some()
            || !self.answers[0].pages.is_empty()
        {
            return Err("a lock with no riddle option has one fixed combination".to_string());
        }
        Ok(())
    }

    /// A riddle lock names its option and intro page, and every answer
    /// carries one distinct riddle with readable pages.
    fn validate_riddle_lock(&self, option: &str) -> Result<(), String> {
        if option.is_empty() {
            return Err("empty riddle option".to_string());
        }
        if self
            .intro_page
            .as_deref()
            .is_none_or(|page| normalise(page).is_empty())
        {
            return Err("a riddle lock has no intro page".to_string());
        }
        for (position, answer) in self.answers.iter().enumerate() {
            let Some(riddle) = answer.riddle else {
                return Err("a riddle lock has a combination with no riddle".to_string());
            };
            if !riddle_answer_readable(answer) {
                return Err(format!("riddle {riddle} has no readable page"));
            }
            if self.answers[..position]
                .iter()
                .any(|earlier| earlier.riddle == Some(riddle))
            {
                return Err(format!("riddle {riddle} is listed twice"));
            }
        }
        Ok(())
    }

    /// The lock's answer for `riddle` (`None` for a fixed combination).
    pub fn answer(&self, riddle: Option<i32>) -> Option<&CombinationAnswer> {
        self.answers.iter().find(|answer| answer.riddle == riddle)
    }

    /// The letter a dial shows for `value`.
    pub fn letter(&self, value: i32) -> Option<&str> {
        usize::try_from(value)
            .ok()
            .and_then(|index| self.alphabet.get(index))
            .map(String::as_str)
    }

    /// The dial value that shows `text` (surrounding space ignored).
    pub fn value_of(&self, text: &str) -> Option<i32> {
        let text = text.trim();
        self.alphabet
            .iter()
            .position(|letter| letter == text)
            .map(|index| index as i32)
    }

    /// Dial values on the wheel.
    pub fn wheel(&self) -> i32 {
        self.alphabet.len() as i32
    }

    /// Whether the shown chat page is the page the door presents first (the
    /// whole mesbox: it is one page, so the wrapped lines read back as one text).
    pub fn is_intro_page(&self, page_lines: &[String]) -> bool {
        let Some(intro) = self.intro_page.as_deref() else {
            return false;
        };
        let page = self.page_text(page_lines);
        !page.is_empty() && page == normalise(intro)
    }

    /// The text of one shown chat page: its lines, without the pause button's
    /// label, as one normalised string.
    pub fn page_text(&self, page_lines: &[String]) -> String {
        let label = self.continue_label.trim();
        let mut joined = String::new();
        for line in page_lines {
            if line.trim() == label {
                continue;
            }
            joined.push_str(line);
            joined.push(' ');
        }
        normalise(&joined)
    }

    /// Riddles whose text holds one shown page. The page is the lines of one
    /// chat page; the client wraps the content's strings, so the comparison
    /// ignores where lines break (`|` and wrapping alike).
    pub fn riddles_showing(&self, page_lines: &[String]) -> Vec<i32> {
        let page = self.page_text(page_lines);
        if page.is_empty() {
            return Vec::new();
        }
        self.answers
            .iter()
            .filter_map(|answer| answer_shows_riddle(answer, &page))
            .collect()
    }
}

/// Whether any dial value of `answer` sits outside the `wheel`.
fn answer_outside_wheel(answer: &CombinationAnswer, wheel: i32) -> bool {
    answer.dials.iter().any(|value| !(0..wheel).contains(value))
}

/// Whether `answer` carries at least one non-empty readable page.
fn riddle_answer_readable(answer: &CombinationAnswer) -> bool {
    !answer.pages.is_empty() && !answer.pages.iter().any(|page| normalise(page).is_empty())
}

/// The riddle `answer` answers with the shown `page`, when it answers one.
fn answer_shows_riddle(answer: &CombinationAnswer, page: &str) -> Option<i32> {
    let riddle = answer.riddle?;
    answer
        .pages
        .iter()
        .any(|text| normalise(text).contains(page))
        .then_some(riddle)
}

/// Collapse every run of white space (and the content's `|` line break) to one space.
pub fn normalise(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split(|c: char| c.is_whitespace() || c == '|') {
        if word.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}
