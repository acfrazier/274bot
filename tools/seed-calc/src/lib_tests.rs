use super::*;

#[test]
fn revision_parser_accepts_only_289_and_377() {
    assert_eq!(Revision::parse("289"), Ok(Revision::R289));
    assert_eq!(Revision::parse("377"), Ok(Revision::R377));
    assert_eq!(Revision::default(), Revision::R289);
    for bad in ["274", "0", "378", "", "r377", "abc"] {
        assert!(
            Revision::parse(bad).is_err(),
            "expected revision {bad:?} to be rejected"
        );
    }
}

#[test]
fn combat_tables_select_distinct_289_and_377_datasets() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables_289 = combat_tables(Revision::R289).expect("revision 289 combat tables");
    assert_eq!(tables_289.selected().revision(), 289);
    assert!(
        tables_289
            .selected()
            .npc_by_config("slayer_rockslug")
            .is_none(),
        "revision 289 must not contain 377-only slayer NPCs"
    );

    let Some(tables_377) = combat_tables_or_skip(Revision::R377) else {
        return;
    };
    assert_eq!(tables_377.selected().revision(), 377);
    let rockslug = tables_377
        .selected()
        .npc_by_config("slayer_rockslug")
        .expect("revision 377 must contain slayer_rockslug");
    assert_eq!(rockslug.id, 1622);
}
