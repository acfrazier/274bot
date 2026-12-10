//! The 3D view's frame cost at the sizes operators run: what a steady fresh
//! frame allocates, and (with `--ignored`, in a release build) how long the
//! draw and the whole frame take.
//!
//! A frame here is the headed loop's: `TuiApp::draw` and the theme pass
//! inside `Terminal::draw` (the draw time), and the diff and the escape
//! codes written to a byte-counting sink (the frame time). Every measured
//! frame is a fresh one: the loop waits until the governor wants a paint,
//! spinning rather than sleeping so the scheduler keeps the thread on a fast
//! core and timings compare between runs.

use std::cell::Cell;
use std::io::{self, Write};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::KeyCode;
use nav_planner::world::NavWorld;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::{Terminal, TerminalOptions, Viewport};

use crate::app::TuiApp;
use crate::layout::Pane;
use crate::test_alloc::Allocs;
use crate::theme::{self, Depth};
use crate::vector::scene::fixture;
use crate::vector::test_meshes::FakeSource;

use super::scene_tests::scene_app;
use super::tests::press;

/// Fresh frames that build the models and settle the caches before a
/// benchmark measures.
const WARMUP: usize = 60;

/// Discards the escape codes and counts them.
#[derive(Clone, Default)]
struct Sink {
    bytes: Rc<Cell<u64>>,
}

impl Write for Sink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.bytes.set(self.bytes.get() + data.len() as u64);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The terminal and the count of what it wrote.
struct Term {
    terminal: Terminal<CrosstermBackend<Sink>>,
    out: Sink,
}

/// What one fresh frame cost.
#[derive(Clone, Copy)]
struct Sample {
    /// Allocations of the draw (`TuiApp::draw` and the theme pass).
    draw_allocs: Allocs,
    /// Allocations of the whole frame (draw, diff and flush).
    frame_allocs: Allocs,
    draw: Duration,
    frame: Duration,
    out_bytes: u64,
}

/// The Lumbridge scene with the bot's models and an inventory of item
/// models available, its skills and nearby locs and, when `world` is given,
/// its collision for the outlines and the minimap; at 80x24 the View is the
/// main pane.
fn bench_app(cols: u16, rows: u16, world: Option<Arc<NavWorld>>) -> (TuiApp, Term) {
    let mut app = scene_app();
    app.here = Some(fixture::HERE);
    app.world = world;
    let mut source = FakeSource::new(120.0);
    source.npcs = vec![(1, 101), (2, 102)];
    source.locs = vec![(0, 10, 110)];
    source.objs = vec![(995, 10), (1351, 11), (379, 12), (1511, 13)];
    app.model_source = Some(Arc::new(source));
    app.inv_items = vec![
        ("Coins".to_owned(), 12_500),
        ("Bronze axe".to_owned(), 1),
        ("Lobster".to_owned(), 3),
        ("Logs".to_owned(), 27),
    ];
    app.inv_objs = vec![(995, 12_500), (1351, 1), (379, 3), (1511, 27)];
    app.stats_rows = vec![
        ("Attack".to_owned(), 12),
        ("Woodcutting".to_owned(), 31),
        ("Hitpoints".to_owned(), 14),
    ];
    app.locs_near = vec![(2, "Tree".to_owned()), (6, "Bank booth".to_owned())];
    let area = Rect::new(0, 0, cols, rows);
    let out = Sink::default();
    let options = TerminalOptions {
        viewport: Viewport::Fixed(area),
    };
    let mut terminal =
        Terminal::with_options(CrosstermBackend::new(out.clone()), options).expect("terminal");
    terminal.draw(|frame| app.draw(frame)).expect("first draw");
    if cols < 100 {
        press(&mut app, KeyCode::F(3));
        assert_eq!(app.key_focus, Pane::View);
    }
    (app, Term { terminal, out })
}

/// One fresh frame, timed and counted as the headed loop times it.
fn fresh_frame(app: &mut TuiApp, term: &mut Term) -> Sample {
    while !app.scene.governor.due(Instant::now()) {
        std::hint::spin_loop();
    }
    let out_before = term.out.bytes.get();
    let frame_before = Allocs::now();
    let started = Instant::now();
    let mut draw = Duration::ZERO;
    let mut draw_allocs = Allocs::default();
    term.terminal
        .draw(|frame| {
            let draw_before = Allocs::now();
            let draw_started = Instant::now();
            app.draw(frame);
            theme::apply(frame.buffer_mut(), app.look.theme, Depth::detect());
            draw = draw_started.elapsed();
            draw_allocs = draw_before.since();
        })
        .expect("draw");
    let frame = started.elapsed();
    let frame_allocs = frame_before.since();
    app.scene.frame_done(frame);
    Sample {
        draw_allocs,
        frame_allocs,
        draw,
        frame,
        out_bytes: term.out.bytes.get() - out_before,
    }
}

/// `frames` fresh frames of the app at `cols` x `rows`, after `warmup`.
fn run(
    (cols, rows): (u16, u16),
    world: Option<Arc<NavWorld>>,
    warmup: usize,
    frames: usize,
) -> Vec<Sample> {
    let (mut app, mut terminal) = bench_app(cols, rows, world);
    for _ in 0..warmup {
        fresh_frame(&mut app, &mut terminal);
    }
    assert!(app.scene_visible(), "the 3D view is on screen");
    (0..frames)
        .map(|_| fresh_frame(&mut app, &mut terminal))
        .collect()
}

#[test]
fn a_steady_3d_frame_allocates_nothing_in_the_draw() {
    for size in [(160, 48), (80, 24)] {
        for sample in run(size, None, 12, 4) {
            assert_eq!(
                sample.draw_allocs,
                Allocs::default(),
                "{size:?}: a steady frame's draw"
            );
        }
    }
}

/// Median, mean and 95th percentile of `values`, in its unit.
fn stats(mut values: Vec<f64>) -> (f64, f64, f64) {
    values.sort_by(f64::total_cmp);
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let at = |q: f64| values[((values.len() - 1) as f64 * q).round() as usize];
    (at(0.5), mean, at(0.95))
}

fn report(label: &str, samples: &[Sample]) {
    let ms = |pick: fn(&Sample) -> Duration| {
        stats(
            samples
                .iter()
                .map(|s| pick(s).as_secs_f64() * 1e3)
                .collect(),
        )
    };
    let count = |pick: fn(&Sample) -> u64| stats(samples.iter().map(|s| pick(s) as f64).collect());
    let draw = ms(|s| s.draw);
    let frame = ms(|s| s.frame);
    let draw_allocs = count(|s| s.draw_allocs.events);
    let draw_bytes = count(|s| s.draw_allocs.bytes);
    let frame_allocs = count(|s| s.frame_allocs.events);
    let frame_bytes = count(|s| s.frame_allocs.bytes);
    let out = count(|s| s.out_bytes);
    println!(
        "FRAME_BUDGET {{\"cell\":\"{label}\",\"frames\":{},\
         \"ui_draw_ms\":[{:.4},{:.4},{:.4}],\"ui_frame_ms\":[{:.4},{:.4},{:.4}],\
         \"draw_allocs\":[{},{:.2},{}],\"draw_alloc_bytes\":[{},{:.1},{}],\
         \"frame_allocs\":[{},{:.2},{}],\"frame_alloc_bytes\":[{},{:.1},{}],\
         \"out_bytes\":[{},{:.1},{}]}}",
        samples.len(),
        draw.0,
        draw.1,
        draw.2,
        frame.0,
        frame.1,
        frame.2,
        draw_allocs.0,
        draw_allocs.1,
        draw_allocs.2,
        draw_bytes.0,
        draw_bytes.1,
        draw_bytes.2,
        frame_allocs.0,
        frame_allocs.1,
        frame_allocs.2,
        frame_bytes.0,
        frame_bytes.1,
        frame_bytes.2,
        out.0,
        out.1,
        out.2,
    );
}

/// `cargo test --release -p tui --lib frame_budget -- --ignored --nocapture`
/// with `NAV_PACK` naming the revision-289 pack: the median, mean and 95th
/// percentile of the draw and frame times and allocations, one JSON line a
/// cell. `FRAME_BUDGET_FRAMES` sets the frames a cell measures (300).
#[test]
#[ignore = "a benchmark: run in release with --ignored --nocapture"]
fn frame_budget() {
    let frames = std::env::var("FRAME_BUDGET_FRAMES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(300);
    let world = NavWorld::load_default_pack_or_skip().map(Arc::new);
    for (cols, rows) in [(160, 48), (80, 24)] {
        let samples = run((cols, rows), world.clone(), WARMUP, frames);
        report(&format!("{cols}x{rows}"), &samples);
    }
}
