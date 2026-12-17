use crate::command::{DisplayCommand, PreferencesCommand};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use host::local_state::{LocalStateService, StateRoot};
use serde_json::json;

use crate::capacity::RenderPolicyLabel;
use crate::command::{DrawSwitch, OperatorCommand, RasterMode};
use crate::log::{LogScope, LogView};
use crate::prefs::{
    load_viewport_residency, UiPreferences, ViewportResidency, VIEWPORT_RESIDENCY_KEY,
};
use crate::setting::{Setting, SettingStatus};
use crate::surface::{SlotAttach, SlotSurface, SpawnProfile};
use crate::{DrawPolicy, DrawSettings, Models, OperatorSession, Targets};

static TEST_SEQ: AtomicUsize = AtomicUsize::new(0);
static PROCESS_LOG_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn scratch(label: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "274bot-viewport-residency-{label}-{}-{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch directory");
    dir
}

struct RecordingSurface {
    observed: Vec<ViewportResidency>,
    draw: Option<DrawPolicy>,
}

impl RecordingSurface {
    fn new() -> Self {
        Self {
            observed: Vec::new(),
            draw: None,
        }
    }

    fn ephemeral(initial: ViewportResidency) -> Self {
        Self {
            observed: vec![initial],
            draw: Some(DrawPolicy::new(DrawSettings {
                capture: true,
                sidecar_50: false,
                focused_50: true,
                persist: false,
            })),
        }
    }
}

impl SlotSurface for RecordingSurface {
    type Io = ();

    fn attach(
        &mut self,
        _name: &str,
        profile: &mut SpawnProfile<'_>,
        _retained: Option<()>,
    ) -> SlotAttach<()> {
        profile.set_raster(RasterMode::Off);
        SlotAttach::new((), None, None)
    }

    fn lifetime_reset(&mut self, _name: &str, _walk_was_armed: bool) {}

    fn released(&mut self, _name: &str) {}

    fn models(&mut self) -> Models<'_> {
        match self.draw.as_mut() {
            Some(draw) => Models::none().with_draw(draw),
            None => Models::none(),
        }
    }

    fn draw_changed(&mut self, _switch: DrawSwitch, _on: bool) {}

    fn residency_changed(&mut self, residency: ViewportResidency) {
        self.observed.push(residency);
    }
}

fn ready_session(
    label: &str,
) -> (
    OperatorSession<()>,
    Arc<LocalStateService>,
    UiPreferences,
    RecordingSurface,
) {
    let dir = scratch(label);
    let service = LocalStateService::open_process(StateRoot::new(dir.join("state")));
    let preferences = UiPreferences::of_service_for_test(&service);
    let mut session: OperatorSession<()> = OperatorSession::new();
    session.set_spawn_workers(false);
    session.bind_local_state(Arc::clone(&service));
    let _ = session.adopt_operator_preferences();
    let mut surface = RecordingSurface::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !preferences.ready() {
        let _ = preferences.reload();
        session.poll_preferences(&mut surface);
        assert!(
            Instant::now() < deadline,
            "preferences did not become ready"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    session.poll_preferences(&mut surface);
    (session, service, preferences, surface)
}

#[test]
fn viewport_residency_defaults_and_round_trips_preserving_legacy_saved_data() {
    assert_eq!(ViewportResidency::default(), ViewportResidency::ActiveOnly);

    for (variant, expected_wire) in [
        (ViewportResidency::ActiveOnly, "active_only"),
        (ViewportResidency::Pinned, "pinned"),
        (ViewportResidency::Headless, "headless"),
    ] {
        let value = serde_json::to_value(variant).expect("serialize");
        assert_eq!(value, json!(expected_wire));
        let decoded: ViewportResidency = serde_json::from_value(value).expect("deserialize");
        assert_eq!(decoded, variant);
    }

    for malformed in [
        json!("future_unknown_mode"),
        json!("ACTIVE_ONLY"),
        json!(42),
        json!(true),
        json!(null),
        json!({"nested": "object"}),
    ] {
        let decoded: ViewportResidency =
            serde_json::from_value(malformed).expect("malformed value falls back cleanly");
        assert_eq!(decoded, ViewportResidency::ActiveOnly);
    }

    let dir = scratch("legacy");
    let preferences = UiPreferences::open_for_test(dir.join("state"));
    let _ = preferences.reload().expect("initial load");
    assert_eq!(
        load_viewport_residency(&preferences),
        ViewportResidency::ActiveOnly,
        "absent key in 0.2.8+ preferences defaults to ActiveOnly"
    );

    preferences
        .set(VIEWPORT_RESIDENCY_KEY, json!(999))
        .expect("inject mistyped key");
    assert_eq!(
        load_viewport_residency(&preferences),
        ViewportResidency::ActiveOnly,
        "mistyped value in preferences defaults to ActiveOnly"
    );

    preferences
        .set(VIEWPORT_RESIDENCY_KEY, json!("pinned"))
        .expect("store pinned");
    assert_eq!(
        load_viewport_residency(&preferences),
        ViewportResidency::Pinned
    );
}

fn settle_residency_command(
    session: &mut OperatorSession<()>,
    surface: &mut RecordingSurface,
    residency: ViewportResidency,
) {
    let submitted = session
        .submit(
            OperatorCommand::Preferences(PreferencesCommand::Display(
                DisplayCommand::SetViewportResidency(residency),
            )),
            Targets::Application,
            surface,
        )
        .expect("SetViewportResidency admitted");
    let request = submitted.request();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !session
        .commands()
        .report(request)
        .is_some_and(|report| report.is_settled())
    {
        session.poll_preferences(surface);
        assert!(Instant::now() < deadline, "SetViewportResidency hung");
        std::thread::sleep(Duration::from_millis(2));
    }
    session.poll_preferences(surface);
}

#[test]
fn set_viewport_residency_persists_updates_capacity_policy_and_logs_once() {
    let _guard = PROCESS_LOG_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut session, _service, preferences, mut surface) = ready_session("command");
    assert_eq!(session.viewport_residency(), ViewportResidency::ActiveOnly);
    assert_eq!(
        session.capacity_render_policy(),
        RenderPolicyLabel::OnlySelected
    );

    session
        .submit(
            OperatorCommand::Preferences(PreferencesCommand::Display(
                DisplayCommand::SetRenderAll(true),
            )),
            Targets::Application,
            &mut surface,
        )
        .expect("SetRenderAll admitted");
    session.set_scene_demand(Some("alice"));
    assert!(session.frames().scene_demanded_for_test("alice"));

    let mut log_view = LogView::new(LogScope::Process);
    crate::log::global().refresh(&mut log_view);
    let baseline_headless_logs =
        count_process_lines(&log_view, "viewport residency set to headless");
    let baseline_pinned_logs = count_process_lines(&log_view, "viewport residency set to pinned");

    settle_residency_command(&mut session, &mut surface, ViewportResidency::Headless);

    assert_eq!(session.viewport_residency(), ViewportResidency::Headless);
    assert_eq!(
        session.setting_status(Setting::ViewportResidency),
        SettingStatus::Saved
    );
    assert_eq!(
        preferences.value(VIEWPORT_RESIDENCY_KEY),
        Some(json!("headless"))
    );
    assert_eq!(
        session.capacity_render_policy(),
        RenderPolicyLabel::Headless,
        "Headless residency overrides capacity monitor render policy label"
    );
    assert!(
        !session.frames().scene_demanded_for_test("alice"),
        "Headless residency suppresses SceneDemand"
    );
    session.set_scene_demand(Some("alice"));
    assert!(
        !session.frames().scene_demanded_for_test("alice"),
        "SceneDemand stays suppressed while Headless"
    );
    assert_eq!(surface.observed.last(), Some(&ViewportResidency::Headless));
    assert_log_delta(
        &mut log_view,
        "viewport residency set to headless",
        baseline_headless_logs,
        1,
    );

    settle_residency_command(&mut session, &mut surface, ViewportResidency::Pinned);
    assert_eq!(session.viewport_residency(), ViewportResidency::Pinned);
    assert_eq!(
        preferences.value(VIEWPORT_RESIDENCY_KEY),
        Some(json!("pinned"))
    );
    assert_eq!(
        session.capacity_render_policy(),
        RenderPolicyLabel::RenderAll,
        "leaving Headless for Pinned restores the surface capacity policy"
    );
    assert_log_delta(
        &mut log_view,
        "viewport residency set to pinned",
        baseline_pinned_logs,
        1,
    );

    settle_residency_command(&mut session, &mut surface, ViewportResidency::Pinned);
    assert_log_delta(
        &mut log_view,
        "viewport residency set to pinned",
        baseline_pinned_logs,
        1,
    );
}

#[test]
fn non_persisting_draw_surface_keeps_pinned_residency_across_preference_polls() {
    let _guard = PROCESS_LOG_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = scratch("ephemeral");
    let service = LocalStateService::open_process(StateRoot::new(dir.join("state")));
    let preferences = UiPreferences::of_service_for_test(&service);
    let mut session: OperatorSession<()> = OperatorSession::new();
    session.set_spawn_workers(false);
    session.bind_local_state(Arc::clone(&service));
    let _ = session.adopt_operator_preferences();
    let mut surface = RecordingSurface::ephemeral(ViewportResidency::Pinned);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !preferences.ready() {
        let _ = preferences.reload();
        session.poll_preferences(&mut surface);
        assert!(Instant::now() < deadline, "preferences did not ready");
        std::thread::sleep(Duration::from_millis(2));
    }
    session.poll_preferences(&mut surface);
    assert_eq!(
        surface.observed,
        vec![ViewportResidency::Pinned],
        "non-persisting harness surface must not be overwritten back to ActiveOnly"
    );

    let mut log_view = LogView::new(LogScope::Process);
    crate::log::global().refresh(&mut log_view);
    let before_pinned = count_process_lines(&log_view, "viewport residency set to pinned");

    settle_residency_command(&mut session, &mut surface, ViewportResidency::Pinned);
    assert_eq!(surface.observed.last(), Some(&ViewportResidency::Pinned));
    crate::log::global().refresh(&mut log_view);
    assert_eq!(
        count_process_lines(&log_view, "viewport residency set to pinned") - before_pinned,
        1,
        "first ephemeral transition ActiveOnly -> Pinned logs once"
    );

    settle_residency_command(&mut session, &mut surface, ViewportResidency::Pinned);
    crate::log::global().refresh(&mut log_view);
    assert_eq!(
        count_process_lines(&log_view, "viewport residency set to pinned") - before_pinned,
        1,
        "redundant ephemeral Pinned command does not re-log"
    );
}

#[test]
fn failed_viewport_residency_write_keeps_prior_residency_without_audit_log() {
    let _guard = PROCESS_LOG_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut session, service, _preferences, mut surface) = ready_session("fault");
    let mut log_view = LogView::new(LogScope::Process);
    crate::log::global().refresh(&mut log_view);
    let before_logs = count_process_lines(&log_view, "viewport residency set to headless");

    service.set_write_fault_for_test(Arc::new(|| true));
    let submitted = session
        .submit(
            OperatorCommand::Preferences(PreferencesCommand::Display(
                DisplayCommand::SetViewportResidency(ViewportResidency::Headless),
            )),
            Targets::Application,
            &mut surface,
        )
        .expect("admitted");
    let request = submitted.request();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !matches!(
        session.setting_status(Setting::ViewportResidency),
        SettingStatus::Failed(_)
    ) {
        session.poll_preferences(&mut surface);
        assert!(Instant::now() < deadline, "faulted write did not fail");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(session
        .commands()
        .report(request)
        .is_some_and(|r| r.is_settled()));
    assert_eq!(
        session.viewport_residency(),
        ViewportResidency::ActiveOnly,
        "failed write must not mutate active residency"
    );
    crate::log::global().refresh(&mut log_view);
    assert_eq!(
        count_process_lines(&log_view, "viewport residency set to headless") - before_logs,
        0,
        "failed write must not emit applied residency audit line"
    );
}

fn assert_log_delta(view: &mut LogView, expected_line: &str, baseline: usize, delta: usize) {
    crate::log::global().refresh(view);
    assert_eq!(
        count_process_lines(view, expected_line) - baseline,
        delta,
        "unexpected audit log delta for {expected_line:?}"
    );
}

fn count_process_lines(view: &LogView, expected: &str) -> usize {
    view.rows()
        .iter()
        .filter(|entry| entry.level() == api::hostlog::Level::Info && entry.message() == expected)
        .count()
}
