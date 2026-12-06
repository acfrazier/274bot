//! Dialogue text and option matching.

pub(in crate::quester::families) fn text_matches(text: &str, fragment: &str) -> bool {
    !text.is_empty()
        && (fragment.is_empty()
            || text
                .as_bytes()
                .windows(fragment.len())
                .any(|part| part.eq_ignore_ascii_case(fragment.as_bytes())))
}

pub(in crate::quester::families) fn matching_option(
    options: &[api::snapshot::ChatOptionView],
    fragment: &str,
    strict: bool,
) -> Result<Option<usize>, ()> {
    let mut matches = options
        .iter()
        .enumerate()
        .filter(|(_, option)| text_matches(&option.text, fragment));
    let first = matches.next().map(|(index, _)| index);
    if strict && matches.next().is_some() {
        Err(())
    } else {
        Ok(first)
    }
}
