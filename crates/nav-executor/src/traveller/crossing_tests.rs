use super::*;

fn continued(loc_id: i32, options: &mut TravelOptions<'_>, pages: &[&str]) -> Vec<i32> {
    let edge = TransportEdge {
        loc_id,
        option: 1,
        ..chance_dialogue_edge()
    };
    let (mut run, _) = npc_run(20, &edge);
    let mut driver = RecordingDriver::default();
    let mut hop = npc_hop(&edge, 1);
    for (index, &text) in pages.iter().enumerate() {
        let component = 101 + index as i32;
        let mut snapshot = ready_snapshot(2 + index as u32, edge.at);
        snapshot.seed_main_modal(-1, vec![chat_widget(100, component, 6)]);
        snapshot.seed_chat_modal(100, vec![text.to_owned()]);
        snapshot.seed_chat_options(Vec::new(), component);
        assert!(run
            .drive_hop_dialogue(&mut driver, &snapshot, &mut hop, &edge, options)
            .is_none());
    }
    driver.native_dispatches
}

#[test]
fn guidor_without_a_catalog_row_only_continues_the_search() {
    let pages = [
        "Unrelated dialogue.",
        "Halt. I need to conduct a search on you.",
        "You may now pass.",
    ];
    let mut options = TravelOptions::default();
    assert_eq!(continued(2050, &mut options, &pages), [102, 103]);
    options.crossing_dialogues = Some(chance_dialogue_rows());
    assert_eq!(continued(2050, &mut options, &pages), [102, 103]);
    assert!(continued(2051, &mut options, &pages).is_empty());
    if api::test_support::game_data_available() {
        let data = api::game_data::for_revision(api::ClientRevision::R274).expect("274 data");
        options.crossing_dialogues = data.crossing_dialogues();
        assert_eq!(continued(2050, &mut options, &pages), [102, 103]);
    }
}

#[test]
fn catalog_crossings_continue_refusal_pages_outside_the_success_answer() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(api::ClientRevision::R289).expect("289 data");
    let mut options = TravelOptions {
        crossing_dialogues: data.crossing_dialogues(),
        ..TravelOptions::default()
    };
    for loc_id in [2050, 2051] {
        let pages = ["Another guard page.", "You may now pass."];
        assert_eq!(continued(loc_id, &mut options, &pages), [101, 102]);
    }
    let refusal = ["Halt, human!", "What?, why?"];
    assert_eq!(continued(190, &mut options, &refusal), [101, 102]);
}
