use crate::snapshot::LocView;

fn eq_ignore_case(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.chars()
            .flat_map(char::to_lowercase)
            .eq(b.chars().flat_map(char::to_lowercase))
    }
}

/// Whether a menu label is a usable action: non-empty after trimming and
/// not the "hidden" slot (the m8aq `usable`).
fn usable(action: Option<&str>) -> bool {
    match action {
        None => false,
        Some(a) => {
            let trimmed = a.trim();
            !trimmed.is_empty() && !eq_ignore_case(trimmed, "hidden")
        }
    }
}

/// Case- and whitespace-insensitive label equality (the m8aq `matches`
/// string arm; the `Regex` arm is deferred).
fn matches(action: &str, wanted: &str) -> bool {
    eq_ignore_case(action.trim(), wanted.trim())
}

/// Whether one menu label entry is the given action, case-insensitively.
fn action_label_eq(action: &Option<String>, label: &str) -> bool {
    action
        .as_deref()
        .is_some_and(|actual| actual.eq_ignore_ascii_case(label))
}
/// Resolve `action` to the 1-based operation slot whose menu label
/// matches, scanning in menu order up to [`MAX_OPERATIONS`].
pub fn operation_of(target: &super::wire::OpTarget<'_>, action: &str) -> Option<i32> {
    let actions = target.actions();
    let limit = actions.len().min(super::opcodes::MAX_OPERATIONS as usize);
    for index in 0..limit {
        let candidate = actions.get(index).and_then(|a| a.as_deref());
        if usable(candidate) && matches(candidate.unwrap_or_default(), action) {
            return Some(index as i32 + 1);
        }
    }
    None
}

/// Whether `operation` addresses a usable menu slot of the target.
pub fn offers_operation(target: &super::wire::OpTarget<'_>, operation: i32) -> bool {
    if !(1..=super::opcodes::MAX_OPERATIONS).contains(&operation) {
        return false;
    }
    usable(
        target
            .actions()
            .get((operation - 1) as usize)
            .and_then(|a| a.as_deref()),
    )
}

/// Whether a loc carries the given action label, case-insensitively.
pub(crate) fn loc_has_action(loc: &LocView, label: &str) -> bool {
    loc.actions
        .iter()
        .any(|action| action_label_eq(action, label))
}

/// Whether a loc's display name equals `name`, case-insensitively.
pub(crate) fn loc_name_is(loc: &LocView, name: &str) -> bool {
    loc.name
        .as_deref()
        .is_some_and(|actual| actual.eq_ignore_ascii_case(name))
}
