//! Frame present (task 6): the `PresentTarget` seam a rendered `FrameOutput`
//! is handed to — `Window` (standalone `client-play`: the client owns the
//! winit + softbuffer surface and blits its frame) or `Textures`
//! (host-owned: the client hands the output to the target and the host
//! binds the textures; on the CPU path that is an upload/blit, on the GPU
//! path a texture handoff). `pack_rgb` is always-on so the pixel layout
//! compiles headless; only the `WindowTarget` surface is feature-gated.

use crate::client::game_shell::GameShell;
use crate::render::backend::FrameOutput;

/// Pack a PixMap pixel into the softbuffer `u32` layout.
///
/// PixMap pixels are `0x00RRGGBB` in the low 24 bits of an `i32`; softbuffer
/// wants one `u32` per pixel in the same 0x00RRGGBB layout.
pub fn pack_rgb(pix: i32) -> u32 {
    (pix as u32) & 0x00ff_ffff
}

/// A surface a rendered frame is handed to. The client drives every target
/// through this trait, so no consumer mentions softbuffer:
///
/// - `WindowTarget`: the client owns the surface (`client-play --window`)
///   and blits its `FrameOutput::PixMap` into it.
/// - `TexturesTarget`: host-owned — the target receives the `FrameOutput`
///   and the host binds the textures (CPU: upload/blit; GPU, task 7:
///   texture handoff).
pub trait PresentTarget {
    /// Pump one batch of input into `shell`. `false` once the target is
    /// gone (the window closed) — the run loop stops the machine. A
    /// host-owned target has no input and always returns `true`.
    fn poll(&mut self, shell: &mut GameShell) -> bool;
    /// Hand `frame` to the target: the window path blits a `PixMap`; the
    /// textures path hands the output to the host.
    fn present(&mut self, frame: FrameOutput);
}

/// The `Window` present path: a winit + softbuffer surface the client owns
/// (standalone `client-play`). `present` packs the `PixMap` (via `pack_rgb`)
/// into the softbuffer `u32` layout and presents; `poll` pumps one batch of
/// winit events into the `GameShell`.
///
/// The surface is `window`-feature-gated: a target with no live surface
/// (`headless()`, or a build without the feature) counts accepted frames
/// and drops them — the same degrade softbuffer applies to an
/// occluded/lost surface.
pub struct WindowTarget {
    /// The winit + softbuffer surface, when compiled in and opened.
    #[cfg(feature = "window")]
    present: Option<window::WinitWindow>,
    /// Frames accepted by this target. Surface-less targets still count:
    /// the dispatch is surface-independent.
    frames: u64,
}

impl WindowTarget {
    /// Create the fixed-size applet window (765×503 applet). The window is
    /// sized in physical pixels and non-resizable so present, surface, and
    /// the `apply_mouse_*` coordinates share the 1:1 applet pixel space: no
    /// resize-to-fit, no upscale.
    #[cfg(feature = "window")]
    pub fn open(width: u32, height: u32, title: &str) -> Result<Self, PresentError> {
        Ok(WindowTarget {
            present: Some(window::WinitWindow::open(width, height, title)?),
            frames: 0,
        })
    }

    /// A target with no live surface: accepted frames are counted and
    /// dropped (the closed-window path). The dispatch test drives the
    /// window path this way; headless builds never construct one.
    pub fn headless() -> Self {
        WindowTarget {
            #[cfg(feature = "window")]
            present: None,
            frames: 0,
        }
    }

    /// Frames accepted by this target (diagnostic; the dispatch test asserts
    /// the window path receives frames).
    pub fn frames(&self) -> u64 {
        self.frames
    }
}

impl PresentTarget for WindowTarget {
    fn poll(&mut self, _shell: &mut GameShell) -> bool {
        #[cfg(feature = "window")]
        if let Some(window) = self.present.as_mut() {
            return window.poll(_shell);
        }
        true
    }

    fn present(&mut self, _frame: FrameOutput) {
        if !_frame.is_fresh() {
            return;
        }
        self.frames += 1;
        #[cfg(feature = "window")]
        if let Some(window) = self.present.as_mut() {
            match _frame {
                FrameOutput::PixMap(frame) => {
                    window.blit(&frame.pixels, frame.width as u32, frame.height as u32);
                }
                FrameOutput::Texture(handle) => {
                    // No wgpu surface here (softbuffer owns the window):
                    // copy the GPU frame back and blit it. The GPU backend
                    // never reads back; this is the window consumer's own
                    // copy.
                    let pixels = handle.read_back();
                    window.blit(&pixels, handle.width(), handle.height());
                }
                FrameOutput::Refused(_) => {}
            }
        }
    }
}

/// The `Textures` present path: host-owned. The client hands each rendered
/// `FrameOutput` to the target; the host (the 274bot panel, later) takes it
/// and binds the textures — on the CPU path an upload/blit, on the GPU path
/// (task 7) a texture handoff. This crate owns only the handoff: the target
/// retains the newest frame until the host takes it.
#[derive(Default)]
pub struct TexturesTarget {
    frame: Option<FrameOutput>,
}

impl TexturesTarget {
    pub fn new() -> Self {
        TexturesTarget { frame: None }
    }

    /// The newest handed frame, if the host has not taken it yet.
    pub fn take_frame(&mut self) -> Option<FrameOutput> {
        self.frame.take()
    }
}

impl PresentTarget for TexturesTarget {
    fn poll(&mut self, _shell: &mut GameShell) -> bool {
        true // host-owned: no window to close, no input to pump
    }

    fn present(&mut self, frame: FrameOutput) {
        if frame.is_fresh() {
            self.frame = Some(frame);
        }
    }
}

#[cfg(feature = "window")]
pub use window::PresentError;

#[cfg(feature = "window")]
mod window {
    use std::error::Error;
    use std::fmt;
    use std::num::NonZeroU32;
    use std::sync::Arc;
    use std::time::Duration;

    use winit::application::ApplicationHandler;
    use winit::dpi::PhysicalSize;
    use winit::error::EventLoopError;
    use winit::event::{ElementState, KeyEvent, MouseButton, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, EventLoop};
    use winit::keyboard::{Key, NamedKey};
    use winit::platform::pump_events::EventLoopExtPumpEvents;
    #[cfg(all(windows, feature = "headed-fixture"))]
    use winit::platform::windows::EventLoopBuilderExtWindows;
    use winit::window::{Window, WindowId};

    use crate::client::game_shell::GameShell;
    use crate::client::key_codes::lookup;

    use super::pack_rgb;

    /// The winit + softbuffer window behind `WindowTarget`: owns the event
    /// loop and the 765×503 surface. `blit` packs the `PixMap` (via
    /// `pack_rgb`) into the softbuffer surface; `poll` pumps one batch of
    /// winit events into the `GameShell` Java fields. `WindowTarget` wraps
    /// the surface-owning piece so the present dispatch never mentions
    /// softbuffer.
    pub(super) struct WinitWindow {
        event_loop: EventLoop<()>,
        /// `Surface` borrows the display through `&Context`; keep it alive for
        /// the surface's lifetime even though nothing reads it after open.
        _context: softbuffer::Context<Arc<Window>>,
        surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
        window: Arc<Window>,
        /// `WindowEvent::MouseInput` carries no position; the last
        /// `CursorMoved` coordinates stand in for the Java `mouseDown` x/y.
        cursor: (i32, i32),
        closed: bool,
    }

    /// Why the window could not be created.
    #[derive(Debug)]
    pub enum PresentError {
        EventLoop(EventLoopError),
        Window(winit::error::OsError),
        Softbuffer(softbuffer::SoftBufferError),
        /// A zero `width`/`height` makes no sense for the fixed applet.
        InvalidSize(u32, u32),
    }

    impl WinitWindow {
        /// Create the fixed-size window (765×503 applet). The window is sized
        /// in physical pixels and non-resizable so present, surface, and the
        /// `apply_mouse_*` coordinates share the 1:1 applet pixel space: no
        /// resize-to-fit, no upscale.
        pub(super) fn open(width: u32, height: u32, title: &str) -> Result<Self, PresentError> {
            // Rust live tests run on a worker. Windows supports an event loop
            // created, pumped, presented and dropped on that same worker;
            // only the opt-in headed fixture may relax winit's main-thread guard.
            #[cfg(all(windows, feature = "headed-fixture"))]
            let event_loop = EventLoop::builder().with_any_thread(true).build()?;
            #[cfg(not(all(windows, feature = "headed-fixture")))]
            let event_loop = EventLoop::new()?;
            #[expect(
                deprecated,
                reason = "winit 0.30 pump driver creates the window before pumping, outside ApplicationHandler::resumed"
            )]
            let window = Arc::new(
                event_loop.create_window(
                    Window::default_attributes()
                        .with_title(title)
                        .with_inner_size(PhysicalSize::new(width, height))
                        .with_resizable(false),
                )?,
            );
            let context = softbuffer::Context::new(window.clone())?;
            let mut surface = softbuffer::Surface::new(&context, window.clone())?;
            let (w, h) = (
                NonZeroU32::new(width).ok_or(PresentError::InvalidSize(width, height))?,
                NonZeroU32::new(height).ok_or(PresentError::InvalidSize(width, height))?,
            );
            surface.resize(w, h)?;
            Ok(WinitWindow {
                event_loop,
                _context: context,
                surface,
                window,
                cursor: (-1, -1),
                closed: false,
            })
        }

        /// Pack `pixels` (`0x00RRGGBB` `i32`s) into the surface and present
        /// it. Frames are 765×503; anything shorter leaves the tail stale.
        pub(super) fn blit(&mut self, pixels: &[i32], width: u32, height: u32) {
            let mut buffer = match self.surface.buffer_mut() {
                Ok(buffer) => buffer,
                Err(_) => return, // window closed/occluded: nothing to present
            };
            let len = (width as usize).saturating_mul(height as usize);
            for (dst, src) in buffer.iter_mut().zip(pixels.iter().take(len)) {
                *dst = pack_rgb(*src);
            }
            let _ = buffer.present();
        }

        /// Pump one batch of winit events into `shell` via the Task 1
        /// `apply_*` helpers. Returns `false` once the window is closed or
        /// destroyed.
        pub(super) fn poll(&mut self, shell: &mut GameShell) -> bool {
            let mut app = PollApp {
                window: &self.window,
                cursor: &mut self.cursor,
                closed: &mut self.closed,
                shell,
            };
            let _ = self
                .event_loop
                .pump_app_events(Some(Duration::ZERO), &mut app);
            !self.closed
        }
    }

    impl fmt::Display for PresentError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                PresentError::EventLoop(e) => write!(f, "event loop: {e}"),
                PresentError::Window(e) => write!(f, "window: {e}"),
                PresentError::Softbuffer(e) => write!(f, "softbuffer: {e}"),
                PresentError::InvalidSize(w, h) => write!(f, "invalid size {w}x{h}"),
            }
        }
    }

    impl Error for PresentError {
        fn source(&self) -> Option<&(dyn Error + 'static)> {
            match self {
                PresentError::EventLoop(e) => Some(e),
                PresentError::Window(e) => Some(e),
                PresentError::Softbuffer(e) => Some(e),
                PresentError::InvalidSize(..) => None,
            }
        }
    }

    impl From<EventLoopError> for PresentError {
        fn from(e: EventLoopError) -> Self {
            PresentError::EventLoop(e)
        }
    }

    impl From<winit::error::OsError> for PresentError {
        fn from(e: winit::error::OsError) -> Self {
            PresentError::Window(e)
        }
    }

    impl From<softbuffer::SoftBufferError> for PresentError {
        fn from(e: softbuffer::SoftBufferError) -> Self {
            PresentError::Softbuffer(e)
        }
    }

    /// One poll's event sink: translates winit `WindowEvent`s into the
    /// `GameShell` while borrowing the `WinitWindow` state it writes back.
    struct PollApp<'a> {
        window: &'a Window,
        cursor: &'a mut (i32, i32),
        closed: &'a mut bool,
        shell: &'a mut GameShell,
    }

    impl ApplicationHandler<()> for PollApp<'_> {
        fn resumed(&mut self, _event_loop: &ActiveEventLoop) {}

        fn window_event(
            &mut self,
            _event_loop: &ActiveEventLoop,
            _window_id: WindowId,
            event: WindowEvent,
        ) {
            match event {
                WindowEvent::CloseRequested | WindowEvent::Destroyed => *self.closed = true,
                WindowEvent::CursorMoved { position, .. } => {
                    *self.cursor = (position.x as i32, position.y as i32);
                    self.shell
                        .apply_mouse_move(position.x as i32, position.y as i32);
                }
                WindowEvent::CursorLeft { .. } => {
                    *self.cursor = (-1, -1);
                    self.shell.apply_mouse_move(-1, -1);
                }
                WindowEvent::MouseInput { state, button, .. } => {
                    if state == ElementState::Pressed
                        && matches!(button, MouseButton::Left | MouseButton::Right)
                    {
                        if let Some(t) = &mut self.shell.ground_trace {
                            let size = self.window.inner_size();
                            let scale = self.window.scale_factor();
                            t.native = Some([
                                self.cursor.0 as i64,
                                self.cursor.1 as i64,
                                size.width as i64,
                                size.height as i64,
                                (scale * 1_000_000.0).round() as i64,
                                (size.width as f64 / scale * 1000.0).round() as i64,
                                (size.height as f64 / scale * 1000.0).round() as i64,
                            ]);
                        }
                    }
                    // Java buttons: 1 left, 2 right (GameShell.ts 152-167).
                    match (state, button) {
                        (ElementState::Pressed, MouseButton::Left) => {
                            self.shell.apply_mouse_down(1, self.cursor.0, self.cursor.1);
                        }
                        (ElementState::Pressed, MouseButton::Right) => {
                            self.shell.apply_mouse_down(2, self.cursor.0, self.cursor.1);
                        }
                        (ElementState::Released, MouseButton::Left | MouseButton::Right) => {
                            self.shell.apply_mouse_up();
                        }
                        _ => {}
                    }
                }
                WindowEvent::KeyboardInput { event, .. } => self.key_event(event),
                WindowEvent::Focused(focused) => self.shell.apply_focus(focused),
                _ => {}
            }
        }
    }

    impl PollApp<'_> {
        fn key_event(&mut self, event: KeyEvent) {
            let Some(name) = dom_key(&event.logical_key) else {
                return;
            };
            let Some(java) = lookup(&name) else {
                return;
            };
            self.shell
                .apply_key(event.state == ElementState::Pressed, java.code, java.ch);
        }
    }

    /// DOM `KeyboardEvent.key` string for a winit logical key, limited to the
    /// entries `key_codes::lookup` understands (KeyCodes.ts).
    fn dom_key(key: &Key) -> Option<String> {
        match key {
            Key::Character(c) => Some(c.to_string()),
            Key::Named(named) => {
                let name = match named {
                    NamedKey::ArrowLeft => "ArrowLeft",
                    NamedKey::ArrowRight => "ArrowRight",
                    NamedKey::ArrowUp => "ArrowUp",
                    NamedKey::ArrowDown => "ArrowDown",
                    // winit 0.30 has no NamedKey::NumpadEnter (keyboard-types
                    // 0.7 moved numpad keys to KeyCode); NamedKey::Enter also
                    // covers the Mac numpad Return key per the winit docs.
                    NamedKey::Enter => "Enter",
                    NamedKey::Backspace => "Backspace",
                    NamedKey::Tab => "Tab",
                    NamedKey::Space => " ",
                    NamedKey::Escape => "Escape",
                    _ => return None,
                };
                Some(name.to_string())
            }
            _ => None,
        }
    }
}
