//! Exercise the generic executor for loc operations whose handlers play a dialogue instead of crossing.

use super::*;
use api::crossing_dialogue::{Answer, CrossingDialogue, Speaker, Step, Then, Write};
use client::config::if_type::ComponentType;
use client::config::{IfType, IfTypeMut};
use client::io::ServerProt;

const GATE_LOC: i32 = 7_000;
const LAST_PAGE: &str = "Done, thanks.";

fn plant_text_page(c: &mut Client, text: &str) {
    let root = 100;
    plant_continue_dialog(c);
    c.set_iface(
        102,
        IfType {
            id: 102,
            layer_id: root,
            r#type: ComponentType::TYPE_TEXT,
            ..Default::default()
        },
    );
    c.set_iface_mut(
        102,
        IfTypeMut {
            text: text.into(),
            ..Default::default()
        },
    );
    c.set_iface(
        root as usize,
        IfType {
            id: root,
            layer_id: root,
            children: Some(vec![101, 102]),
            ..Default::default()
        },
    );
    c.bump_gens(ServerProt::IF_OPENCHAT);
}

fn page(lines: &[&str]) -> Step {
    Step::Page {
        speaker: Speaker::Npc,
        lines: lines.iter().map(|line| Arc::from(*line)).collect(),
        source: Arc::from("fixture.rs2:1"),
    }
}

fn answer(pick: u8, then: Then) -> Answer {
    Answer {
        steps: Arc::from([
            page(&["Hello there."]),
            page(&["Will you help?"]),
            Step::Choice {
                options: Arc::from([Arc::from("No, sorry."), Arc::from("Yes.")]),
                pick,
                source: Arc::from("fixture.rs2:2"),
            },
            page(&[LAST_PAGE]),
        ]),
        writes: Arc::from([Write {
            varp: Arc::from("fixture_help"),
            value: Some(i32::from(pick) + 1),
            source: Arc::from("fixture.rs2:4"),
        }]),
        when: Arc::from([]),
        unless: Arc::from([]),
        then,
    }
}

fn row_of(answers: Vec<Answer>) -> CrossingDialogue {
    CrossingDialogue {
        loc: Arc::from("fixture_gate"),
        loc_id: GATE_LOC,
        op: 1,
        source: Arc::from("fixture.rs2:3-5"),
        when: Arc::from([]),
        unless: Arc::from([]),
        answers: Arc::from(answers),
    }
}

fn row() -> CrossingDialogue {
    row_of(vec![answer(1, Then::ClickAgain)])
}

fn two_answers() -> CrossingDialogue {
    row_of(vec![
        answer(0, Then::ClickAgain),
        answer(1, Then::ClickAgain),
    ])
}

fn gate_edge() -> TransportEdge {
    TransportEdge {
        kind: TransportKind::Ladder,
        loc_id: GATE_LOC,
        consumed_req: Vec::new(),
        ..shantay_edge()
    }
}

fn options_with(rows: Vec<CrossingDialogue>) -> TravelOptions<'static> {
    TravelOptions {
        crossing_dialogues: Some(Arc::from(rows)),
        ..TravelOptions::default()
    }
}

fn route_over(edge: TransportEdge) -> Route {
    Route {
        dest: edge.to,
        legs: vec![Leg::Transport {
            edge: Box::new(edge),
        }],
        ticks: 1.0,
    }
}

fn scene() -> (Client, GameSnapshot, FollowRec) {
    let mut c = scene_client();
    plant_loc(&mut c, GATE_LOC, "Gate", "Open", 1, 1);
    let snap = snap_at(&mut c, 0, 1);
    let rec = FollowRec {
        route: Some((0, 1)),
        ..FollowRec::default()
    };
    (c, snap, rec)
}

fn play_answer(
    answer: &Answer,
    c: &mut Client,
    snap: &mut GameSnapshot,
    rec: &mut FollowRec,
    mut poll: impl FnMut(&mut Client, &mut GameSnapshot, &mut FollowRec) -> Option<TravelOutcome>,
) {
    for step in answer.steps.iter() {
        match step {
            Step::Page { lines, .. } => {
                let text: Vec<&str> = lines.iter().map(AsRef::as_ref).collect();
                plant_text_page(c, &text.join(" "));
            }
            Step::Choice { options, .. } => {
                let texts: Vec<&str> = options.iter().map(AsRef::as_ref).collect();
                plant_choice_dialog(c, &texts);
            }
        }
        assert!(poll(c, snap, rec).is_none());
    }
}

#[test]
fn crossing_dialogue_is_answered_and_the_loc_is_clicked_again_only_after_close() {
    let (mut c, mut snap, mut rec) = scene();
    let mut t = Traveller::new();
    let edge = gate_edge();
    let to = edge.to;
    let route = route_over(edge);
    let dialogue = row();
    let mut options = options_with(vec![dialogue.clone()]);
    let mut poll = |c: &mut Client, snap: &mut GameSnapshot, rec: &mut FollowRec| {
        bump_rebuild(c, snap);
        t.follow(rec, snap, route.clone(), &mut options)
    };

    assert!(poll(&mut c, &mut snap, &mut rec).is_none());
    assert_eq!(rec.loc_ops, 1);
    play_answer(&dialogue.answers[0], &mut c, &mut snap, &mut rec, &mut poll);
    assert_eq!(rec.pause_buttons, 3);
    assert_eq!(rec.if_button_components, vec![102]);
    assert_eq!(rec.loc_ops, 1);

    c.chat_modal_id = -1;
    assert!(poll(&mut c, &mut snap, &mut rec).is_none());
    assert!(poll(&mut c, &mut snap, &mut rec).is_none());
    assert_eq!(rec.loc_ops, 2);

    plant_player(&mut c, 0, 10);
    match poll(&mut c, &mut snap, &mut rec) {
        Some(TravelOutcome::Arrived { at }) => assert_eq!(at, to),
        other => panic!("expected Arrived, got {other:?}"),
    }
    assert_eq!(rec.loc_ops, 2);
}

#[test]
fn crossing_dialogue_click_again_is_bounded_by_the_selected_answer() {
    let (mut c, mut snap, mut rec) = scene();
    let mut t = Traveller::new();
    let route = route_over(gate_edge());
    let mut options = options_with(vec![row()]);
    for _ in 0..4 {
        plant_text_page(&mut c, LAST_PAGE);
        bump_rebuild(&mut c, &mut snap);
        let _ = t.follow(&mut rec, &snap, route.clone(), &mut options);
        c.chat_modal_id = -1;
        for _ in 0..3 {
            bump_rebuild(&mut c, &mut snap);
            let _ = t.follow(&mut rec, &snap, route.clone(), &mut options);
        }
    }
    assert_eq!(
        rec.loc_ops, 2,
        "one initial click plus the answer's one extra click"
    );
}

#[test]
fn an_answer_that_crosses_in_the_same_click_gets_no_extra_click() {
    let (mut c, mut snap, mut rec) = scene();
    let mut t = Traveller::new();
    let route = route_over(gate_edge());
    let mut options = options_with(vec![row_of(vec![answer(1, Then::Crosses)])]);
    for _ in 0..2 {
        plant_text_page(&mut c, LAST_PAGE);
        bump_rebuild(&mut c, &mut snap);
        let _ = t.follow(&mut rec, &snap, route.clone(), &mut options);
        c.chat_modal_id = -1;
        for _ in 0..3 {
            bump_rebuild(&mut c, &mut snap);
            let _ = t.follow(&mut rec, &snap, route.clone(), &mut options);
        }
    }
    assert_eq!(rec.loc_ops, 1, "a same-click answer is never clicked again");
}

#[test]
fn an_ambiguous_row_fails_closed_unless_the_caller_preference_selects_an_answer() {
    let (mut c, mut snap, mut rec) = scene();
    let mut t = Traveller::new();
    let route = route_over(gate_edge());
    let mut options = options_with(vec![two_answers()]);
    assert!(t
        .follow(&mut rec, &snap, route.clone(), &mut options)
        .is_none());
    assert_eq!(rec.loc_ops, 1);
    plant_text_page(&mut c, "Hello there.");
    bump_rebuild(&mut c, &mut snap);
    match t.follow(&mut rec, &snap, route, &mut options) {
        Some(TravelOutcome::Blocked { why, .. }) => {
            let BlockedWhy::AmbiguousCrossingDialogue(ambiguous) = &why else {
                panic!("expected ambiguity, got {why:?}");
            };
            assert_eq!(ambiguous.count, 2);
            let text = why.to_string();
            assert!(
                text.contains("\"No, sorry.\" (writes fixture_help = 1)")
                    && text.contains("\"Yes.\" (writes fixture_help = 2)"),
                "{text}"
            );
        }
        other => panic!("expected Blocked, got {other:?}"),
    }
    assert!(rec.if_button_components.is_empty());
    assert_eq!(rec.pause_buttons, 0);

    for (fragment, button, selected) in [("yes", 102, 1), ("no, sorry", 101, 0)] {
        let (mut c, mut snap, mut rec) = scene();
        let mut t = Traveller::new();
        let route = route_over(gate_edge());
        let dialogue = two_answers();
        let mut options = TravelOptions {
            crossing_dialogue_prefer: Some(Arc::new(Box::from([
                Arc::from("Ok, thanks."),
                Arc::from(fragment),
            ]))),
            ..options_with(vec![dialogue.clone()])
        };
        let mut poll = |c: &mut Client, snap: &mut GameSnapshot, rec: &mut FollowRec| {
            bump_rebuild(c, snap);
            t.follow(rec, snap, route.clone(), &mut options)
        };
        assert!(poll(&mut c, &mut snap, &mut rec).is_none());
        play_answer(
            &dialogue.answers[selected],
            &mut c,
            &mut snap,
            &mut rec,
            &mut poll,
        );
        assert_eq!(rec.if_button_components, vec![button]);
        c.chat_modal_id = -1;
        assert!(poll(&mut c, &mut snap, &mut rec).is_none());
        assert!(poll(&mut c, &mut snap, &mut rec).is_none());
        assert_eq!(rec.loc_ops, 2);
    }
}

#[test]
fn an_unrecognized_choice_fails_closed_and_a_nonmatching_row_is_left_alone() {
    let (mut c, mut snap, mut rec) = scene();
    let mut t = Traveller::new();
    let route = route_over(gate_edge());
    let mut options = options_with(vec![row()]);
    assert!(t
        .follow(&mut rec, &snap, route.clone(), &mut options)
        .is_none());
    plant_choice_dialog(&mut c, &["Yes.", "No, sorry."]);
    bump_rebuild(&mut c, &mut snap);
    match t.follow(&mut rec, &snap, route, &mut options) {
        Some(TravelOutcome::Blocked { why, .. }) => {
            assert_eq!(why, BlockedWhy::UnrecognizedJourneyDialogue);
        }
        other => panic!("expected Blocked, got {other:?}"),
    }
    assert!(rec.if_button_components.is_empty());

    let (mut c, mut snap, mut rec) = scene();
    let mut t = Traveller::new();
    let route = route_over(gate_edge());
    let mut other = row();
    other.op = 2;
    let mut options = options_with(vec![other]);
    assert!(t
        .follow(&mut rec, &snap, route.clone(), &mut options)
        .is_none());
    plant_text_page(&mut c, "Hello there.");
    bump_rebuild(&mut c, &mut snap);
    assert!(t.follow(&mut rec, &snap, route, &mut options).is_none());
    assert_eq!(rec.pause_buttons, 0);
}

#[test]
fn a_dialogue_after_a_completed_crossing_is_not_clicked_again() {
    let (mut c, mut snap, mut rec) = scene();
    let mut t = Traveller::new();
    let edge = gate_edge();
    let to = edge.to;
    let route = route_over(edge);
    let mut options = options_with(vec![row()]);
    assert!(t
        .follow(&mut rec, &snap, route.clone(), &mut options)
        .is_none());
    assert_eq!(rec.loc_ops, 1);
    plant_player(&mut c, 0, 10);
    plant_text_page(&mut c, LAST_PAGE);
    bump_rebuild(&mut c, &mut snap);
    c.chat_modal_id = -1;
    bump_rebuild(&mut c, &mut snap);
    match t.follow(&mut rec, &snap, route, &mut options) {
        Some(TravelOutcome::Arrived { at }) => assert_eq!(at, to),
        other => panic!("expected Arrived, got {other:?}"),
    }
    assert_eq!(rec.loc_ops, 1);
}
