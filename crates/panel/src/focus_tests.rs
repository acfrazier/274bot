use frontend_core::ViewportResidency;

use super::{draw_for_slot, should_capture, should_draw, world_wanted_for_slot, Focus};

fn sample_focus(residency: ViewportResidency) -> Focus {
    let mut focus = Focus::with_residency(residency);
    focus.focused = Some("alice".to_owned());
    focus.renderer = true;
    focus.game_pane_open = true;
    focus.capture = true;
    focus.only_render_selected = false;
    focus.wall_open = true;
    focus.wall = vec!["alice".to_owned(), "bob".to_owned()];
    focus.renderer_by.insert("alice".to_owned(), true);
    focus.renderer_by.insert("bob".to_owned(), true);
    focus.renderer_by.insert("attached_peer".to_owned(), true);
    focus.renderer_by.insert("disabled_peer".to_owned(), false);
    focus
}

fn assert_draw_implies_world_wanted(focus: &Focus) {
    for slot in ["alice", "bob", "attached_peer", "disabled_peer", "stranger"] {
        assert!(
            !draw_for_slot(focus, slot) || world_wanted_for_slot(focus, slot),
            "draw must imply world_wanted for {slot}"
        );
    }
}

#[test]
fn headless_residency_suppresses_draw_world_and_capture_for_every_slot() {
    let focus = sample_focus(ViewportResidency::Headless);
    for slot in ["alice", "bob", "attached_peer", "disabled_peer", "stranger"] {
        assert!(!draw_for_slot(&focus, slot), "draw off for {slot}");
        assert!(
            !world_wanted_for_slot(&focus, slot),
            "world unwanted for {slot}"
        );
    }
    assert!(!should_draw(&focus));
    assert!(!should_capture(&focus));
}

#[test]
fn active_only_keeps_world_and_draw_solely_on_focused_open_slot() {
    let mut focus = sample_focus(ViewportResidency::ActiveOnly);
    assert!(draw_for_slot(&focus, "alice"));
    assert!(world_wanted_for_slot(&focus, "alice"));
    for background in ["bob", "attached_peer", "disabled_peer", "stranger"] {
        assert!(
            !draw_for_slot(&focus, background),
            "ActiveOnly suppresses background draw on {background}"
        );
        assert!(
            !world_wanted_for_slot(&focus, background),
            "ActiveOnly suppresses background world on {background}"
        );
    }
    assert_draw_implies_world_wanted(&focus);

    focus.focused = Some("bob".to_owned());
    assert!(!draw_for_slot(&focus, "alice"));
    assert!(!world_wanted_for_slot(&focus, "alice"));
    assert!(draw_for_slot(&focus, "bob"));
    assert!(world_wanted_for_slot(&focus, "bob"));

    focus.game_pane_open = false;
    assert!(!draw_for_slot(&focus, "bob"));
    assert!(!world_wanted_for_slot(&focus, "bob"));
}

#[test]
fn pinned_residency_retains_worlds_only_for_focused_open_wall_or_render_all() {
    let mut focus = sample_focus(ViewportResidency::Pinned);
    assert!(draw_for_slot(&focus, "alice"));
    assert!(world_wanted_for_slot(&focus, "alice"));
    assert!(draw_for_slot(&focus, "bob"));
    assert!(world_wanted_for_slot(&focus, "bob"));
    assert!(
        world_wanted_for_slot(&focus, "attached_peer"),
        "render-all (!only_render_selected) retains worlds for enabled slots"
    );
    assert!(!world_wanted_for_slot(&focus, "disabled_peer"));
    assert_draw_implies_world_wanted(&focus);

    focus.only_render_selected = true;
    assert!(!draw_for_slot(&focus, "bob"));
    assert!(
        world_wanted_for_slot(&focus, "bob"),
        "open wall keeps wall member World resident while dropping its Head"
    );
    assert!(
        !draw_for_slot(&focus, "attached_peer") && !world_wanted_for_slot(&focus, "attached_peer"),
        "attached background peer outside the wall must not retain World under only_render_selected"
    );
    assert!(!draw_for_slot(&focus, "disabled_peer"));
    assert!(!world_wanted_for_slot(&focus, "disabled_peer"));
    assert_draw_implies_world_wanted(&focus);

    focus.wall_open = false;
    assert!(
        !world_wanted_for_slot(&focus, "bob"),
        "closing the wall drops World on unfocused wall peers when only_render_selected is on"
    );
    assert!(
        !world_wanted_for_slot(&focus, "attached_peer"),
        "realistic attached peer with renderer_by=true drops World when wall is closed"
    );
    assert_draw_implies_world_wanted(&focus);

    focus.game_pane_open = false;
    assert!(!draw_for_slot(&focus, "alice"));
    assert!(
        world_wanted_for_slot(&focus, "alice"),
        "Pinned keeps focused slot world resident across pane close"
    );
    assert_draw_implies_world_wanted(&focus);
}
