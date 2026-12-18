//! Own test binary (it installs a counting global allocator): the settings
//! popup's save notice costs a drawn frame no allocation, whatever it says.
use api::test_support::CountingAllocator;
use frontend_core::nav_prefs::NavWalk;

use frontend_core::SettingsDraft;
use frontend_core::{FormNotice, MapBakeChoice, NavPreference, Setting, WalkGlobals};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Widget;
use tui::settings::{SettingsPane, SettingsRow, SettingsState};
use tui::SettingFeedback;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn events() -> usize {
    CountingAllocator::events()
}

/// Allocation events of one draw of the open popup with `notice`, and the
/// screen it drew.
fn draw(notice: Option<&FormNotice>, area: Rect) -> (usize, Buffer) {
    let settings = SettingsDraft::default();
    let mut nav = WalkGlobals::default();
    let mut bake = MapBakeChoice::Ask;
    let mut state = SettingsState {
        open: true,
        ..Default::default()
    };
    let mut pane = SettingsPane::new(&settings, &mut nav, &mut bake, &mut state);
    pane.notice = notice;
    let mut buf = Buffer::empty(area);
    let before = events();
    pane.render(area, &mut buf);
    (events() - before, buf)
}

fn screen(buf: &Buffer) -> String {
    buf.content().iter().map(|cell| cell.symbol()).collect()
}

#[test]
fn a_notice_adds_no_allocation_to_a_drawn_frame() {
    let long = format!(
        "random: {}",
        "vault write failed: permission denied ".repeat(4)
    );
    let notices = [
        FormNotice::refused("settings: random: no profile alice"),
        FormNotice::failed("random: Permission denied (os error 13)"),
        FormNotice::failed(long),
        FormNotice::saved("Saved alice."),
    ];
    for (w, h) in [(80, 24), (120, 40)] {
        let area = Rect::new(0, 0, w, h);
        let (baseline, plain) = draw(None, area);
        assert!(!screen(&plain).contains("alice"), "{w}x{h}");
        for notice in &notices {
            let (with, drawn) = draw(Some(notice), area);
            assert!(
                screen(&drawn).contains("Saved alice.") || screen(&drawn).contains("random: "),
                "{w}x{h}: the notice is drawn: {notice:?}"
            );
            assert_eq!(
                with, baseline,
                "{w}x{h}: {notice:?} costs the frame allocations"
            );
        }
    }
}

/// Allocation events of one draw of the open popup with the saved
/// settings' `feedback` beside their rows,
/// with the teleport row selected.
fn draw_feedback(feedback: &[(Setting, SettingFeedback)], area: Rect) -> (usize, Buffer) {
    let settings = SettingsDraft::default();
    let mut nav = WalkGlobals::default();
    let mut bake = MapBakeChoice::Ask;
    let mut state = SettingsState {
        open: true,
        row: SettingsRow::Teleports,
        ..Default::default()
    };
    let mut pane = SettingsPane::new(&settings, &mut nav, &mut bake, &mut state);
    pane.feedback = feedback;
    let mut buf = Buffer::empty(area);
    let before = events();
    pane.render(area, &mut buf);
    (events() - before, buf)
}

/// A saved setting that is pending or failed adds no allocation to a drawn
/// frame: its state is drawn from the retained feedback in place, after the
/// row's text, however long it is. The
/// selected setting's failure is drawn to its end, or the frame says that
/// more of it is below (Down scrolls to it).
#[test]
fn a_pending_or_failed_setting_adds_no_allocation_to_a_drawn_frame() {
    let long = format!(
        "Not saved: preferences at /home/someone/.274bot/preferences.json: {}(end)",
        "the store is busy; try again later ".repeat(5)
    );
    let teleports = Setting::Nav(NavPreference::Walk(NavWalk::AllowTeleports));
    let bake = Setting::MapBake;
    let none: Vec<(Setting, SettingFeedback)> = Vec::new();
    let pending = vec![
        (teleports, SettingFeedback::Pending),
        (bake, SettingFeedback::Pending),
    ];
    let failed = vec![
        (
            teleports,
            SettingFeedback::Failed(long.replace("(end)", "(teleports end)")),
        ),
        (bake, SettingFeedback::Failed("Not saved: busy".into())),
    ];
    for (w, h) in [(80, 24), (120, 40)] {
        let area = Rect::new(0, 0, w, h);
        let (baseline, plain) = draw_feedback(&none, area);
        assert!(!screen(&plain).contains("saving…"), "{w}x{h}");
        for (label, feedback) in [("pending", &pending), ("failed", &failed)] {
            for _ in 0..3 {
                let (with, drawn) = draw_feedback(feedback, area);
                let shown = screen(&drawn);
                match label {
                    "pending" => assert!(shown.contains("saving…"), "{w}x{h}: {shown}"),
                    _ => assert!(
                        shown.contains("Not saved:")
                            && (shown.contains("(teleports end)")
                                || shown.contains("more of this setting below (Down)")),
                        "{w}x{h}: the failure is drawn to its end or says more is below: {shown}"
                    ),
                }
                assert_eq!(
                    with, baseline,
                    "{w}x{h}: {label} feedback costs the frame allocations"
                );
            }
        }
    }
}

/// The Danger routing row (selected, so its line paints) costs a drawn frame
/// the same allocations at both levels, and each level paints its label.
#[test]
fn danger_routing_levels_cost_the_same_allocations_to_draw() {
    use frontend_core::{danger_routing_tooltip, DANGER_ROUTING_LEVELS};
    assert_eq!(
        WalkGlobals::default().danger_level(),
        frontend_core::DangerLevel::Always
    );
    let mut counts = Vec::new();
    for level in DANGER_ROUTING_LEVELS {
        let area = Rect::new(0, 0, 120, 40);
        let settings = SettingsDraft::default();
        let mut nav = WalkGlobals::default().with_danger_level(level);
        let mut bake = MapBakeChoice::Ask;
        let mut state = SettingsState {
            open: true,
            row: SettingsRow::DangerZones,
            ..Default::default()
        };
        let pane = SettingsPane::new(&settings, &mut nav, &mut bake, &mut state);
        let mut buf = Buffer::empty(area);
        let before = events();
        pane.render(area, &mut buf);
        counts.push(events() - before);
        let shown = screen(&buf);
        assert!(shown.contains(&format!("Danger routing: {}", level.label())));
        assert!(shown.contains(&danger_routing_tooltip(level)[..20]));
    }
    let baseline = counts[0];
    for (level, count) in DANGER_ROUTING_LEVELS.into_iter().zip(counts) {
        assert_eq!(count, baseline, "allocations at Never and {level:?}");
    }
}
