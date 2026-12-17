//! The cockpit's event loop over a TSP session: the same pump, the same
//! `AppAction` dispatch and the same quit path as the Ratatui loop, with
//! Tern's keys and pointer actions in place of the terminal's.

use super::*;
use crate::app::{SessionAction, TerminalAction};

use tern_sdk::{Event, Font, Input, Options, Session, Surface, SurfaceOptions};

use crate::layout::{Pane, Screen};
use crate::tern::cockpit::Cockpit;
use crate::tern::intent::{apply, Intent};
use crate::tern::keys::crossterm_key;
use crate::tern::style::CSS;
use crate::tern::svg_inventory::{self, ItemSvgs, Slot};
use crate::tern::svg_scene::LIMIT;
use crate::tern::view::{self, Scope};
use crate::tern::viewport::Viewport;

/// How long the loop waits for input while no scene is drawn.
const IDLE: Duration = Duration::from_millis(100);

struct Driver {
    tern: Session<Intent>,
    surface: Surface,
    viewport: Viewport,
    items: ItemSvgs,
    scope: Option<(String, (u32, u32))>,
}

/// Draw the cockpit in Tern when it answers, else run the Ratatui loop.
pub(super) fn run_tern(mut session: TuiSession, mut app: TuiApp) -> Result<i32, String> {
    let connected = Session::connect(Options::new().app("274bot"));
    let tern = match connected {
        Ok(Some(tern)) => tern,
        Ok(None) => {
            eprintln!("{TERN_FALLBACK}");
            return run_loop(session, app);
        }
        Err(error) => {
            eprintln!("{TERN_FALLBACK} ({error})");
            return run_loop(session, app);
        }
    };
    app.map_bake = session.map_desk.bake_gate().choice();
    app.viewport_residency = session.core.viewport_residency();
    app.focus_pane(Pane::View);
    crate::stderr_capture::capture();
    let result = Driver::open(tern).and_then(|mut driver| driver.run(&mut session, &mut app));
    crate::stderr_capture::restore();
    result
}

impl Driver {
    fn open(mut tern: Session<Intent>) -> Result<Self, String> {
        let err = |error: tern_sdk::Error| error.to_string();
        let surface = tern
            .open(
                SurfaceOptions::screen()
                    .title("274bot")
                    .font(Font::Sans)
                    .keep(false),
            )
            .map_err(err)?;
        tern.stylesheet(surface, "274bot", Some(CSS)).map_err(err)?;
        Ok(Self {
            tern,
            surface,
            viewport: Viewport::default(),
            items: ItemSvgs::default(),
            scope: None,
        })
    }

    fn run(&mut self, session: &mut TuiSession, app: &mut TuiApp) -> Result<i32, String> {
        loop {
            crate::frame_watch::beat();
            Viewport::gate(app);
            session.pump(app);
            self.draw(app)?;
            if app.quit {
                return self.finish();
            }
            let wait = if app.scene_visible() {
                app.scene.governor.interval()
            } else {
                IDLE
            };
            match self.tern.next(Some(wait)) {
                Ok(input) => self.handle(session, app, input),
                Err(tern_sdk::Error::InputClosed) => {
                    dispatch(session, app, AppAction::Session(SessionAction::Quit))
                }
                Err(error) => return Err(error.to_string()),
            }
            if !self.tern.is_open(self.surface) {
                dispatch(session, app, AppAction::Session(SessionAction::Quit));
            }
        }
    }

    fn finish(&mut self) -> Result<i32, String> {
        self.tern
            .close_surface(self.surface, false)
            .map_err(|error| error.to_string())?;
        Ok(0)
    }

    fn handle(&mut self, session: &mut TuiSession, app: &mut TuiApp, input: Option<Input<Intent>>) {
        let action = match input {
            Some(Input::Key(key)) if key.is("ctrl+c") => apply(app, Intent::Quit),
            Some(Input::Key(key)) => crossterm_key(&key)
                .map_or(AppAction::Terminal(TerminalAction::None), |key| {
                    app.on_key(key)
                }),
            Some(Input::Msg(intent, _)) => apply(app, intent),
            Some(Input::Event(Event::Error(error))) => {
                app.error = Some(format!("tern: {}", error.msg));
                AppAction::Terminal(TerminalAction::None)
            }
            _ => AppAction::Terminal(TerminalAction::None),
        };
        dispatch(session, app, action);
    }

    /// Upload the scope when it changed, then render the cockpit.
    fn draw(&mut self, app: &mut TuiApp) -> Result<(), String> {
        let started = Instant::now();
        let fresh = self.viewport.update(app);
        if fresh {
            self.upload_scope()?;
        }
        if self.viewport.svg().is_none() {
            self.scope = None;
        }
        let mut cockpit = Cockpit::of(app, &self.viewport);
        self.attach_thumbs(app, &mut cockpit);
        let scope = self
            .scope
            .as_ref()
            .map(|(blob, size)| Scope { blob, size: *size });
        let view = view::build(&cockpit, scope);
        self.tern
            .render(self.surface, view)
            .map_err(|error| error.to_string())?;
        if fresh {
            app.scene.frame_done(started.elapsed());
        }
        Ok(())
    }

    fn upload_scope(&mut self) -> Result<(), String> {
        let Some(svg) = self.viewport.svg().filter(|svg| svg.len() <= LIMIT) else {
            return Ok(());
        };
        let blob = self
            .tern
            .blob(svg.as_bytes().to_vec(), Some("image/svg+xml"))
            .map_err(|error| error.to_string())?;
        self.scope = Some((blob, self.viewport.size()));
        Ok(())
    }

    /// The inventory's thumbnails, only while the Bot tab shows them and the
    /// layout is not simple.
    fn attach_thumbs(&mut self, app: &mut TuiApp, cockpit: &mut Cockpit) {
        if app.screen != Screen::Bot || app.look.simple_mode || cockpit.inventory.is_empty() {
            return;
        }
        let slots: Vec<Slot> = cockpit
            .inventory
            .iter()
            .map(|(slot, _)| slot.clone())
            .collect();
        let tern = &mut self.tern;
        let mut upload = |svg: &str| {
            tern.blob(svg.as_bytes().to_vec(), Some("image/svg+xml"))
                .ok()
        };
        let blobs = svg_inventory::blobs(app, &mut self.items, &slots, &mut upload);
        for ((_, slot_blob), blob) in cockpit.inventory.iter_mut().zip(blobs) {
            *slot_blob = blob;
        }
    }
}
