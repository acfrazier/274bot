use super::*;

fn page(lines: &[&str]) -> Step {
    Step::Page {
        speaker: Speaker::Npc,
        lines: lines.iter().map(|line| Arc::from(*line)).collect(),
        source: Arc::from("fixture.rs2:1"),
    }
}

fn choice(options: &[&str], pick: u8) -> Step {
    Step::Choice {
        options: options.iter().map(|option| Arc::from(*option)).collect(),
        pick,
        source: Arc::from("fixture.rs2:2"),
    }
}

fn answer(steps: Vec<Step>, writes: &[(&str, Option<i32>)]) -> Answer {
    Answer {
        steps: steps.into(),
        writes: writes
            .iter()
            .map(|(varp, value)| Write {
                varp: Arc::from(*varp),
                value: *value,
                source: Arc::from("fixture.rs2:4"),
            })
            .collect(),
        when: Arc::from([]),
        unless: Arc::from([]),
        then: Then::ClickAgain,
    }
}

fn row_of(answers: Vec<Answer>) -> CrossingDialogue {
    CrossingDialogue {
        loc: Arc::from("gate"),
        loc_id: 7,
        op: 1,
        source: Arc::from("fixture.rs2:3-5"),
        when: Arc::from([]),
        unless: Arc::from([]),
        answers: answers.into(),
    }
}

fn row(steps: Vec<Step>) -> CrossingDialogue {
    row_of(vec![answer(steps, &[])])
}

fn live(options: &[&str]) -> Vec<ChatOptionView> {
    options
        .iter()
        .enumerate()
        .map(|(index, text)| ChatOptionView {
            component_id: index as i32,
            text: (*text).to_owned(),
        })
        .collect()
}

fn prefer(fragments: &[&str]) -> Vec<Arc<str>> {
    fragments
        .iter()
        .map(|fragment| Arc::from(*fragment))
        .collect()
}

/// Two answers both let a generic gate through on the next click.
fn two_answers() -> CrossingDialogue {
    let options = ["Sorry, I'm a bit busy.", "OK then."];
    row_of(vec![
        answer(
            vec![
                page(&["Could you help?"]),
                choice(&options, 0),
                page(&["Oh, OK."]),
            ],
            &[("gate_help", Some(1))],
        ),
        answer(
            vec![
                page(&["Could you help?"]),
                choice(&options, 1),
                page(&["Thanks again!"]),
            ],
            &[("gate_help", Some(2))],
        ),
    ])
}

#[test]
fn the_generated_wire_shape_decodes() {
    let json = r#"{"rows":[{"loc":"gate","loc_id":7,"op":1,"source":"gate.rs2:3-5",
        "when":[{"varp":{"name":"asked","op":"=","value":0}},{"side":{"axis":"z","op":"<"}},
                {"npc_near":{"npc":"keeper","npc_id":5,"radius":4}},
                {"membership":{"members":true}},{"axis_match":{"matches":false}}],
        "unless":[[{"varp":{"name":"barred","op":">=","value":3}}]],
        "answers":[{
            "steps":[{"page":{"speaker":"npc","lines":["Hello."],"source":"keeper.rs2:1"}},
                     {"choice":{"options":["No.","Yes."],"pick":1,"source":"keeper.rs2:2"}}],
            "writes":[{"varp":"asked","value":2,"source":"keeper.rs2:3"}],
            "when":[{"varp":{"name":"rank","op":">=","value":2}}],
            "unless":[],
            "then":"click_again"}]}],"rejected":[{"handler":"x","at":"y:1","reason":"z"}]}"#;
    let facts: CrossingDialogueFacts = serde_json::from_str(json).expect("wire shape decodes");
    facts.validate().expect("row is playable");
    let rows = facts.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].when.len(), 5);
    assert_eq!(
        rows[0].when[0],
        Condition::Varp {
            name: Arc::from("asked"),
            op: Compare::Equal,
            value: 0
        }
    );
    assert_eq!(rows[0].when[3], Condition::Membership { members: true });
    assert_eq!(rows[0].when[4], Condition::AxisMatch { matches: false });
    assert!(rows[0].is_for(7, 1) && !rows[0].is_for(7, 2) && !rows[0].is_for(8, 1));
    let [only] = &rows[0].answers[..] else {
        panic!("one answer");
    };
    assert_eq!(only.then.extra_clicks(), 1);
    assert_eq!(only.writes[0].varp.as_ref(), "asked");
    assert_eq!(only.writes[0].value, Some(2));
    assert_eq!(
        only.when[0],
        Condition::Varp {
            name: Arc::from("rank"),
            op: Compare::GreaterEqual,
            value: 2
        }
    );
    assert_eq!(Then::Crosses.extra_clicks(), 0);
}

#[test]
fn an_unplayable_row_is_a_decode_error() {
    let facts = |steps: Vec<Step>| CrossingDialogueFacts {
        rows: Arc::from([row(steps)]),
    };
    assert!(facts(vec![]).validate().is_err());
    assert!(facts(vec![page(&[])]).validate().is_err());
    assert!(facts(vec![choice(&["Only"], 0)]).validate().is_err());
    assert!(facts(vec![choice(&["No", "Yes"], 2)]).validate().is_err());
    assert!(facts(vec![choice(&["No", "Yes"], 1)]).validate().is_ok());
    // A row with no answer, or more answers than the choice bit set holds, cannot be played.
    let rows = |answers: Vec<Answer>| CrossingDialogueFacts {
        rows: Arc::from([row_of(answers)]),
    };
    assert!(rows(vec![]).validate().is_err());
    let many = (0..=MAX_ANSWERS)
        .map(|_| answer(vec![page(&["Hi."])], &[]))
        .collect();
    assert!(rows(many).validate().is_err());
}

#[test]
fn the_answer_is_found_only_on_the_dialogues_own_choice_page() {
    let dialogue = row(vec![
        page(&["Could you help?"]),
        choice(&["Sorry, I'm busy.", "OK then."], 1),
        page(&["Thanks again!"]),
    ]);
    let only = &dialogue.answers[0];
    // Case, spacing and a closing full stop do not matter; the order is the page's order.
    assert_eq!(
        only.answer(&live(&["sorry, i'm busy", " OK then "])),
        Some(2)
    );
    // Another page, a reordered page or an extra option fails closed.
    assert_eq!(only.answer(&live(&["Yes", "No"])), None);
    assert_eq!(only.answer(&live(&["OK then.", "Sorry, I'm busy."])), None);
    assert_eq!(
        only.answer(&live(&["Sorry, I'm busy.", "OK then.", "Maybe."])),
        None
    );
}

#[test]
fn pages_are_recognised_by_their_visible_lines() {
    let dialogue = row(vec![
        page(&["Could you help me lift these boxes?", "They are heavy!"]),
        choice(&["No.", "Yes."], 1),
        page(&["Thanks again friend!"]),
    ]);
    let only = &dialogue.answers[0];
    assert!(only.shows_page(&["Could you help me lift these boxes?"]));
    assert!(only.shows_page(&["xx", "They are heavy!"]));
    assert!(!only.shows_page(&["Something else."]));
    assert!(only.shows_last_page(&["Thanks again friend!"]));
    assert!(!only.shows_last_page(&["They are heavy!"]));
    assert!(!only.ends_with_choice());
    assert!(row(vec![page(&["Hi."]), choice(&["No.", "Yes."], 0)]).answers[0].ends_with_choice());
}

#[test]
fn one_answer_is_taken_without_a_preference() {
    let dialogue = row(vec![page(&["Hi."]), choice(&["No.", "Yes."], 1)]);
    let taken = dialogue.answer_for(&[]).expect("the only answer");
    assert_eq!(taken.answer(&live(&["No.", "Yes."])), Some(2));
}

#[test]
fn several_answers_need_the_callers_choice_and_the_error_names_them() {
    let dialogue = two_answers();
    let error = dialogue.answer_for(&[]).expect_err("no preference");
    assert_eq!(error.count, 2);
    assert_eq!((error.loc_id, error.op), (7, 1));
    assert_eq!(error.at.as_ref(), "fixture.rs2:3-5");
    assert_eq!(
        error.answers.as_ref(),
        "\"Sorry, I'm a bit busy.\" (writes gate_help = 1); \"OK then.\" (writes gate_help = 2)"
    );
    // A preference that names no answer's option is no choice either.
    assert_eq!(
        dialogue
            .answer_for(&prefer(&["Something unrelated"]))
            .expect_err("unrelated")
            .count,
        2
    );
}

#[test]
fn the_callers_preference_picks_by_option_text_in_order() {
    let dialogue = two_answers();
    let options = live(&["Sorry, I'm a bit busy.", "OK then."]);
    let helped = dialogue.answer_for(&prefer(&["ok then"])).expect("named");
    assert_eq!(helped.answer(&options), Some(2));
    assert_eq!(helped.writes[0].value, Some(2));
    let refused = dialogue
        .answer_for(&prefer(&["a bit busy"]))
        .expect("named");
    assert_eq!(refused.answer(&options), Some(1));
    // Fragments of other dialogues are skipped; the first fragment that names an answer decides.
    let skipped = dialogue
        .answer_for(&prefer(&["Ok, thanks.", "OK then.", "busy"]))
        .expect("the second fragment names one");
    assert_eq!(skipped.answer(&options), Some(2));
    // A fragment that names both options leaves both: the next fragment narrows.
    let narrowed = dialogue
        .answer_for(&prefer(&[".", "Sorry"]))
        .expect("narrowed by the second fragment");
    assert_eq!(narrowed.answer(&options), Some(1));
    assert!(dialogue.answer_for(&prefer(&["."])).is_err());
}
