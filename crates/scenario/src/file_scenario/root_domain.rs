//! The terminal domain of an open action root, and the dialogue, hint and
//! action readers the File checks use.

use api::snapshot::GameSnapshot;

use super::container::Container;

/// The terminal domain of an open action root, for [`FileCheck::observes`].
#[derive(Clone, Copy, Debug)]
pub enum RootDomain<'a> {
    /// A record of one of these item ids in this container.
    Items {
        container: Container,
        ids: &'a [i32],
    },
    /// This exact type-0 message.
    Message(&'a str),
}

pub(super) fn dialogue_check(
    open: Option<bool>,
    root: Option<i32>,
    continue_component: Option<i32>,
    lines: Option<&[String]>,
    options: Option<&[String]>,
    snapshot: &GameSnapshot,
) -> bool {
    let root_id = snapshot.modals().chat;
    let continue_id = snapshot.chat_continue_component_id();
    let observed_options = snapshot.chat_options();
    let observed_lines = snapshot.chat_modal_texts();
    let is_open = root_id != -1
        || continue_id != -1
        || !observed_options.is_empty()
        || !observed_lines.is_empty();

    open.is_none_or(|expected| expected == is_open)
        && root.is_none_or(|expected| expected == root_id)
        && continue_component.is_none_or(|expected| expected == continue_id)
        && lines.is_none_or(|expected| expected == observed_lines)
        && options.is_none_or(|expected| options_match(expected, observed_options))
}

fn options_match(expected: &[String], observed: &[api::snapshot::ChatOptionView]) -> bool {
    expected.len() == observed.len()
        && expected
            .iter()
            .zip(observed)
            .all(|(expected, observed)| expected == &observed.text)
}

fn hint_matches(
    hint: Option<&api::snapshot::HintTileView>,
    x: i32,
    z: i32,
    level: i32,
    radius: i32,
) -> bool {
    hint.is_some_and(|hint| {
        hint.level == level && (hint.x - x).abs().max((hint.z - z).abs()) <= radius
    })
}

pub(super) fn hint_check(x: i32, z: i32, level: i32, radius: i32, snapshot: &GameSnapshot) -> bool {
    hint_matches(snapshot.hint_tile(), x, z, level, radius)
}

pub(super) fn action_matches(actual: &str, expected: &str) -> bool {
    let actual = actual.trim();
    let expected = expected.trim();
    actual
        .get(..expected.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(expected))
}

pub(super) fn has_action<'a>(mut actions: impl Iterator<Item = &'a str>, expected: &str) -> bool {
    actions.any(|actual| action_matches(actual, expected))
}
