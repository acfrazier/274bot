//! Tests of [`super`]: the Lumbridge frame as strokes.

use super::super::fixture;
use super::*;

const DOTS: (usize, usize) = (480, 300);
const BUDGET: usize = 200_000;

fn lumbridge(xray: bool, budget: usize) -> SvgBeam {
    fixture::strokes(DOTS, xray, budget)
}

fn bytes(layers: &[StrokeLayer], hidden: bool) -> usize {
    layers
        .iter()
        .filter(|layer| layer.hidden == hidden)
        .map(|layer| layer.path.len())
        .sum()
}

#[test]
fn the_frame_strokes_every_step_of_the_ramp_and_nothing_is_hidden_without_xray() {
    let layers = lumbridge(false, BUDGET).finish();
    assert!(layers.iter().all(|layer| !layer.hidden), "{layers:?}");
    let levels: Vec<usize> = layers.iter().map(|layer| layer.level).collect();
    assert!(
        levels.contains(&0),
        "terrain is the dimmest step: {levels:?}"
    );
    assert!(
        levels.contains(&(LEVELS - 1)),
        "the route and the player are the hottest: {levels:?}"
    );
    assert!(layers.iter().all(|layer| layer.path.starts_with('M')));
}

#[test]
fn xray_adds_hidden_strokes_and_keeps_the_visible_ones() {
    let solid = lumbridge(false, BUDGET).finish();
    let xray = lumbridge(true, BUDGET).finish();
    assert_eq!(bytes(&solid, true), 0);
    assert!(
        bytes(&xray, true) > 0,
        "the castle wall covers strokes behind it"
    );
    assert!(
        bytes(&xray, false) <= bytes(&solid, false) + bytes(&solid, false) / 10,
        "x-ray moves covered strokes to the hidden layers, it does not add visible ones"
    );
}

#[test]
fn the_budget_keeps_the_brightest_strokes_and_drops_the_dimmest() {
    let full = lumbridge(false, BUDGET).finish();
    let tight = lumbridge(false, 4_000).finish();
    let total = |layers: &[StrokeLayer]| bytes(layers, false);
    assert!(
        total(&tight) < total(&full) / 2,
        "{} {}",
        total(&tight),
        total(&full)
    );
    assert!(
        tight.iter().any(|layer| layer.level == LEVELS - 1),
        "the first strokes drawn are the brightest"
    );
}

#[test]
fn consecutive_strokes_of_one_step_continue_one_path() {
    let mut beam = SvgBeam::new(DOTS, false, BUDGET);
    beam.trace(-0.5, 0.0, 0.0, 0.0, 1.0);
    beam.trace(0.0, 0.0, 0.5, 0.0, 1.0);
    beam.trace(0.0, 0.5, 0.0, -0.5, 1.0);
    let layers = beam.finish();
    assert_eq!(layers.len(), 1);
    let path = &layers[0].path;
    assert_eq!(path.matches('M').count(), 2, "{path}");
    assert_eq!(path.matches('L').count(), 3, "{path}");
}

#[test]
fn a_stroke_behind_a_filled_occluder_is_hidden_only_with_xray() {
    let corners = |depth: f32| {
        [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(x, y)| Deep { x, y, depth })
    };
    let behind = |xray: bool| {
        let mut beam = SvgBeam::new(DOTS, xray, BUDGET);
        beam.occlude(&corners(100.0));
        let (a, b) = (
            Deep {
                x: -0.25,
                y: 0.0,
                depth: 400.0,
            },
            Deep {
                x: 0.25,
                y: 0.0,
                depth: 400.0,
            },
        );
        beam.trace_deep(a, b, 1.0, Hidden::Drop);
        beam.finish()
    };
    assert!(behind(false).is_empty(), "covered and dropped");
    let xray = behind(true);
    assert_eq!(xray.len(), 1);
    assert!(xray[0].hidden, "{xray:?}");
}
