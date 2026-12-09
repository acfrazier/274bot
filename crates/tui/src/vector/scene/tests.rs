//! The viewport's frame: a golden dot buffer of the synthetic Lumbridge
//! scene, and the paint path's text, colours and throttling.

use std::time::Duration;

use frontend_core::ThemePreset;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};

use super::fixture::{self, ANGLES, BASE, HERE};
use super::input::tile_centre;
use super::locs::WallSeg;
use super::models::ModelSet;
use super::project::{orbit_eye, Projector, Pt, TILE};
use super::*;
use crate::theme::Depth;
use crate::vector::phosphor::Beam;
use crate::vector::widget::{Glyphs, Palette};

const COLS: u16 = 64;
const ROWS: u16 = 26;
const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/vector/scene/golden/lumbridge_64x26.txt"
);
const GOLDEN_OCCLUDED: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/vector/scene/golden/lumbridge_occluded_64x26.txt"
);
const GOLDEN_XRAY: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/vector/scene/golden/lumbridge_xray_64x26.txt"
);

fn focus(input: &SceneInput) -> Pt {
    let ground = Ground::of(&input.heights, &input.heights_above, &input.link_below);
    let (x, z) = tile_centre(BASE, HERE.x, HERE.z);
    Pt::new(x, ground.height(x, z), z)
}

/// The Lumbridge frame as a dot buffer, rose included; `depth` strokes it
/// through a depth grid (hidden lines removed, or dotted with `xray`).
fn lumbridge_with(cols: u16, rows: u16, depth: Option<bool>) -> Phosphor {
    let input = fixture::lumbridge();
    let (outlines, route) = (fixture::outlines(), fixture::route());
    let mut phosphor = Phosphor::new();
    phosphor.resize(cols, rows);
    let models = ModelSet::default();
    let frame = SceneFrame {
        input: &input,
        outlines: &outlines,
        route: &route,
        focus: focus(&input),
        angles: ANGLES,
        zoom: 1.0,
        dots: (phosphor.dot_width(), phosphor.dot_height()),
        models: &models,
        look: None,
    };
    match depth {
        None => draw_scene(&frame, &mut phosphor),
        Some(xray) => {
            let mut grid = depth::DepthGrid::default();
            grid.resize_to(&phosphor);
            let mut beam = Occluding {
                phosphor: &mut phosphor,
                depth: &mut grid,
                xray,
            };
            draw_scene(&frame, &mut beam);
        }
    }
    draw_rose(&mut phosphor, frame.projector().compass(0.0, 1.0));
    phosphor
}

fn lumbridge_dots(cols: u16, rows: u16) -> Phosphor {
    lumbridge_with(cols, rows, None)
}

/// The braille the widget would draw, one string a row.
fn braille(phosphor: &Phosphor) -> Vec<String> {
    let area = Rect::new(0, 0, phosphor.cols(), phosphor.rows());
    let mut buf = Buffer::empty(area);
    VectorWidget::new(phosphor)
        .palette(Palette::TrueColor)
        .ramp(Ramp::Mono)
        .render(area, &mut buf);
    (0..area.height)
        .map(|y| {
            (0..area.width)
                .map(|x| buf[(x, y)].symbol().to_owned())
                .collect()
        })
        .collect()
}

fn lit_dots(text: &str) -> u32 {
    text.chars()
        .filter_map(|ch| u32::from(ch).checked_sub(0x2800).filter(|bits| *bits < 256))
        .map(|bits| bits.count_ones())
        .sum()
}

fn differing_dots(a: &str, b: &str) -> u32 {
    let (mut a, mut b) = (a.chars(), b.chars());
    let mut differing = 0;
    loop {
        match (a.next(), b.next()) {
            (None, None) => return differing,
            (a, b) => {
                let bits = |ch: Option<char>| match ch {
                    Some(ch) if ('\u{2800}'..='\u{28ff}').contains(&ch) => u32::from(ch) - 0x2800,
                    _ => 0,
                };
                differing += (bits(a) ^ bits(b)).count_ones();
            }
        }
    }
}

/// Regenerate the golden frame with `S4_UPDATE_GOLDEN=1` after an intended
/// change to the projection or the layers, and read the diff.
#[test]
fn the_lumbridge_dot_buffer_matches_the_golden_frame() {
    let rows = braille(&lumbridge_dots(COLS, ROWS)).join("\n");
    if std::env::var_os("S4_UPDATE_GOLDEN").is_some() {
        std::fs::write(GOLDEN, format!("{rows}\n")).expect("write the golden frame");
    }
    let golden = std::fs::read_to_string(GOLDEN).expect("the golden frame is checked in");
    let (lit, differing) = (lit_dots(&golden), differing_dots(golden.trim_end(), &rows));
    assert!(
        lit > 400,
        "the golden frame is a real scene ({lit} lit dots)"
    );
    assert!(
        differing * 100 <= lit,
        "{differing} of {lit} dots differ from the golden frame:\n{rows}"
    );
}

/// Check a frame against its golden file (written with `S5_UPDATE_GOLDEN=1`
/// after an intended change, then read in the diff).
fn assert_golden(path: &str, rows: &str, what: &str) {
    if std::env::var_os("S5_UPDATE_GOLDEN").is_some() {
        std::fs::write(path, format!("{rows}\n")).expect("write the golden frame");
    }
    let golden = std::fs::read_to_string(path).expect("the golden frame is checked in");
    let (lit, differing) = (lit_dots(&golden), differing_dots(golden.trim_end(), rows));
    assert!(
        lit > 200,
        "the {what} golden frame is a real scene ({lit} lit dots)"
    );
    assert!(
        differing * 100 <= lit,
        "{differing} of {lit} dots differ from the {what} golden frame:\n{rows}"
    );
}

#[test]
fn the_occluded_dot_buffer_matches_its_golden_frame() {
    let rows = braille(&lumbridge_with(COLS, ROWS, Some(false))).join("\n");
    assert_golden(GOLDEN_OCCLUDED, &rows, "occluded");
}

#[test]
fn the_x_ray_dot_buffer_matches_its_golden_frame() {
    let rows = braille(&lumbridge_with(COLS, ROWS, Some(true))).join("\n");
    assert_golden(GOLDEN_XRAY, &rows, "x-ray");
}

#[test]
fn hidden_lines_remove_dots_and_x_ray_brings_them_back_dimmer() {
    let plain = lumbridge_with(COLS, ROWS, None);
    let occluded = lumbridge_with(COLS, ROWS, Some(false));
    let xray = lumbridge_with(COLS, ROWS, Some(true));
    let count = |p: &Phosphor| p.intensity().iter().filter(|&&i| i > 0.0).count();
    let (plain_n, occluded_n, xray_n) = (count(&plain), count(&occluded), count(&xray));
    assert!(
        occluded_n * 10 < plain_n * 9,
        "the castle's walls and keep hide a tenth or more of the lines: {occluded_n} of {plain_n}"
    );
    assert!(
        xray_n > occluded_n,
        "x-ray puts the hidden dots back: {xray_n} vs {occluded_n}"
    );
    assert!(
        xray_n <= plain_n,
        "and never invents any: {xray_n} vs {plain_n}"
    );
    let (mut added, mut changed) = (0, 0);
    for (o, x) in occluded.intensity().iter().zip(xray.intensity()) {
        if *o == 0.0 && *x > 0.0 {
            added += 1;
        } else if (*o - *x).abs() > 1e-6 && *o > 0.0 {
            changed += 1;
        }
    }
    assert!(added > 20, "{added} dotted dots appear");
    assert_eq!(
        changed, 0,
        "a dot that was visible is unchanged by the toggle"
    );
    let brightest_hidden = occluded
        .intensity()
        .iter()
        .zip(xray.intensity())
        .filter(|(o, x)| **o == 0.0 && **x > 0.0)
        .map(|(_, x)| *x)
        .fold(0.0_f32, f32::max);
    let brightest = plain.max_intensity();
    assert!(
        brightest_hidden < brightest * 0.6,
        "hidden dots are dimmer: {brightest_hidden} vs {brightest}"
    );
}

/// The bot alone behind a wall ring (the camera outside it), drawn through a
/// depth grid without x-ray; `route` adds the armed route, which runs west
/// through the ring's wall.
fn walled_bot(ring: bool, route: bool) -> Phosphor {
    let mut input = fixture::lumbridge();
    input.pawns.clear();
    input.items.clear();
    input.shots.clear();
    input.shapes = Default::default();
    let (x, z) = tile_centre(BASE, HERE.x, HERE.z);
    let side = |from: (f32, f32), to: (f32, f32)| WallSeg {
        from,
        to,
        height: 900.0,
        upper: false,
    };
    if ring {
        let r = TILE * 1.5;
        input.shapes.walls = vec![
            side((x - r, z - r), (x + r, z - r)),
            side((x + r, z - r), (x + r, z + r)),
            side((x + r, z + r), (x - r, z + r)),
            side((x - r, z + r), (x - r, z - r)),
        ];
    }
    let route = if route { fixture::route() } else { Vec::new() };
    let mut phosphor = Phosphor::new();
    phosphor.resize(COLS, ROWS);
    let models = ModelSet::default();
    let frame = SceneFrame {
        input: &input,
        outlines: &[],
        route: &route,
        focus: focus(&input),
        angles: ANGLES,
        zoom: 1.0,
        dots: (phosphor.dot_width(), phosphor.dot_height()),
        models: &models,
        look: None,
    };
    let mut grid = depth::DepthGrid::default();
    grid.resize_to(&phosphor);
    let mut beam = Occluding {
        phosphor: &mut phosphor,
        depth: &mut grid,
        xray: false,
    };
    draw_scene(&frame, &mut beam);
    phosphor
}

/// The brightest dot within `radius` dots of the pane's centre, where the
/// followed bot projects.
fn centre_peak(phosphor: &Phosphor, radius: i32) -> f32 {
    let (cx, cy) = (
        phosphor.dot_width() as i32 / 2,
        phosphor.dot_height() as i32 / 2,
    );
    (-radius..=radius)
        .flat_map(|dy| (-radius..=radius).map(move |dx| (dx, dy)))
        .map(|(dx, dy)| phosphor.intensity_at_dot((cx + dx) as usize, (cy + dy) as usize))
        .fold(0.0, f32::max)
}

#[test]
fn the_local_player_shows_through_a_wall_dotted_without_the_toggle() {
    let open = centre_peak(&walled_bot(false, false), 8);
    let walled = centre_peak(&walled_bot(true, false), 8);
    assert!(open > 1.0, "in the open the bot is at full energy: {open}");
    assert!(walled > 0.1, "behind the ring it is still there: {walled}");
    assert!(
        walled < open * 0.5,
        "but dotted and dim: {walled} vs {open}"
    );
}

#[test]
fn the_route_shows_through_a_wall_dotted_without_the_toggle() {
    let without = walled_bot(true, false);
    let with = walled_bot(true, true);
    let added: Vec<f32> = without
        .intensity()
        .iter()
        .zip(with.intensity())
        .filter(|(a, b)| **b > **a)
        .map(|(_, b)| *b)
        .collect();
    assert!(
        added.len() > 6,
        "the route adds dots behind the wall: {}",
        added.len()
    );
    let dim = added.iter().filter(|&&i| i < 1.3).count();
    assert!(
        dim > 3,
        "the part behind the wall is dotted and dim: {dim} of {}",
        added.len()
    );
    assert!(
        added.iter().any(|&i| i > 1.8),
        "and the part in the open is whole"
    );
}

/// Records the strokes a frame sends to a depth-aware beam.
#[derive(Default)]
struct Recorder {
    strokes: Vec<(crate::vector::phosphor::Deep, crate::vector::phosphor::Deep)>,
}

impl Beam for Recorder {
    fn segment(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32) {}
    fn trace(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32) {}
    fn point(&mut self, _: f32, _: f32, _: f32) {}
    fn trace_deep(
        &mut self,
        a: crate::vector::phosphor::Deep,
        b: crate::vector::phosphor::Deep,
        _: f32,
        _: crate::vector::phosphor::Hidden,
    ) {
        self.strokes.push((a, b));
    }
}

/// One wall on the plane `upper` selects, 2 tiles east and 3 north of the
/// bot, over flat ground with the plane above 240 units higher.
fn strokes_of_one_wall(
    upper: bool,
) -> (
    Vec<(crate::vector::phosphor::Deep, crate::vector::phosphor::Deep)>,
    Projector,
) {
    let mut input = fixture::lumbridge();
    input.pawns.clear();
    input.items.clear();
    input.shots.clear();
    input.heights = vec![0; 105 * 105].into();
    input.heights_above = vec![-240; 105 * 105].into();
    let (x, z) = tile_centre(BASE, HERE.x + 2, HERE.z + 3);
    input.shapes.walls = vec![WallSeg {
        from: (x, z),
        to: (x + TILE, z),
        height: 400.0,
        upper,
    }];
    input.shapes.hulls.clear();
    let models = ModelSet::default();
    let frame = SceneFrame {
        input: &input,
        outlines: &[],
        route: &[],
        focus: Pt::new(
            tile_centre(BASE, HERE.x, HERE.z).0,
            0.0,
            tile_centre(BASE, HERE.x, HERE.z).1,
        ),
        angles: ANGLES,
        zoom: 1.0,
        dots: (128, 104),
        models: &models,
        look: None,
    };
    let mut recorder = Recorder::default();
    draw_scene(&frame, &mut recorder);
    (recorder.strokes, frame.projector())
}

#[test]
fn a_wall_on_the_plane_above_stands_at_that_planes_height_not_on_the_bots_ground() {
    let (own, projector) = strokes_of_one_wall(false);
    let (above, _) = strokes_of_one_wall(true);
    let (x, z) = tile_centre(BASE, HERE.x + 2, HERE.z + 3);
    let at = |y: f32, dx: f32| projector.project(Pt::new(x + dx, y, z)).expect("ahead");
    let drawn = |strokes: &[(crate::vector::phosphor::Deep, crate::vector::phosphor::Deep)],
                 y: f32| {
        let (a, b) = (at(y, 0.0), at(y, TILE));
        strokes.iter().any(|(from, to)| {
            let near = |p: &crate::vector::phosphor::Deep, q: &crate::vector::phosphor::Deep| {
                (p.x - q.x).abs() < 1e-3 && (p.y - q.y).abs() < 1e-3
            };
            (near(from, &a) && near(to, &b)) || (near(from, &b) && near(to, &a))
        })
    };
    assert!(
        drawn(&own, 0.0),
        "an own-plane wall's foot is on the bot's ground"
    );
    assert!(!drawn(&own, -240.0));
    assert!(
        drawn(&above, -240.0),
        "an upper wall's foot is on the plane above's ground"
    );
    assert!(!drawn(&above, 0.0), "and not draped onto plane 0");
    assert!(
        drawn(&above, -640.0),
        "its top edge is its height above that"
    );
}

/// How many dots tall a vertical stroke of `height` units is in a pane of
/// `cols` by `rows` cells: the Painter's estimate and what is lit.
fn estimate_and_lit(cols: u16, rows: u16) -> (f32, usize) {
    let input = fixture::lumbridge();
    let mut phosphor = Phosphor::new();
    phosphor.resize(cols, rows);
    let models = ModelSet::default();
    let frame = SceneFrame {
        input: &input,
        outlines: &[],
        route: &[],
        focus: focus(&input),
        angles: ANGLES,
        zoom: 1.0,
        dots: (phosphor.dot_width(), phosphor.dot_height()),
        models: &models,
        look: None,
    };
    let mut scratch = models::WireScratch::default();
    let mut painter = draw::Painter::new(&frame, &mut phosphor, &mut scratch);
    let foot = frame.focus;
    let estimate = painter.dots_tall(foot, 300.0);
    painter.line(foot, foot.up(300.0), 1.0);
    let rows_lit: Vec<usize> = (0..phosphor.dot_height())
        .filter(|&y| (0..phosphor.dot_width()).any(|x| phosphor.intensity_at_dot(x, y) > 0.0))
        .collect();
    let extent = rows_lit
        .last()
        .zip(rows_lit.first())
        .map_or(0, |(last, first)| last - first + 1);
    (estimate, extent)
}

#[test]
fn the_level_of_detail_estimate_counts_the_dots_a_stroke_really_covers_in_any_pane_shape() {
    for (cols, rows) in [(60, 12), (20, 24), (32, 26)] {
        let (estimate, lit) = estimate_and_lit(cols, rows);
        assert!(lit > 3, "{cols}x{rows}: a stroke is drawn");
        assert!(
            (estimate - lit as f32).abs() <= 2.0,
            "{cols}x{rows}: estimated {estimate} dots, {lit} lit"
        );
    }
}

#[test]
fn every_layer_reaches_the_dot_buffer() {
    let full = lit_dots(&braille(&lumbridge_dots(COLS, ROWS)).join("\n"));
    let mut bare = fixture::lumbridge();
    bare.shapes = Default::default();
    bare.pawns.clear();
    bare.items.clear();
    bare.shots.clear();
    let mut phosphor = Phosphor::new();
    phosphor.resize(COLS, ROWS);
    let frame = SceneFrame {
        input: &bare,
        outlines: &[],
        route: &[],
        focus: focus(&bare),
        angles: ANGLES,
        zoom: 1.0,
        dots: (phosphor.dot_width(), phosphor.dot_height()),
        models: &ModelSet::default(),
        look: None,
    };
    draw_scene(&frame, &mut phosphor);
    let terrain_and_player = lit_dots(&braille(&phosphor).join("\n"));
    assert!(terrain_and_player > 0, "terrain and the player alone draw");
    assert!(
        full > terrain_and_player,
        "walls, scenery, actors and route add dots"
    );
}

#[test]
fn the_orbit_target_projects_to_the_centre_at_the_clients_distance() {
    let target = Pt::new(7000.0, -120.0, 7400.0);
    for (yaw, pitch) in [(0, 128), (300, 200), (1500, 383), (2047, 256)] {
        let eye = orbit_eye(target, yaw, pitch, 1.0);
        let at = Projector::new(eye, yaw, pitch, 2.0)
            .project(target)
            .expect("the target is ahead of the eye");
        assert!(
            at.x.abs() < 1.0e-3 && at.y.abs() < 1.0e-3,
            "{yaw}/{pitch}: {at:?}"
        );
        let distance = (pitch * 3 + 600) as f32;
        assert!(
            (at.depth - distance).abs() < 0.5,
            "{yaw}/{pitch}: {}",
            at.depth
        );
    }
}

#[test]
fn a_narrow_pane_keeps_the_clients_53_degrees_instead_of_cropping() {
    let target = Pt::new(7000.0, 0.0, 7000.0);
    let eye = orbit_eye(target, 0, 200, 1.0);
    let depth = Projector::new(eye, 0, 200, 2.0)
        .project(target)
        .expect("ahead")
        .depth;
    let edge = Pt::new(
        target.x + depth * (26.5_f32.to_radians()).tan(),
        0.0,
        target.z,
    );
    for aspect in [1.0_f32, 1.2, 1.533, 2.5] {
        let at = Projector::new(eye, 0, 200, aspect)
            .project(edge)
            .expect("ahead");
        let half_width = aspect.min(512.0 / 334.0);
        assert!(
            (at.x - half_width).abs() < 0.08,
            "aspect {aspect}: the 53-degree edge lands at {} not {half_width}",
            at.x
        );
    }
}

#[test]
fn a_point_to_the_right_of_the_view_projects_right_and_one_above_projects_up() {
    let target = Pt::new(7000.0, 0.0, 7000.0);
    let eye = orbit_eye(target, 0, 200, 1.0);
    let projector = Projector::new(eye, 0, 200, 2.0);
    let right = projector
        .project(Pt::new(7300.0, 0.0, 7000.0))
        .expect("ahead");
    let above = projector.project(target.up(300.0)).expect("ahead");
    assert!(right.x > 0.1, "east is right at yaw 0: {right:?}");
    assert!(above.y > 0.1, "up is up: {above:?}");
}

fn paint_view(ramp: Ramp) -> (SceneState, Buffer) {
    let mut state = SceneState {
        input: fixture::lumbridge(),
        ..SceneState::default()
    };
    let area = Rect::new(2, 1, COLS, ROWS);
    let mut buf = Buffer::empty(Rect::new(0, 0, COLS + 4, ROWS + 2));
    state.paint(
        &mut buf,
        area,
        SceneView {
            world: None,
            route: None,
            ramp,
            models: None,
            pointer: Pointer::default(),
        },
    );
    (state, buf)
}

fn text_row(buf: &Buffer, y: u16) -> String {
    (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()
}

#[test]
fn a_paint_writes_the_mode_line_vitals_name_and_rate_over_the_scope() {
    let (_, buf) = paint_view(Ramp::Mono);
    assert!(
        text_row(&buf, 1).contains("3D · follow · zoom 1.0×"),
        "{}",
        text_row(&buf, 1)
    );
    let bottom = text_row(&buf, ROWS);
    assert!(bottom.contains("HP 10/10"), "{bottom}");
    assert!(bottom.contains("Run 92%"), "{bottom}");
    assert!(bottom.contains("3222,3218,0"), "{bottom}");
    assert!(bottom.contains("30 fps"), "{bottom}");
    let screen: String = (0..ROWS + 2).map(|y| text_row(&buf, y)).collect();
    assert!(screen.contains('N'), "the compass rose has its N");
    assert!(screen.contains("ada"), "the local player is tagged");
}

#[test]
fn the_theme_ramp_colours_a_cell_by_its_peak_in_seven_steps() {
    let ramp = Ramp::for_theme(ThemePreset::Amber, Depth::TrueColor);
    let (_, buf) = paint_view(ramp);
    let Ramp::Steps(steps) = ramp else {
        panic!("amber is stepped");
    };
    let mut seen = std::collections::HashSet::new();
    for cell in &buf.content {
        let lit = cell
            .symbol()
            .chars()
            .next()
            .is_some_and(|ch| ('\u{2801}'..='\u{28ff}').contains(&ch));
        if lit {
            assert!(
                steps.contains(&cell.fg),
                "{:?} is not an amber step",
                cell.fg
            );
            seen.insert(cell.fg);
        }
    }
    assert!(
        seen.len() >= 3,
        "a scene spans several steps: {}",
        seen.len()
    );
    assert_eq!(buf[(2, 1)].bg, Palette::detect().background());
}

#[test]
fn mono_uses_bold_and_dim_only() {
    let (_, buf) = paint_view(Ramp::Mono);
    let mut modifiers = std::collections::HashSet::new();
    for cell in &buf.content {
        if cell
            .symbol()
            .chars()
            .next()
            .is_some_and(|ch| ('\u{2801}'..='\u{28ff}').contains(&ch))
        {
            assert_eq!(cell.fg, Color::Reset, "mono sets no colour");
            modifiers.insert(cell.modifier & (Modifier::BOLD | Modifier::DIM));
        }
    }
    assert!(modifiers.contains(&Modifier::BOLD) && modifiers.contains(&Modifier::DIM));
}

/// The viewport painted with `glyphs` and `ramp`, as the buffer's cells.
fn painted(glyphs: Glyphs, ramp: Ramp) -> Buffer {
    let mut state = SceneState {
        input: fixture::lumbridge(),
        glyphs,
        ..SceneState::default()
    };
    let area = Rect::new(2, 1, COLS, ROWS);
    let mut buf = Buffer::empty(Rect::new(0, 0, COLS + 4, ROWS + 2));
    state.paint(
        &mut buf,
        area,
        SceneView {
            world: None,
            route: None,
            ramp,
            models: None,
            pointer: Pointer::default(),
        },
    );
    buf
}

/// The scope's cells (inside the pane, away from the HUD's text rows), less
/// the letters of the compass and the name tag.
fn scope_symbols(buf: &Buffer) -> String {
    (3..ROWS - 1)
        .flat_map(|y| (2..COLS + 2).map(move |x| (x, y)))
        .flat_map(|(x, y)| buf[(x, y)].symbol().chars())
        .filter(|ch| !ch.is_alphabetic())
        .collect()
}

#[test]
fn the_viewport_draws_quadrants_for_a_terminal_without_braille() {
    let buf = painted(Glyphs::Quadrant, Ramp::Mono);
    let scope = scope_symbols(&buf);
    assert!(
        scope
            .chars()
            .all(|ch| ch == ' ' || "▘▝▀▖▌▞▛▗▚▐▜▄▙▟█".contains(ch)),
        "{scope}"
    );
    assert!(
        scope.chars().filter(|&ch| ch != ' ').count() > 200,
        "a real picture"
    );
    let braille = scope_symbols(&painted(Glyphs::Braille, Ramp::Mono));
    let lit = |text: &str| {
        text.chars()
            .filter(|&ch| ch != ' ' && ch != '\u{2800}')
            .count()
    };
    assert_eq!(lit(&scope), lit(&braille), "the same cells are lit in both");
}

#[test]
fn the_viewport_draws_plain_ascii_for_a_locale_without_unicode() {
    let buf = painted(Glyphs::Ascii, Ramp::Mono);
    let scope = scope_symbols(&buf);
    assert!(scope.is_ascii(), "{scope}");
    assert!(
        scope.chars().all(|ch| ch == ' ' || ".-:+*#".contains(ch)),
        "{scope}"
    );
    assert!(scope.chars().filter(|&ch| ch != ' ').count() > 200);
    assert!(
        scope.contains('#') && scope.contains('.'),
        "a range of densities"
    );
}

#[test]
fn amber_on_a_256_colour_terminal_paints_only_the_indexed_amber_steps() {
    let ramp = Ramp::for_theme(ThemePreset::Amber, Depth::Indexed);
    let buf = painted(Glyphs::Braille, ramp);
    let mut seen = std::collections::HashSet::new();
    for y in 3..ROWS - 1 {
        for x in 2..COLS + 2 {
            let cell = &buf[(x, y)];
            if cell
                .symbol()
                .chars()
                .next()
                .is_some_and(|ch| ('\u{2801}'..='\u{28ff}').contains(&ch))
            {
                let Color::Indexed(index) = cell.fg else {
                    panic!("{:?} is not a 256-colour index", cell.fg);
                };
                assert!(crate::vector::ramp::AMBER_256.contains(&index), "{index}");
                seen.insert(index);
            }
        }
    }
    assert!(seen.len() >= 3, "a scene spans several steps: {seen:?}");
}

#[test]
fn a_paint_that_comes_early_reuses_the_last_frame() {
    let (mut state, first) = paint_view(Ramp::Mono);
    state.frame_done(Duration::from_millis(5));
    let area = Rect::new(2, 1, COLS, ROWS);
    let mut second = Buffer::empty(first.area);
    state.paint(
        &mut second,
        area,
        SceneView {
            world: None,
            route: None,
            ramp: Ramp::Mono,
            models: None,
            pointer: Pointer::default(),
        },
    );
    assert_eq!(braille_of(&first), braille_of(&second));
    assert!(!state.timing, "a reused frame is not timed");
}

fn braille_of(buf: &Buffer) -> String {
    (1..=ROWS).map(|y| text_row(buf, y)).collect()
}

#[test]
fn a_new_scene_clears_the_old_strokes_and_snaps_the_view() {
    let (mut state, _) = paint_view(Ramp::Mono);
    assert!(state.focus.is_some());
    state.input.base = (BASE.0 + 8, BASE.1);
    let mut phosphor = state.phosphor.take().expect("painted");
    assert!(phosphor.max_intensity() > 0.0);
    state.clear_on_new_scene(&mut phosphor);
    assert_eq!(phosphor.max_intensity(), 0.0);
    assert!(state.focus.is_none());
}
