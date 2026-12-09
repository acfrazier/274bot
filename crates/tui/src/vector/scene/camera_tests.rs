//! Tests of [`super`].

use super::*;

fn later(from: Instant, millis: u64) -> Instant {
    from + Duration::from_millis(millis)
}

#[test]
fn with_no_input_the_view_mirrors_the_clients_camera() {
    let t0 = Instant::now();
    let mut camera = CameraSync::default();
    camera.observe(Angles::new(512, 200), t0);
    assert_eq!(camera.angles(), Angles::new(512, 200));
    camera.observe(Angles::new(600, 250), later(t0, 40));
    assert_eq!(camera.angles(), Angles::new(600, 250));
    assert!(camera.follows());
}

#[test]
fn an_orbit_turns_the_clients_angles_and_shows_at_once() {
    let t0 = Instant::now();
    let mut camera = CameraSync::default();
    camera.observe(Angles::new(100, 200), t0);
    let write = camera.orbit(YAW_STEP, -PITCH_STEP, t0);
    assert_eq!(write, Angles::new(132, 184));
    assert_eq!(camera.angles(), write, "shown before the client answers");
    assert!(!camera.follows());
    let again = camera.orbit(YAW_STEP, 0, later(t0, 30));
    assert_eq!(
        again,
        Angles::new(164, 184),
        "a second press builds on the first"
    );
}

#[test]
fn the_write_clears_when_the_client_takes_it_up() {
    let t0 = Instant::now();
    let mut camera = CameraSync::default();
    camera.observe(Angles::new(100, 200), t0);
    let write = camera.orbit(YAW_STEP, 0, t0);
    camera.observe(Angles::new(110, 200), later(t0, 20));
    assert_eq!(camera.angles(), write, "the client is still on its way");
    camera.observe(write, later(t0, 40));
    assert!(camera.follows());
    assert_eq!(camera.angles(), write);
}

#[test]
fn a_script_that_keeps_the_camera_wins_after_the_ttl() {
    let t0 = Instant::now();
    let mut camera = CameraSync::default();
    camera.observe(Angles::new(100, 200), t0);
    camera.orbit(YAW_STEP, 0, t0);
    camera.observe(Angles::new(100, 200), later(t0, 749));
    assert!(!camera.follows());
    camera.observe(Angles::new(100, 200), later(t0, 750));
    assert!(camera.follows());
    assert_eq!(camera.angles(), Angles::new(100, 200));
}

#[test]
fn angles_stay_in_the_clients_ranges() {
    assert_eq!(Angles::new(-32, 0), Angles::new(2016, PITCH_MIN));
    assert_eq!(Angles::new(2048 + 5, 9999), Angles::new(5, PITCH_MAX));
    let mut camera = CameraSync::default();
    camera.observe(Angles::new(0, PITCH_MAX), Instant::now());
    let up = camera.orbit(0, PITCH_STEP, Instant::now());
    assert_eq!(up.pitch, PITCH_MAX);
}

#[test]
fn reset_returns_to_the_initial_camera_and_zoom() {
    let t0 = Instant::now();
    let mut camera = CameraSync::default();
    camera.observe(Angles::new(900, 300), t0);
    camera.zoom_by(3);
    assert!(camera.zoom() > 1.0);
    assert_eq!(camera.reset(t0), HOME);
    assert_eq!(camera.zoom(), 1.0);
    assert_eq!(camera.angles(), HOME);
}

#[test]
fn zoom_is_limited() {
    let mut camera = CameraSync::default();
    camera.zoom_by(100);
    assert_eq!(camera.zoom(), ZOOM_MAX);
    camera.zoom_by(-100);
    assert_eq!(camera.zoom(), ZOOM_MIN);
}
