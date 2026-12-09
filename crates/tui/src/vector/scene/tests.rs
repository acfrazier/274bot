//! The viewport's frame: a golden dot buffer of the synthetic Lumbridge
//! scene, and the paint path's text, colours and throttling.

use std::time::Duration;

use frontend_core::ThemePreset;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};

use super::fixture::{self, ANGLES, BASE, HERE};
use super::input::tile_centre;
use super::project::{orbit_eye, Projector, Pt};
use super::*;
use crate::theme::Depth;
use crate::vector::widget::Palette;

const COLS: u16 = 64;
const ROWS: u16 = 26;
const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/vector/scene/golden/lumbridge_64x26.txt"
);

fn focus(input: &SceneInput) -> Pt {
    let ground = Ground::of(&input.heights, &input.heights_above, &input.link_below);
    let (x, z) = tile_centre(BASE, HERE.x, HERE.z);
    Pt::new(x, ground.height(x, z), z)
}

/// The Lumbridge frame as a dot buffer, rose included.
fn lumbridge_dots(cols: u16, rows: u16) -> Phosphor {
    let input = fixture::lumbridge();
    let (outlines, route) = (fixture::outlines(), fixture::route());
    let mut phosphor = Phosphor::new();
    phosphor.resize(cols, rows);
    let frame = SceneFrame {
        input: &input,
        outlines: &outlines,
        route: &route,
        focus: focus(&input),
        angles: ANGLES,
        zoom: 1.0,
        dots: (phosphor.dot_width(), phosphor.dot_height()),
    };
    draw_scene(&frame, &mut phosphor);
    draw_rose(&mut phosphor, frame.projector().compass(0.0, 1.0));
    phosphor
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
    // f32 trigonometry differs in the last place between platforms, which can
    // move a dot where a stroke crosses a dot boundary; a real change to the
    // projection or the layers moves far more than 1 % of the dots.
    assert!(
        differing * 100 <= lit,
        "{differing} of {lit} dots differ from the golden frame:\n{rows}"
    );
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
