//! Terminal raw-mode state, the run loop and headless/headed frames.

use super::*;
use crate::app::TerminalAction;

/// Raw mode was enabled for this process. `restore_terminal` clears it.
pub(crate) static RAW_MODE: AtomicBool = AtomicBool::new(false);

/// Alternate screen + mouse capture were entered. Cleared on restore.
pub(crate) static ALT_SCREEN: AtomicBool = AtomicBool::new(false);

/// Leave the headed TUI (raw mode / alt screen) if this process entered it.
/// Idempotent. `process::exit` skips Drop, so memory-profile paths call this
/// before printing PASS/FAIL.
pub(crate) fn restore_terminal() {
    if RAW_MODE.swap(false, Ordering::SeqCst) {
        disable_raw_mode().ok();
    }
    if ALT_SCREEN.swap(false, Ordering::SeqCst) {
        let mut out = std::io::stdout();
        let _ = crossterm::execute!(
            out,
            crossterm::event::DisableMouseCapture,
            LeaveAlternateScreen
        );
        let _ = out.flush();
    }
    crate::stderr_capture::restore();
}

pub(crate) struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

/// What a run loop watches each frame beyond the operator's own work: the
/// interactive panel watches nothing; a proof run decides its own exit.
pub(super) trait RunWatch {
    /// The run's exit code once it decided; its proof lines are held.
    fn poll(&mut self, session: &mut TuiSession) -> Option<i32>;
    /// Write the held proof lines.
    fn flush(&mut self);
    /// The result of the operator quitting before the run decided.
    fn quit(&self) -> Result<i32, String>;
    /// Settle the loop's `result` once the loop ended.
    fn finish(
        &mut self,
        session: &mut TuiSession,
        app: &mut TuiApp,
        result: Result<i32, String>,
    ) -> Result<i32, String>;
}

/// The interactive panel: it runs until the operator quits.
struct Interactive;

impl RunWatch for Interactive {
    fn poll(&mut self, _session: &mut TuiSession) -> Option<i32> {
        None
    }

    fn flush(&mut self) {}

    fn quit(&self) -> Result<i32, String> {
        Ok(0)
    }

    fn finish(
        &mut self,
        _session: &mut TuiSession,
        _app: &mut TuiApp,
        result: Result<i32, String>,
    ) -> Result<i32, String> {
        result
    }
}

/// One pass of the headless loop: pump the session, write the proof lines,
/// and return the run's exit code once it decided.
fn headless_step(
    session: &mut TuiSession,
    app: &mut TuiApp,
    watch: &mut impl RunWatch,
) -> Option<i32> {
    crate::frame_watch::beat();
    session.pump(app);
    let code = watch.poll(session);
    watch.flush();
    code
}

/// One pass of the headed loop before it waits for input: pump the session,
/// hold the proof lines until the terminal is restored, and draw. Returns
/// the run's exit code, without drawing, once it decided.
fn headed_frame<B: ratatui::backend::Backend>(
    session: &mut TuiSession,
    app: &mut TuiApp,
    terminal: &mut Terminal<B>,
    watch: &mut impl RunWatch,
) -> Result<Option<i32>, String> {
    crate::frame_watch::beat();
    session.pump(app);
    let code = watch.poll(session);
    if code.is_some() {
        return Ok(code);
    }
    let _profile_frame = client_adapter::profiling::UI_FRAME.start();
    let params_data = session.bound().and_then(|profile| profile.game_data());
    session.loadouts_opened(app);
    session.servers_opened(app);
    let started = Instant::now();
    terminal
        .draw(|frame| {
            let _profile_draw = client_adapter::profiling::UI_DRAW.start();
            app.draw(frame);
            app.draw_loadouts_overlay(frame, &session.loadouts);
            draw_servers_overlay(frame, app, session);
            app.draw_params_overlay(frame, session.loadouts.store(), params_data.as_deref());
            crate::theme::apply(
                frame.buffer_mut(),
                app.look.theme,
                crate::theme::Depth::detect(),
            );
        })
        .map_err(|e| e.to_string())?;
    app.scene.frame_done(started.elapsed());
    Ok(None)
}

fn draw_servers_overlay(frame: &mut ratatui::Frame<'_>, app: &mut TuiApp, session: &TuiSession) {
    if !app.servers_state.open {
        return;
    }
    let available_presets = session.core.server_roster_available_presets();
    app.draw_servers_overlay(
        frame,
        crate::app::ServersOverlay {
            roster: session.core.server_roster(),
            available_presets: &available_presets,
            pending: session.core.server_roster_pending(),
            status: session.core.server_roster_status(),
            error: session.core.server_roster_error(),
        },
    );
}

/// The interactive crossterm event loop.
pub(super) fn run_loop(session: TuiSession, app: TuiApp) -> Result<i32, String> {
    run_watched_loop(session, app, Interactive)
}

/// The crossterm event loop under `watch`. It runs headed when a
/// controlling terminal is available and degrades to a headless pump loop
/// otherwise, so a proof run's PASS/FAIL still lands in CI; headed proof is
/// held until after terminal restore so it cannot paint into Ratatui rows.
pub(super) fn run_watched_loop(
    mut session: TuiSession,
    mut app: TuiApp,
    mut watch: impl RunWatch,
) -> Result<i32, String> {
    app.map_bake = session.map_desk.bake_gate().choice();
    app.viewport_residency = session.core.viewport_residency();
    if enable_raw_mode().is_err() {
        let result = run_headless(&mut session, &mut app, &mut watch);
        return watch.finish(&mut session, &mut app, result);
    }
    RAW_MODE.store(true, Ordering::SeqCst);
    let (mut terminal, _guard) = match guarded_terminal(std::io::stdout()) {
        Ok(setup) => setup,
        Err(error) => return watch.finish(&mut session, &mut app, Err(error)),
    };
    let result = run_headed_loop(&mut session, &mut app, &mut terminal, &mut watch);
    drop(terminal);
    restore_terminal();
    let result = watch.finish(&mut session, &mut app, result);
    watch.flush();
    result
}

fn run_headless(
    session: &mut TuiSession,
    app: &mut TuiApp,
    watch: &mut impl RunWatch,
) -> Result<i32, String> {
    loop {
        if let Some(code) = headless_step(session, app, watch) {
            return Ok(code);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Raw-mode terminal setup. A failed setup drops the guard here, restoring
/// the terminal; a successful one hands the guard back so it lives for the
/// whole event loop.
fn guarded_terminal(
    mut stdout: std::io::Stdout,
) -> Result<(Terminal<CrosstermBackend<std::io::Stdout>>, TerminalGuard), String> {
    let guard = TerminalGuard;
    ALT_SCREEN.store(true, Ordering::SeqCst);
    crossterm::execute!(
        stdout,
        EnterAlternateScreen,
        crossterm::event::EnableMouseCapture
    )
    .map_err(|e| format!("terminal setup: {e}"))?;
    install_tui_panic_hook();
    crate::stderr_capture::capture();
    let backend = CrosstermBackend::new(stdout);
    let terminal = Terminal::new(backend).map_err(|e| e.to_string())?;
    Ok((terminal, guard))
}

fn run_headed_loop<B: ratatui::backend::Backend>(
    session: &mut TuiSession,
    app: &mut TuiApp,
    terminal: &mut Terminal<B>,
    watch: &mut impl RunWatch,
) -> Result<i32, String> {
    loop {
        if let Some(code) = headed_frame(session, app, terminal, watch)? {
            return Ok(code);
        }
        let poll = if app.scene_visible() {
            app.scene.governor.interval()
        } else if app.radar_visible() {
            Duration::from_millis(20)
        } else {
            Duration::from_millis(50)
        };
        if event::poll(poll).map_err(|e| e.to_string())? {
            let action = read_app_event(app)?;
            dispatch(session, app, action);
        }
        if app.quit {
            return watch.quit();
        }
    }
}

fn read_app_event(app: &mut TuiApp) -> Result<AppAction, String> {
    Ok(match event::read().map_err(|e| e.to_string())? {
        Event::Key(k) if k.kind == KeyEventKind::Press => app.on_key(k),
        Event::Mouse(m) => app.on_mouse(m),
        Event::Resize(_, _) => {
            app.radar.scope = Default::default();
            app.minimap_radar.scope = Default::default();
            AppAction::Terminal(TerminalAction::None)
        }
        _ => AppAction::Terminal(TerminalAction::None),
    })
}

/// Apply the operator's mouse-capture choice to the live terminal. Off lets
/// the terminal select and copy text; keyboard keeps working either way.
pub(super) fn set_mouse_capture(on: bool) {
    if !ALT_SCREEN.load(Ordering::SeqCst) {
        return;
    }
    let mut stdout = std::io::stdout();
    let _ = if on {
        crossterm::execute!(stdout, crossterm::event::EnableMouseCapture)
    } else {
        crossterm::execute!(stdout, crossterm::event::DisableMouseCapture)
    };
}
