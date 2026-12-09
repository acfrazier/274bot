//! Tests of [`super`].

use super::*;

const COLS: u16 = 20;
const ROWS: u16 = 8;

fn grid() -> (Phosphor, DepthGrid) {
    let mut phosphor = Phosphor::new();
    phosphor.resize(COLS, ROWS);
    let mut depth = DepthGrid::default();
    depth.resize_to(&phosphor);
    (phosphor, depth)
}

fn at(depth: f32, x: f32, y: f32) -> Deep {
    Deep { x, y, depth }
}

/// A quad covering the middle third of the pane at `depth`.
fn slab(beam: &mut Occluding<'_>, depth: f32) {
    beam.occlude(&[
        at(depth, -0.3, -0.9),
        at(depth, 0.3, -0.9),
        at(depth, 0.3, 0.9),
        at(depth, -0.3, 0.9),
    ]);
}

/// The lit dots of row `y` from the first to the last, as `#` and `.`.
fn row(phosphor: &Phosphor, y: usize) -> String {
    let line: String = (0..phosphor.dot_width())
        .map(|x| {
            if phosphor.intensity_at_dot(x, y) > 0.0 {
                '#'
            } else {
                '.'
            }
        })
        .collect();
    line.trim_matches('.').to_owned()
}

fn horizontal(beam: &mut Occluding<'_>, depth: f32, hidden: Hidden) {
    beam.trace_deep(at(depth, -0.9, 0.0), at(depth, 0.9, 0.0), 1.0, hidden);
}

#[test]
fn a_line_behind_a_slab_is_dropped_where_the_slab_covers_it() {
    let (mut phosphor, mut depth) = grid();
    let mut beam = Occluding {
        phosphor: &mut phosphor,
        depth: &mut depth,
        xray: false,
    };
    slab(&mut beam, 10.0);
    horizontal(&mut beam, 20.0, Hidden::Drop);
    let line = row(&phosphor, phosphor.dot_height() / 2);
    let lit = line.matches('#').count();
    assert!(
        lit > 8 && lit < line.len() - 4,
        "both ends show, the middle is cut: {line}"
    );
    let first_gap = line.find('.').expect("a gap");
    let last_gap = line.rfind('.').expect("a gap");
    assert!(
        line[first_gap..=last_gap].chars().all(|c| c == '.'),
        "one contiguous gap behind the slab: {line}"
    );
    assert!(
        first_gap > 3 && line.len() - last_gap > 3,
        "the gap is in the middle: {line}"
    );
}

#[test]
fn a_line_in_front_of_the_slab_is_whole() {
    let (mut phosphor, mut depth) = grid();
    let mut beam = Occluding {
        phosphor: &mut phosphor,
        depth: &mut depth,
        xray: false,
    };
    slab(&mut beam, 20.0);
    horizontal(&mut beam, 10.0, Hidden::Drop);
    let line = row(&phosphor, phosphor.dot_height() / 2);
    assert!(!line.contains('.'), "{line}");
}

#[test]
fn a_line_lying_on_the_surface_is_not_hidden_by_it() {
    let (mut phosphor, mut depth) = grid();
    let mut beam = Occluding {
        phosphor: &mut phosphor,
        depth: &mut depth,
        xray: false,
    };
    slab(&mut beam, 20.0);
    horizontal(&mut beam, 20.0 * (BIAS - 0.005), Hidden::Drop);
    let line = row(&phosphor, phosphor.dot_height() / 2);
    assert!(!line.contains('.'), "inside the bias: {line}");
    let (mut phosphor, mut depth) = grid();
    let mut beam = Occluding {
        phosphor: &mut phosphor,
        depth: &mut depth,
        xray: false,
    };
    slab(&mut beam, 20.0);
    horizontal(&mut beam, 20.0 * (BIAS + 0.05), Hidden::Drop);
    assert!(
        row(&phosphor, phosphor.dot_height() / 2).contains('.'),
        "past the bias"
    );
}

#[test]
fn x_ray_draws_the_covered_part_dotted_and_dimmer() {
    let (mut phosphor, mut depth) = grid();
    let mut beam = Occluding {
        phosphor: &mut phosphor,
        depth: &mut depth,
        xray: true,
    };
    slab(&mut beam, 10.0);
    horizontal(&mut beam, 20.0, Hidden::Drop);
    let y = phosphor.dot_height() / 2;
    let hidden: Vec<f32> = (0..phosphor.dot_width())
        .map(|x| phosphor.intensity_at_dot(x, y))
        .filter(|&i| i > 0.0 && i < 1.0)
        .collect();
    assert!(!hidden.is_empty(), "something is drawn behind the slab");
    assert!(
        hidden.iter().all(|&i| (i - DOTTED_ENERGY).abs() < 1e-6),
        "{hidden:?}"
    );
    let covered = (0..phosphor.dot_width())
        .filter(|&x| depth.at(x as i32, y as i32) > 0.0)
        .filter(|&x| phosphor.intensity_at_dot(x, y) < 1.0)
        .count();
    assert!(
        hidden.len() * 2 + 2 >= covered && hidden.len() * 2 <= covered + 2,
        "every other dot"
    );
    let whole = (0..phosphor.dot_width())
        .filter(|&x| phosphor.intensity_at_dot(x, y) == 1.0)
        .count();
    assert!(whole > 8, "the visible ends are whole: {whole}");
}

#[test]
fn a_stroke_marked_dotted_shows_through_even_without_the_x_ray_toggle() {
    let (mut phosphor, mut depth) = grid();
    let mut beam = Occluding {
        phosphor: &mut phosphor,
        depth: &mut depth,
        xray: false,
    };
    slab(&mut beam, 10.0);
    horizontal(&mut beam, 20.0, Hidden::Dotted);
    let y = phosphor.dot_height() / 2;
    let dim = (0..phosphor.dot_width())
        .filter(|&x| (phosphor.intensity_at_dot(x, y) - DOTTED_ENERGY).abs() < 1e-6)
        .count();
    assert!(
        dim > 3,
        "the route stays findable behind a wall: {dim} dim dots"
    );
}

#[test]
fn depth_is_perspective_correct_across_a_slanted_surface() {
    let (mut phosphor, mut depth) = grid();
    let mut beam = Occluding {
        phosphor: &mut phosphor,
        depth: &mut depth,
        xray: false,
    };
    // A floor-like quad receding from depth 5 at the bottom to 50 at the top.
    beam.occlude(&[
        at(5.0, -0.9, -0.9),
        at(5.0, 0.9, -0.9),
        at(50.0, 0.9, 0.9),
        at(50.0, -0.9, 0.9),
    ]);
    // At screen height `y` (NDC) the quad's 1/z is the linear blend of its
    // edges' 1/z by the screen fraction, not the depth's.
    let x = phosphor.dot_width() as i32 / 2;
    for dot_y in [8, 14, 20, 26] {
        let (_, ndc_y) = phosphor.dot_to_ndc(x as f32, dot_y as f32);
        let share = (ndc_y + 0.9) / 1.8;
        let want = 1.0 / (0.2 + (0.02 - 0.2) * share);
        let got = 1.0 / depth.at(x, dot_y);
        assert!(
            (got - want).abs() / want < 0.06,
            "row {dot_y}: depth {got}, want {want}"
        );
    }
    let (near, far) = (1.0 / depth.at(x, 26), 1.0 / depth.at(x, 8));
    assert!(far > 2.0 * near, "it recedes upwards: {near} to {far}");
}

#[test]
fn a_polygon_off_screen_or_degenerate_fills_nothing() {
    let (mut phosphor, mut depth) = grid();
    let mut beam = Occluding {
        phosphor: &mut phosphor,
        depth: &mut depth,
        xray: false,
    };
    beam.occlude(&[at(5.0, 3.0, 3.0), at(5.0, 4.0, 3.0), at(5.0, 4.0, 4.0)]);
    beam.occlude(&[at(5.0, 0.0, 0.0), at(5.0, 0.5, 0.5)]);
    beam.occlude(&[]);
    assert!((0..phosphor.dot_height() as i32)
        .all(|y| (0..phosphor.dot_width() as i32).all(|x| depth.at(x, y) == 0.0)));
}

#[test]
fn a_same_size_resize_keeps_the_grid_and_a_new_size_empties_it() {
    let (mut phosphor, mut depth) = grid();
    let mut beam = Occluding {
        phosphor: &mut phosphor,
        depth: &mut depth,
        xray: false,
    };
    slab(&mut beam, 10.0);
    let centre = (
        phosphor.dot_width() as i32 / 2,
        phosphor.dot_height() as i32 / 2,
    );
    assert!(depth.at(centre.0, centre.1) > 0.0);
    depth.resize_to(&phosphor);
    assert!(
        depth.at(centre.0, centre.1) > 0.0,
        "same size: contents stay"
    );
    phosphor.resize(COLS + 2, ROWS);
    depth.resize_to(&phosphor);
    assert_eq!(depth.dot_width(), phosphor.dot_width());
    assert_eq!(depth.at(centre.0, centre.1), 0.0, "new size: empty");
    depth.clear();
}

#[test]
fn a_point_behind_a_slab_follows_the_same_hidden_rule_as_a_line() {
    // A point at a given depth at the pane's centre, with the slab at depth 10.
    let peak = |depth: f32, hidden: Hidden| {
        let (mut phosphor, mut depth_grid) = grid();
        let mut beam = Occluding {
            phosphor: &mut phosphor,
            depth: &mut depth_grid,
            xray: false,
        };
        slab(&mut beam, 10.0);
        beam.point_deep(at(depth, 0.0, 0.0), 1.0, hidden);
        phosphor.max_intensity()
    };
    assert!(
        peak(5.0, Hidden::Drop) > 0.2,
        "in front of the slab it shows"
    );
    assert_eq!(peak(20.0, Hidden::Drop), 0.0, "a covered point is dropped");
    let dotted = peak(20.0, Hidden::Dotted);
    assert!(
        dotted > 0.05 && dotted <= DOTTED_ENERGY,
        "dotted, dimmer: {dotted}"
    );
}
