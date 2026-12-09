//! Tests of [`super`]: when the scope exists, and its target chips.

use super::*;
use crate::arrange::ViewMode;
use crate::tern::test_support::scene_app;

fn painted() -> (TuiApp, Viewport) {
    let mut app = scene_app();
    let mut viewport = Viewport::default();
    Viewport::gate(&mut app);
    assert!(viewport.update(&mut app), "the first frame is due at once");
    (app, viewport)
}

#[test]
fn a_ready_scene_in_3d_draws_and_asks_the_core_for_it() {
    let (app, viewport) = painted();
    assert_eq!(app.scene_demand().as_deref(), Some("bjorn"));
    let svg = viewport.svg().expect("the scope");
    assert!(svg.starts_with("<svg ") && svg.len() < crate::tern::svg_scene::LIMIT);
}

#[test]
fn the_simple_layout_and_a_hidden_view_ask_for_nothing_and_stroke_nothing() {
    for hide in [true, false] {
        let mut app = scene_app();
        if hide {
            app.look.simple_mode = true;
        } else {
            app.arrange.view_mode = ViewMode::Off;
        }
        let mut viewport = Viewport::default();
        Viewport::gate(&mut app);
        assert_eq!(app.scene_demand(), None);
        assert!(!viewport.update(&mut app));
        assert!(viewport.svg().is_none() && viewport.chips().is_empty());
    }
}

#[test]
fn leaving_3d_drops_the_scope_and_its_chips() {
    let (mut app, mut viewport) = painted();
    app.look.simple_mode = true;
    Viewport::gate(&mut app);
    assert!(!viewport.update(&mut app));
    assert!(viewport.svg().is_none());
    assert!(viewport.chips().is_empty() && viewport.hud().is_empty());
}

#[test]
fn chips_are_the_drawn_targets_with_their_exact_snapshot_actions() {
    let (app, viewport) = painted();
    let hans = viewport
        .chips()
        .iter()
        .find(|chip| chip.name == "Hans")
        .expect("Hans is drawn near the bot");
    assert_eq!(hans.primary, "Talk-to Hans");
    let labels: Vec<&str> = hans.rows.iter().map(|(_, label)| label.as_str()).collect();
    assert_eq!(
        labels[..3],
        ["Talk-to Hans", "Attack Hans", "Examine Hans"],
        "the entry's own actions in menu order, then the rest"
    );
    assert!(!labels.contains(&"Cancel"));
    let menu = app.menu_rows(Target::Entity(hans.target));
    for (index, label) in &hans.rows {
        assert_eq!(&menu[*index].label, label, "rows keep the minimenu's index");
    }
    assert!(viewport.chips().len() <= CHIPS);
}

#[test]
fn selecting_a_target_marks_it_and_says_its_first_action() {
    let (mut app, mut viewport) = painted();
    let before = viewport.svg().expect("svg").to_owned();
    let hans = viewport
        .chips()
        .iter()
        .find(|chip| chip.name == "Hans")
        .expect("Hans")
        .target;
    app.pick_target(Target::Entity(hans));
    assert!(
        viewport.update(&mut app),
        "a mark moved: the document is rebuilt"
    );
    let after = viewport.svg().expect("svg");
    assert_ne!(before, after);
    assert!(after.contains(r#"stroke-width="1.6""#), "the reticle");
    assert!(
        viewport.hud().starts_with("Talk-to Hans / "),
        "{:?}",
        viewport.hud()
    );
}
