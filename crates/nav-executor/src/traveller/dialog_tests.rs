use super::*;

fn options(labels: &[&str]) -> Vec<api::snapshot::ChatOptionView> {
    labels
        .iter()
        .enumerate()
        .map(|(i, text)| api::snapshot::ChatOptionView {
            component_id: i as i32 + 1,
            text: (*text).to_owned(),
        })
        .collect()
}

#[test]
fn chat_key_streams_equal_to_materialized() {
    let opts = options(&["Yes please.", "No thank you."]);
    let key = PageKeyRef::Chat(&opts);
    assert!(key.matches("Yes please.\nNo thank you."));
    assert_eq!(key.materialize(), "Yes please.\nNo thank you.");
}

#[test]
fn chat_key_rejects_separator_and_cross_page_differences() {
    let opts = options(&["Yes please.", "No thank you."]);
    let key = PageKeyRef::Chat(&opts);
    assert!(!key.matches("Yes please.No thank you."));
    assert!(!key.matches("Yes please.\nNo thank you.\nExtra"));
    assert!(!key.matches("Yes please."));
    assert!(!key.matches("Yes please.\nNo thanks."));
    assert!(!key.matches("No thank you.\nYes please."));
}

#[test]
fn chat_key_empty_matches_only_empty() {
    let opts = options(&[]);
    assert!(PageKeyRef::Chat(&opts).matches(""));
    assert!(!PageKeyRef::Chat(&opts).matches("\n"));
}

#[test]
fn chat_key_single_option_matches_exactly() {
    let opts = options(&["Yes please."]);
    assert!(PageKeyRef::Chat(&opts).matches("Yes please."));
    assert!(!PageKeyRef::Chat(&opts).matches("Yes please.\n"));
}

#[test]
fn glider_key_matches_only_its_component() {
    assert!(PageKeyRef::Glider(825).matches("if:825"));
    assert!(!PageKeyRef::Glider(825).matches("if:826"));
    assert!(!PageKeyRef::Glider(825).matches("if:82"));
    assert_eq!(PageKeyRef::Glider(825).materialize(), "if:825");
}
