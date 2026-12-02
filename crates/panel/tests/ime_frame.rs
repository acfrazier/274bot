//! Runs on the OS main thread: macOS cannot create winit windows in libtest workers.
//! Use the same platform attachment as the panel without exposing a test-only API.
#[path = "../src/ime.rs"]
mod ime;

use std::sync::Arc;

use dear_imgui_rs as imgui;
use dear_imgui_winit::{WinitPlatform, WinitPlatformError};
use winit::application::ApplicationHandler;
use winit::event::{Ime, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowId};

#[derive(Default)]
struct ImeFrame {
    result: Option<Result<ImeObservation, WinitPlatformError>>,
}

struct ImeObservation {
    preedit: Option<String>,
    committed: String,
    cancelled_on_focus_loss: bool,
    window_released: bool,
}

fn draw_input(
    context: &mut imgui::Context,
    platform: &mut WinitPlatform,
    window: &Window,
    text: &mut String,
    x: f32,
    focus: bool,
) -> Result<(), WinitPlatformError> {
    platform.prepare_frame(context, window)?;
    let ui = context.frame();
    ui.window("ime")
        .position([x, 20.0], imgui::Condition::Always)
        .size([300.0, 150.0], imgui::Condition::Always)
        .build(|| {
            if focus {
                ui.set_keyboard_focus_here();
            }
            ui.input_text("##field", text).build();
        });
    platform.prepare_render(ui, window)?;
    let _ = context.render_legacy();
    Ok(())
}

fn exercise_ime(window: Arc<Window>) -> Result<ImeObservation, WinitPlatformError> {
    #[expect(
        clippy::disallowed_methods,
        reason = "integration test clears the ini on the next line"
    )]
    let mut context = imgui::Context::create();
    let _ = context.set_ini_filename(None::<String>);
    let mut platform = ime::attach_platform(&mut context, &window)?;
    // This test exercises native input, not GPU drawing.
    context
        .font_atlas()
        .try_claim_legacy_renderer()
        .expect("legacy font atlas for the IME test")
        .build();

    let mut text = String::new();
    for frame in 0..4 {
        draw_input(
            &mut context,
            &mut platform,
            &window,
            &mut text,
            20.0,
            frame == 0,
        )?;
    }
    let send = |platform: &mut WinitPlatform, context: &mut imgui::Context, event| {
        platform.handle_window_event(context, window.id(), &event)
    };
    send(&mut platform, &mut context, WindowEvent::Ime(Ime::Enabled))?;
    send(
        &mut platform,
        &mut context,
        WindowEvent::Ime(Ime::Preedit("か".into(), Some((3, 3)))),
    )?;
    draw_input(&mut context, &mut platform, &window, &mut text, 40.0, false)?;
    let preedit = context
        .ime_preedit()
        .map(|preedit| preedit.text().to_owned());
    send(
        &mut platform,
        &mut context,
        WindowEvent::Ime(Ime::Commit("漢字".into())),
    )?;
    draw_input(&mut context, &mut platform, &window, &mut text, 40.0, false)?;

    send(
        &mut platform,
        &mut context,
        WindowEvent::Ime(Ime::Preedit("か".into(), Some((3, 3)))),
    )?;
    let composing = context.has_ime_preedit();
    send(&mut platform, &mut context, WindowEvent::Focused(false))?;
    let cancelled_on_focus_loss = composing && !context.has_ime_preedit();

    let weak_window = Arc::downgrade(&window);
    drop(platform.detach_window(&mut context)?);
    drop(window);
    Ok(ImeObservation {
        preedit,
        committed: text,
        cancelled_on_focus_loss,
        window_released: weak_window.upgrade().is_none(),
    })
}

impl ApplicationHandler for ImeFrame {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.result.is_some() {
            return;
        }
        let window = Arc::new(
            event_loop
                .create_window(
                    Window::default_attributes()
                        .with_visible(false)
                        .with_title("panel IME regression"),
                )
                .expect("hidden IME test window"),
        );
        self.result = Some(exercise_ime(window));
        event_loop.exit();
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
}

fn main() {
    #[cfg(target_os = "linux")]
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        println!("ime_frame skipped: no desktop display; run under Xvfb to exercise winit");
        return;
    }
    // Every macOS run of a windowless AppKit process registers its binary in
    // System Settings' background-app list, and cargo's hashed test names make
    // each build a new entry. Run it on a dev Mac only on request (a Tart guest
    // is the usual place); CI runs it under Xvfb.
    #[cfg(target_os = "macos")]
    if std::env::var_os("PANEL_GUI_TESTS").is_none() {
        println!("ime_frame skipped: set PANEL_GUI_TESTS=1 to open a winit window on macOS");
        return;
    }
    let mut builder = EventLoop::builder();
    // A bare test binary would otherwise launch as a Regular app: a Dock
    // icon, a menu bar, and focus taken from whatever the user is doing.
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder
            .with_activation_policy(ActivationPolicy::Accessory)
            .with_default_menu(false)
            .with_activate_ignoring_other_apps(false);
    }
    let event_loop = builder.build().expect("IME test event loop");
    let mut app = ImeFrame::default();
    event_loop
        .run_app(&mut app)
        .expect("IME test event loop run");
    // Assert outside the macOS delegate's non-unwinding FFI boundary.
    let observed = app
        .result
        .expect("event loop ran the IME regression")
        .expect("Winit handled the IME frame and events");
    assert_eq!(observed.preedit.as_deref(), Some("か"));
    assert_eq!(observed.committed, "漢字");
    assert!(observed.cancelled_on_focus_loss);
    assert!(
        observed.window_released,
        "detaching must release the Winit window"
    );
    println!("ime_frame: preedit survived caret movement, commit reached InputText, and focus loss cancelled composition");
}
