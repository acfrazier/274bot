//! `--vector-demo` scenes and the headed runner.
//!
//! Scene geometry is a pure `draw_scene(scene, t, beam)` so tests can paint a
//! fixed frame without a clock or a real terminal.

use std::fmt::Write;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::terminal::{enable_raw_mode, EnterAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Rect, Size};
use ratatui::style::{Color, Style};
use ratatui::Terminal;

use crate::bin::terminal::{restore_terminal, TerminalGuard, ALT_SCREEN, RAW_MODE};

use super::model::{draw_wireframe, NamedWireframe};
use super::phosphor::{Beam, Phosphor, TAU_MAX, TAU_MIN, TAU_STEP};
use super::widget::VectorWidget;

const FRAME_BUDGET: Duration = Duration::from_millis(20);
const STATUS_FG: Color = Color::Rgb(0x33, 0xff, 0x66);
const ATTRACT_SECS: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scene {
    Cube,
    Lissajous,
    Starfield,
    Title,
}

impl Scene {
    pub const ALL: [Scene; 4] = [
        Scene::Cube,
        Scene::Lissajous,
        Scene::Starfield,
        Scene::Title,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Scene::Cube => "cube",
            Scene::Lissajous => "lissajous",
            Scene::Starfield => "starfield",
            Scene::Title => "274BOT",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Scene::Cube => Scene::Lissajous,
            Scene::Lissajous => Scene::Starfield,
            Scene::Starfield => Scene::Title,
            Scene::Title => Scene::Cube,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Scene::Cube => Scene::Title,
            Scene::Lissajous => Scene::Cube,
            Scene::Starfield => Scene::Lissajous,
            Scene::Title => Scene::Starfield,
        }
    }

    pub fn from_number(n: u8) -> Option<Self> {
        match n {
            1 => Some(Scene::Cube),
            2 => Some(Scene::Lissajous),
            3 => Some(Scene::Starfield),
            4 => Some(Scene::Title),
            _ => None,
        }
    }

    fn from_digit(d: char) -> Option<Self> {
        d.to_digit(10).and_then(|n| Self::from_number(n as u8))
    }
}

/// Deterministic geometry for `scene` at time `t` (seconds).
pub fn draw_scene(scene: Scene, t: f32, beam: &mut impl Beam) {
    match scene {
        Scene::Cube => draw_cube(t, beam),
        Scene::Lissajous => draw_lissajous(t, beam),
        Scene::Starfield => draw_starfield(t, beam),
        Scene::Title => draw_title(t, beam),
    }
}

fn rot_xy(x: f32, y: f32, a: f32) -> (f32, f32) {
    let (s, c) = a.sin_cos();
    (x * c - y * s, x * s + y * c)
}

fn project(x: f32, y: f32, z: f32) -> (f32, f32) {
    let pz = (z + 3.0).max(0.25);
    let s = 1.7 / pz;
    (x * s, y * s)
}

fn draw_cube(t: f32, beam: &mut impl Beam) {
    const EDGES: [(usize, usize); 12] = [
        (0, 1),
        (1, 3),
        (3, 2),
        (2, 0),
        (4, 5),
        (5, 7),
        (7, 6),
        (6, 4),
        (0, 4),
        (1, 5),
        (2, 6),
        (3, 7),
    ];
    const CORNERS: [[f32; 3]; 8] = [
        [-0.55, -0.55, -0.55],
        [0.55, -0.55, -0.55],
        [-0.55, 0.55, -0.55],
        [0.55, 0.55, -0.55],
        [-0.55, -0.55, 0.55],
        [0.55, -0.55, 0.55],
        [-0.55, 0.55, 0.55],
        [0.55, 0.55, 0.55],
    ];
    const OCTA: [(usize, usize); 12] = [
        (0, 2),
        (0, 3),
        (0, 4),
        (0, 5),
        (1, 2),
        (1, 3),
        (1, 4),
        (1, 5),
        (2, 4),
        (4, 3),
        (3, 5),
        (5, 2),
    ];
    const OX: [[f32; 3]; 6] = [
        [0.32, 0.0, 0.0],
        [-0.32, 0.0, 0.0],
        [0.0, 0.32, 0.0],
        [0.0, -0.32, 0.0],
        [0.0, 0.0, 0.32],
        [0.0, 0.0, -0.32],
    ];
    let mut v = [[0.0f32; 2]; 8];
    spin_project(&CORNERS, t * 0.7, t * 1.05, &mut v);
    for (a, b) in EDGES {
        beam.segment(v[a][0], v[a][1], v[b][0], v[b][1], 1.1);
    }
    let mut ov = [[0.0f32; 2]; 6];
    spin_project(&OX, -t * 1.3, t * 0.85, &mut ov);
    for (a, b) in OCTA {
        beam.segment(ov[a][0], ov[a][1], ov[b][0], ov[b][1], 0.6);
    }
}

/// Spin `src` by `ay` then `ax` and project each vertex into `out`.
fn spin_project(src: &[[f32; 3]], ax: f32, ay: f32, out: &mut [[f32; 2]]) {
    for (v, slot) in src.iter().zip(out) {
        let mut x = v[0];
        let mut y = v[1];
        let mut z = v[2];
        let (xz, zz) = rot_xy(x, z, ay);
        x = xz;
        z = zz;
        let (yz, zz) = rot_xy(y, z, ax);
        y = yz;
        z = zz;
        let (sx, sy) = project(x, y, z);
        *slot = [sx, sy];
    }
}

fn draw_lissajous(t: f32, beam: &mut impl Beam) {
    const N: i32 = 256;
    let phase = t * 0.17;
    let mut prev: Option<(f32, f32)> = None;
    for i in 0..=N {
        let u = i as f32 / N as f32 * std::f32::consts::TAU;
        let x = (3.0 * u).sin() * 0.88;
        let y = (2.0 * u + phase).sin() * 0.78;
        if let Some((px, py)) = prev {
            beam.segment(px, py, x, y, 0.28);
        }
        prev = Some((x, y));
    }
}

fn star_hash(i: u32) -> (f32, f32, f32, f32) {
    let mut s = i.wrapping_mul(0xA53C_9AC5) ^ 0x0274_0B07;
    s ^= s << 13;
    s ^= s >> 17;
    s ^= s << 5;
    let a = s;
    s ^= s << 13;
    s ^= s >> 17;
    s ^= s << 5;
    let b = s;
    s ^= s << 13;
    s ^= s >> 17;
    s ^= s << 5;
    let c = s;
    s ^= s << 13;
    s ^= s >> 17;
    s ^= s << 5;
    let d = s;
    let unit = |u: u32| (u >> 8) as f32 / 16_777_216.0 * 2.0 - 1.0;
    let x = unit(a) * 1.15;
    let y = unit(b) * 1.15;
    let z0 = (unit(c) * 0.5 + 0.5) * 3.4;
    let spd = 0.35 + (unit(d) * 0.5 + 0.5) * 0.9;
    (x, y, z0, spd)
}

fn draw_starfield(t: f32, beam: &mut impl Beam) {
    const STARS: u32 = 96;
    const Z_RANGE: f32 = 3.6;
    const Z_NEAR: f32 = 0.18;
    for i in 0..STARS {
        let (x0, y0, z0, spd) = star_hash(i);
        let z = (z0 - t * spd).rem_euclid(Z_RANGE) + Z_NEAR;
        let sx = x0 / z;
        let sy = y0 / z;
        if sx.abs() > 1.15 || sy.abs() > 1.15 {
            continue;
        }
        let z_back = z + spd * 0.08;
        let bx = x0 / z_back;
        let by = y0 / z_back;
        let bright = (0.3 / z).clamp(0.35, 1.8);
        beam.segment(bx, by, sx, sy, bright * 0.4);
        beam.point(sx, sy, bright);
    }
}

type Stroke = (f32, f32, f32, f32);

fn glyph(ch: char) -> &'static [Stroke] {
    match ch {
        '2' => &[
            (0.05, 0.95, 0.95, 0.95),
            (0.95, 0.95, 0.95, 0.52),
            (0.95, 0.52, 0.08, 0.52),
            (0.08, 0.52, 0.08, 0.05),
            (0.08, 0.05, 0.95, 0.05),
        ],
        '7' => &[(0.05, 0.95, 0.95, 0.95), (0.95, 0.95, 0.32, 0.05)],
        '4' => &[
            (0.12, 0.95, 0.12, 0.50),
            (0.12, 0.50, 0.88, 0.50),
            (0.72, 0.95, 0.72, 0.05),
        ],
        'B' => &[
            (0.10, 0.05, 0.10, 0.95),
            (0.10, 0.95, 0.68, 0.95),
            (0.68, 0.95, 0.90, 0.82),
            (0.90, 0.82, 0.68, 0.54),
            (0.68, 0.54, 0.10, 0.54),
            (0.68, 0.54, 0.94, 0.30),
            (0.94, 0.30, 0.70, 0.05),
            (0.70, 0.05, 0.10, 0.05),
        ],
        'O' => &[
            (0.18, 0.08, 0.82, 0.08),
            (0.82, 0.08, 0.95, 0.22),
            (0.95, 0.22, 0.95, 0.78),
            (0.95, 0.78, 0.82, 0.92),
            (0.82, 0.92, 0.18, 0.92),
            (0.18, 0.92, 0.05, 0.78),
            (0.05, 0.78, 0.05, 0.22),
            (0.05, 0.22, 0.18, 0.08),
        ],
        'T' => &[(0.05, 0.95, 0.95, 0.95), (0.50, 0.95, 0.50, 0.05)],
        _ => &[],
    }
}

fn draw_title(t: f32, beam: &mut impl Beam) {
    const TEXT: [char; 6] = ['2', '7', '4', 'B', 'O', 'T'];
    let pulse = 0.92 + 0.08 * (t * 1.7).sin();
    let origin_x = -0.92;
    let origin_y = -0.18;
    let cw = 0.28;
    let gap = 0.035;
    let h = 0.42 * pulse;
    for (i, ch) in TEXT.iter().enumerate() {
        let ox = origin_x + i as f32 * (cw + gap);
        for &(x0, y0, x1, y1) in glyph(*ch) {
            beam.segment(
                ox + x0 * cw,
                origin_y + y0 * h,
                ox + x1 * cw,
                origin_y + y1 * h,
                0.7,
            );
        }
    }
    beam.segment(-0.9, origin_y - 0.08, 0.9, origin_y - 0.08, 0.55);
    for i in 0..14 {
        let a = t * 0.7 + i as f32 * std::f32::consts::TAU / 14.0;
        beam.point(a.cos() * 0.92, a.sin() * 0.62, 0.55);
    }
}

fn flag01(v: bool) -> u8 {
    u8::from(v)
}

/// What a demo shows: one of the scenes, or a catalog of NPC wireframes.
pub enum DemoShow {
    Scene(Scene),
    Models {
        items: Vec<NamedWireframe>,
        index: usize,
    },
}

impl DemoShow {
    /// The scenes, starting at `--vector-scene N` (1-4).
    pub fn scenes(start: Option<u8>) -> Self {
        let scene = start.and_then(Scene::from_number).unwrap_or(Scene::Cube);
        Self::Scene(scene)
    }

    /// The NPC wireframes; an empty catalog is an error.
    pub fn models(items: Vec<NamedWireframe>) -> Result<Self, String> {
        if items.is_empty() {
            return Err("no NPC wireframes to display".into());
        }
        Ok(Self::Models { items, index: 0 })
    }

    pub(crate) fn step_next(&mut self) {
        match self {
            Self::Scene(scene) => *scene = scene.next(),
            Self::Models { items, index } => {
                if !items.is_empty() {
                    *index = (*index + 1) % items.len();
                }
            }
        }
    }

    pub(crate) fn step_prev(&mut self) {
        match self {
            Self::Scene(scene) => *scene = scene.prev(),
            Self::Models { items, index } => {
                if !items.is_empty() {
                    *index = (*index + items.len() - 1) % items.len();
                }
            }
        }
    }

    pub(crate) fn apply_digit(&mut self, d: char) {
        if let Self::Scene(scene) = self {
            if let Some(s) = Scene::from_digit(d) {
                *scene = s;
            }
        }
    }

    pub(crate) fn paint(&mut self, t: f32, beam: &mut impl Beam) {
        match self {
            Self::Scene(scene) => draw_scene(*scene, t, beam),
            Self::Models { items, index } => {
                if let Some(item) = items.get_mut(*index) {
                    draw_wireframe(&mut item.wire, t * 0.65, 0.4, beam);
                }
            }
        }
    }

    pub(crate) fn write_label(&self, out: &mut String) {
        match self {
            Self::Scene(scene) => out.push_str(scene.name()),
            Self::Models { items, index } => match items.get(*index) {
                Some(item) => {
                    let _ = write!(
                        out,
                        "{} {}f {}e",
                        item.name,
                        item.wire.face_count(),
                        item.wire.edge_count()
                    );
                }
                None => out.push_str("no-model"),
            },
        }
    }
}

/// Headed demo: raw mode + alt screen, 50 fps (the game client's 20 ms
/// cycle), no vault / login / server.
///
/// `start_scene` is `--vector-scene N` (1–4). Attract mode auto-advances every
/// [`ATTRACT_SECS`] until the first keypress.
pub fn run_demo(start_scene: Option<u8>) -> Result<(), String> {
    run(DemoShow::scenes(start_scene))
}

/// Headed NPC wireframe demo. Attract mode cycles models every
/// [`ATTRACT_SECS`] until the first keypress.
pub fn run_model_demo(models: Vec<NamedWireframe>) -> Result<(), String> {
    run(DemoShow::models(models)?)
}

/// The demo's terminal: a crossterm-backed ratatui terminal.
type DemoTerminal = Terminal<CrosstermBackend<std::io::Stdout>>;

/// The demo's terminal state: the terminal, the phosphor buffer, the
/// frame clock's two instants and the guard that restores the terminal
/// when the demo ends.
struct DemoState {
    terminal: DemoTerminal,
    phosphor: Phosphor,
    start: Instant,
    last: Instant,
    guard: TerminalGuard,
}

/// Run `show` headed in this terminal until it quits.
pub fn run(mut show: DemoShow) -> Result<(), String> {
    let DemoState {
        mut terminal,
        mut phosphor,
        start,
        mut last,
        guard: _guard,
    } = setup_demo()?;
    let result = demo_loop(&mut terminal, &mut phosphor, &mut show, start, &mut last);
    drop(terminal);
    restore_terminal();
    result
}

/// The demo's loop: one frame per budget, until the demo quits.
fn demo_loop(
    terminal: &mut DemoTerminal,
    phosphor: &mut Phosphor,
    show: &mut DemoShow,
    start: Instant,
    last: &mut Instant,
) -> Result<(), String> {
    let mut status = String::with_capacity(128);
    let mut fps_ema = 50.0_f32;
    let mut quit = false;
    let mut attract = true;
    let mut attract_t0 = 0.0_f32;
    while !quit {
        let now = Instant::now();
        let dt = now.saturating_duration_since(*last).as_secs_f32().min(0.1);
        *last = now;
        let t = start.elapsed().as_secs_f32();
        if dt > 1.0e-6 {
            fps_ema = fps_ema * 0.9 + (1.0 / dt) * 0.1;
        }
        if attract && t - attract_t0 >= ATTRACT_SECS {
            show.step_next();
            attract_t0 = t;
        }
        let size = paint_frame(terminal, phosphor, show, t, dt)?;
        status_text(show, phosphor, fps_ema, attract, size.width, &mut status);
        terminal
            .draw(|frame| draw_frame(frame, phosphor, &status))
            .map_err(|e| e.to_string())?;
        let used = now.elapsed();
        let wait = FRAME_BUDGET.saturating_sub(used);
        if event::poll(wait).map_err(|e| e.to_string())? {
            quit = pump_events(show, phosphor, &mut attract)?;
        }
    }
    Ok(())
}

/// Raw mode, the alternate screen and the phosphor buffer: the demo's
/// terminal setup. A failed setup drops the guard here; a successful one
/// hands it back so it lives until the demo ends.
fn setup_demo() -> Result<DemoState, String> {
    enable_raw_mode().map_err(|e| format!("raw mode: {e}"))?;
    RAW_MODE.store(true, Ordering::SeqCst);
    let guard = TerminalGuard;
    let mut stdout = std::io::stdout();
    crossterm::execute!(stdout, EnterAlternateScreen)
        .map_err(|e| format!("terminal setup: {e}"))?;
    ALT_SCREEN.store(true, Ordering::SeqCst);
    let backend = CrosstermBackend::new(stdout);
    let terminal = Terminal::new(backend).map_err(|e| e.to_string())?;
    let mut phosphor = Phosphor::new();
    phosphor.jitter = false;
    let start = Instant::now();
    let last = start;
    Ok(DemoState {
        terminal,
        phosphor,
        start,
        last,
        guard,
    })
}

/// Resize, decay and paint one frame; returns the terminal's size.
fn paint_frame(
    terminal: &mut DemoTerminal,
    phosphor: &mut Phosphor,
    show: &mut DemoShow,
    t: f32,
    dt: f32,
) -> Result<Size, String> {
    let size = terminal.size().map_err(|e| e.to_string())?;
    let view_h = size.height.saturating_sub(1);
    phosphor.resize(size.width, view_h);
    phosphor.decay(dt);
    show.paint(t, &mut *phosphor);
    phosphor.refresh_bloom();
    Ok(size)
}

/// The status line: the scene label, the fps, the phosphor's tau and
/// flags, the attract mark and the help hint when they fit.
fn status_text(
    show: &DemoShow,
    phosphor: &Phosphor,
    fps_ema: f32,
    attract: bool,
    width: u16,
    status: &mut String,
) {
    status.clear();
    show.write_label(status);
    let _ = write!(
        status,
        " {:.0}fps t={:.2} j{} b{}",
        fps_ema,
        phosphor.tau,
        flag01(phosphor.jitter),
        flag01(phosphor.bloom),
    );
    if attract {
        status.push_str(" attr");
    }
    if width as usize >= status.chars().count() + 3 {
        status.push_str(" ?");
    }
}

/// Draw the phosphor over `area` and the status line over its last row.
fn draw_frame(frame: &mut ratatui::Frame<'_>, phosphor: &Phosphor, status: &str) {
    let area = frame.area();
    let scope = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: area.height.saturating_sub(1),
    };
    frame.render_widget(VectorWidget::new(phosphor), scope);
    if area.height > 0 {
        let y = area.y + area.height - 1;
        let line = frame.buffer_mut();
        for x in 0..area.width {
            let cell = &mut line[(area.x + x, y)];
            cell.set_char(' ');
            cell.set_fg(STATUS_FG);
            cell.set_bg(Color::Black);
        }
        line.set_stringn(
            area.x,
            y,
            status,
            area.width as usize,
            Style::default().fg(STATUS_FG).bg(Color::Black),
        );
    }
}

/// Drain the pending events: one pass of keys and resizes. Returns
/// whether the demo quit.
fn pump_events(
    show: &mut DemoShow,
    phosphor: &mut Phosphor,
    attract: &mut bool,
) -> Result<bool, String> {
    let mut quit = false;
    loop {
        match event::read().map_err(|e| e.to_string())? {
            Event::Key(k) if k.kind == KeyEventKind::Press => {
                *attract = false;
                quit |= press_key(k.code, show, phosphor);
            }
            Event::Resize(_, _) => {}
            _ => {}
        }
        if !event::poll(Duration::ZERO).map_err(|e| e.to_string())? {
            break;
        }
    }
    Ok(quit)
}

/// One key press: quit, step, the phosphor toggles or a digit. Returns
/// whether the demo quits.
fn press_key(code: KeyCode, show: &mut DemoShow, phosphor: &mut Phosphor) -> bool {
    match code {
        KeyCode::Char('q') | KeyCode::Esc => return true,
        KeyCode::Char(' ') | KeyCode::Right => show.step_next(),
        KeyCode::Left => show.step_prev(),
        KeyCode::Char('j') => phosphor.jitter = !phosphor.jitter,
        KeyCode::Char('b') => phosphor.bloom = !phosphor.bloom,
        KeyCode::Char('+') | KeyCode::Char('=') => {
            phosphor.tau = (phosphor.tau + TAU_STEP).min(TAU_MAX);
        }
        KeyCode::Char('-') => {
            phosphor.tau = (phosphor.tau - TAU_STEP).max(TAU_MIN);
        }
        KeyCode::Char(d) => show.apply_digit(d),
        _ => {}
    }
    false
}
