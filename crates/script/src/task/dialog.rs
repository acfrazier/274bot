//! The frozen chat-dialogue pacing and option picks the compatibility
//! dialogue drivers share (`primitives.ts`): `pickPreferred`, `pickByLine`
//! and the Talk-to op.

use serde::Deserialize;
use std::rc::Rc;

/// Bound for a dialogue page acknowledgement.
pub const PAGE_ACK_MS: u64 = 3_000;
/// Frozen `delayTicks(1)` after a continue ack.
pub const CONTINUE_TICKS: u64 = 1;
/// Frozen `delayTicks(2)` after a choice ack.
pub const CHOICE_TICKS: u64 = 2;

/// Frozen `pickPreferred`: the first fragment (in order) that some option
/// contains, case-insensitively; a matched empty option is no pick.
pub fn pick_preferred(options: &[String], prefer: &[String]) -> Option<usize> {
    prefer
        .iter()
        .find_map(|fragment| preferred_option(options, &fragment.to_lowercase()))
}

/// The first option containing `want`, unless that option is empty.
fn preferred_option(options: &[String], want: &str) -> Option<usize> {
    let index = options
        .iter()
        .position(|option| option.to_lowercase().contains(want))?;
    (!options[index].is_empty()).then_some(index)
}

/// The first posted op that starts with `talk`, case-insensitively.
pub fn talk_op(actions: &[Rc<str>]) -> Option<&str> {
    actions
        .iter()
        .map(|action| &**action)
        .find(|action| is_talk(action))
}

pub fn is_talk(action: &str) -> bool {
    action
        .get(..4)
        .is_some_and(|head| head.eq_ignore_ascii_case("talk"))
}

/// One `pickByLine` rule: when the spoken lines contain `whenLine`, choose
/// the option containing `choose`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineRule {
    when_line: String,
    choose: String,
}

/// Frozen `pickByLine` (`primitives.ts:36-49`): the longest matching spoken
/// fragment wins, then its answer is resolved against the posted options.
pub fn pick_by_line(lines: &[String], options: &[String], rules: &[LineRule]) -> Option<usize> {
    let said = flatten_spoken_lines(lines);
    if said.is_empty() {
        return None;
    }
    let mut hit: Option<(&LineRule, usize)> = None;
    for rule in rules {
        if !said.contains(&rule.when_line.to_lowercase()) {
            continue;
        }
        let length = rule.when_line.encode_utf16().count();
        if hit.is_none_or(|(_, longest)| length > longest) {
            hit = Some((rule, length));
        }
    }
    let answer = hit?.0.choose.to_lowercase();
    options
        .iter()
        .position(|option| option.to_lowercase().contains(&answer))
}

/// Whether `bytes` starts with an `@xxx@` colour tag.
fn is_tag(bytes: &[u8]) -> bool {
    bytes.get(..5).is_some_and(|tag| {
        tag[0] == b'@' && tag[4] == b'@' && tag[1..4].iter().all(u8::is_ascii_alphanumeric)
    })
}

/// The spoken lines flattened to one lowercase string: colour tags, `|`
/// and whitespace runs become one space between words.
#[derive(Default)]
struct Spoken {
    text: String,
    pending_space: bool,
}

impl Spoken {
    fn line(&mut self, line: &str) {
        if !self.text.is_empty() {
            self.pending_space = true;
        }
        let mut rest = line;
        while !rest.is_empty() {
            rest = self.token(rest);
        }
    }

    /// Consume one tag or character of `rest`; the remainder.
    fn token<'a>(&mut self, rest: &'a str) -> &'a str {
        if is_tag(rest.as_bytes()) {
            self.pending_space = true;
            return &rest[5..];
        }
        let character = rest.chars().next().expect("rest is not empty");
        if character == '|' || character.is_whitespace() {
            self.pending_space = true;
        } else {
            self.push(character);
        }
        &rest[character.len_utf8()..]
    }

    fn push(&mut self, character: char) {
        if self.pending_space && !self.text.is_empty() {
            self.text.push(' ');
        }
        self.pending_space = false;
        self.text.extend(character.to_lowercase());
    }
}

fn flatten_spoken_lines(lines: &[String]) -> String {
    let mut spoken = Spoken::default();
    for line in lines {
        spoken.line(line);
    }
    spoken.text
}
