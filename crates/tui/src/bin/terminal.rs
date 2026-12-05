//! Terminal raw-mode state, the run loop and headless/headed frames.

use super::*;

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

/// One pass of the headless loop: pump the session, print the proof lines,
/// and return the live run's exit code once it decided.
fn headless_step(session: &mut TuiSession, app: &mut TuiApp) -> Option<i32> {
    crate::frame_watch::beat();
    session.pump(app);
    let (code, lines) = session.live_status();
    write_proof_lines(&lines);
    code
}

/// One pass of the headed loop before it waits for input: pump the session,
/// hold the proof lines until the terminal is restored, and draw. Returns
/// the live run's exit code, without drawing, once it decided.
fn headed_frame<B: ratatui::backend::Backend>(
    session: &mut TuiSession,
    app: &mut TuiApp,
    terminal: &mut Terminal<B>,
    deferred: &mut Vec<ProofLine>,
) -> Result<Option<i32>, String> {
    crate::frame_watch::beat();
    session.pump(app);
    let (code, lines) = session.live_status();
    deferred.extend(lines);
    if code.is_some() {
        return Ok(code);
    }
    let _profile_frame = client::profiling::UI_FRAME.start();
    let params_data = session.bound().and_then(|profile| profile.game_data());
    session.loadouts_opened(app);
    session.servers_opened(app);
    terminal
        .draw(|frame| {
            let _profile_draw = client::profiling::UI_DRAW.start();
            app.draw(frame);
            app.draw_loadouts_overlay(frame, &session.loadouts);
            if app.servers_state.open {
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
            app.draw_params_overlay(frame, session.loadouts.store(), params_data.as_deref());
        })
        .map_err(|e| e.to_string())?;
    Ok(None)
}

/// The crossterm event loop. `--live` runs headed when a controlling
/// terminal is available and degrades to a headless pump loop otherwise, so
/// the PASS/FAIL still lands in CI; headed proof is held until after
/// terminal restore so it cannot paint into Ratatui rows.
pub(super) fn run_loop(mut session: TuiSession, mut app: TuiApp) -> Result<i32, String> {
    app.map_bake = session.map_desk.bake_gate().choice();
    if enable_raw_mode().is_err() {
        // No controlling terminal: pump the runner without drawing.
        let result = loop {
            if let Some(code) = headless_step(&mut session, &mut app) {
                break Ok(code);
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        return session.finish_live_exit(&mut app, result);
    }
    RAW_MODE.store(true, Ordering::SeqCst);
    let guard = TerminalGuard;
    let mut stdout = std::io::stdout();
    ALT_SCREEN.store(true, Ordering::SeqCst);
    let terminal = crossterm::execute!(
        stdout,
        EnterAlternateScreen,
        crossterm::event::EnableMouseCapture
    )
    .map_err(|e| format!("terminal setup: {e}"))
    .and_then(|()| {
        install_tui_panic_hook();
        crate::stderr_capture::capture();
        let backend = CrosstermBackend::new(stdout);
        Terminal::new(backend).map_err(|e| e.to_string())
    });
    let mut terminal = match terminal {
        Ok(terminal) => terminal,
        Err(error) => {
            drop(guard);
            return session.finish_live_exit(&mut app, Err(error));
        }
    };
    let mut deferred = Vec::new();
    let result = (|| loop {
        if let Some(code) = headed_frame(&mut session, &mut app, &mut terminal, &mut deferred)? {
            return Ok(code);
        }
        // The radar animates at the game's 50 fps client cycle; the other
        // panes only change on pump, so they keep the cheaper 20 Hz loop.
        let poll = if app.radar_visible() {
            Duration::from_millis(20)
        } else {
            Duration::from_millis(50)
        };
        if event::poll(poll).map_err(|e| e.to_string())? {
            // The app decides which pane, popup or overlay an event reaches
            // (params/loadouts come back as actions that need the session).
            // A resize invalidates the drawable radar scope now, before the
            // next pump; the draw that follows re-records it.
            let action = match event::read().map_err(|e| e.to_string())? {
                Event::Key(k) if k.kind == KeyEventKind::Press => app.on_key(k),
                Event::Mouse(m) => app.on_mouse(m),
                Event::Resize(_, _) => {
                    app.radar.scope = Default::default();
                    AppAction::None
                }
                _ => AppAction::None,
            };
            dispatch(&mut session, &mut app, action);
        }
        if app.quit {
            return if session.is_live_mode() {
                Err("live run stopped before completion".into())
            } else {
                Ok(0)
            };
        }
    })();

    drop(terminal);
    restore_terminal();
    let result = session.finish_live_exit(&mut app, result);
    write_proof_lines(&deferred);
    result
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
