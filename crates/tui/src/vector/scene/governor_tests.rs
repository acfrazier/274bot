//! Tests of [`super`].

use super::*;

fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

fn feed(governor: &mut FrameGovernor, cost: Duration, frames: u32) {
    for _ in 0..frames {
        governor.record(cost);
    }
}

#[test]
fn it_starts_at_thirty_frames_a_second() {
    let governor = FrameGovernor::default();
    assert_eq!(governor.rate(), 30);
    assert!(governor.due(Instant::now()));
}

#[test]
fn ten_slow_frames_in_a_row_step_down_one_rate() {
    let mut governor = FrameGovernor::default();
    feed(&mut governor, ms(25), 9);
    assert_eq!(governor.rate(), 30, "nine are not enough");
    governor.record(ms(25));
    assert_eq!(governor.rate(), 15);
    feed(&mut governor, ms(45), 10);
    assert_eq!(governor.rate(), 8);
    feed(&mut governor, ms(90), 10);
    assert_eq!(governor.rate(), 4);
    feed(&mut governor, ms(900), 100);
    assert_eq!(governor.rate(), 4, "four is the floor");
}

#[test]
fn one_fast_frame_breaks_a_slow_run() {
    let mut governor = FrameGovernor::default();
    for _ in 0..5 {
        feed(&mut governor, ms(25), 9);
        governor.record(ms(5));
    }
    assert_eq!(governor.rate(), 30);
}

#[test]
fn it_recovers_after_sixty_frames_that_fit_the_faster_rate() {
    let mut governor = FrameGovernor::default();
    feed(&mut governor, ms(25), 10);
    assert_eq!(governor.rate(), 15);
    feed(&mut governor, ms(5), 59);
    assert_eq!(governor.rate(), 15, "fifty-nine are not enough");
    governor.record(ms(5));
    assert_eq!(governor.rate(), 30);
}

#[test]
fn a_frame_that_fits_only_the_slower_rate_does_not_recover() {
    let mut governor = FrameGovernor::default();
    feed(&mut governor, ms(25), 10);
    assert_eq!(governor.rate(), 15);
    feed(&mut governor, ms(25), 500);
    assert_eq!(
        governor.rate(),
        15,
        "25 ms is inside 15 fps's budget, not 30's"
    );
}

#[test]
fn a_paint_is_due_one_interval_after_the_last() {
    let mut governor = FrameGovernor::default();
    let t0 = Instant::now();
    governor.painted(t0);
    assert!(!governor.due(t0 + ms(10)));
    assert!(governor.due(t0 + ms(31)));
}
