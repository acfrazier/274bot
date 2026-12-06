//! Panel's single-window Winit platform attachment.
use std::sync::Arc;

use dear_imgui_rs as imgui;
use dear_imgui_winit::{HiDpiMode, WinitPlatform, WinitPlatformError};
use winit::window::Window;

pub(super) fn attach_platform(
    context: &mut imgui::Context,
    window: &Arc<Window>,
) -> Result<WinitPlatform, WinitPlatformError> {
    let mut platform = WinitPlatform::new(context)?;

    platform.attach_window(Arc::clone(window), HiDpiMode::Locked(1.0), context)?;
    Ok(platform)
}
