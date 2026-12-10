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
    focus.renderer_by.insert("pinned_peer".to_owned(), true);
    focus.renderer_by.insert("disabled_peer".to_owned(), false);
    focus
}

#[test]
fn headless_residency_suppresses_draw_world_and_capture_for_every_slot() {
    let focus = sample_focus(ViewportResidency::Headless);
    for slot in ["alice", "bob", "pinned_peer", "disabled_peer", "stranger"] {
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
    for background in ["bob", "pinned_peer", "disabled_peer", "stranger"] {
        assert!(
            !draw_for_slot(&focus, background),
            "ActiveOnly suppresses background draw on {background}"
        );
        assert!(
            !world_wanted_for_slot(&focus, background),
            "ActiveOnly suppresses background world on {background}"
        );
    }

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
fn pinned_residency_retains_worlds_for_focused_wall_and_explicit_pins() {
    let mut focus = sample_focus(ViewportResidency::Pinned);
    assert!(draw_for_slot(&focus, "alice"));
    assert!(world_wanted_for_slot(&focus, "alice"));
    assert!(draw_for_slot(&focus, "bob"));
    assert!(world_wanted_for_slot(&focus, "bob"));

    focus.only_render_selected = true;
    assert!(
        !draw_for_slot(&focus, "pinned_peer"),
        "only_render_selected keeps unfocused pinned slot from growing a Head"
    );
    assert!(
        world_wanted_for_slot(&focus, "pinned_peer"),
        "Pinned keeps 3D World resident on explicit renderer_by pin"
    );
    assert!(!draw_for_slot(&focus, "disabled_peer"));
    assert!(!world_wanted_for_slot(&focus, "disabled_peer"));
    assert!(!draw_for_slot(&focus, "stranger"));
    assert!(!world_wanted_for_slot(&focus, "stranger"));

    focus.game_pane_open = false;
    assert!(!draw_for_slot(&focus, "alice"));
    assert!(
        world_wanted_for_slot(&focus, "alice"),
        "Pinned keeps focused slot world resident across pane close"
    );
}
