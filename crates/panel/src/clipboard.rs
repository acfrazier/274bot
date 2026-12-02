//! Native OS clipboard backend for Dear ImGui.
//!
//! `dear-imgui-sys` disables Dear ImGui's built-in OS integration with `IMGUI_DISABLE_WIN32_FUNCTIONS` and
//! `IMGUI_DISABLE_OSX_FUNCTIONS`, so Dear ImGui's PlatformIO default clipboard
//! handlers are the **local-only** `ClipboardHandlerData` buffer — not the OS
//! pasteboard. Password-manager paste therefore never reaches InputText
//! (password fields still allow paste; cut/copy stay suppressed).
//!
//! Installing [`NativeClipboard`] via
//! [`dear_imgui_rs::Context::set_clipboard_backend`] replaces those handlers
//! with OS-backed get/set. Failures return `None` / no-op — never panic, never
//! log clipboard contents.

use arboard::Clipboard;
use dear_imgui_rs::ClipboardBackend;

/// System clipboard via `arboard` (macOS / Windows / Linux).
///
/// Construction is fallible at the OS layer; callers use [`NativeClipboard::try_new`]
/// and skip install when the platform clipboard cannot be opened.
pub struct NativeClipboard {
    inner: Clipboard,
}

impl NativeClipboard {
    /// Open the platform clipboard. `None` if the OS clipboard is unavailable.
    pub fn try_new() -> Option<Self> {
        match Clipboard::new() {
            Ok(inner) => Some(Self { inner }),
            Err(_) => None,
        }
    }
}

impl ClipboardBackend for NativeClipboard {
    fn get(&mut self) -> Option<String> {
        match self.inner.get_text() {
            Ok(text) if !text.is_empty() => Some(text),
            _ => None,
        }
    }

    fn set(&mut self, value: &str) {
        let _ = self.inner.set_text(value.to_owned());
    }
}

/// Install the native backend on an ImGui context when the OS clipboard opens.
///
/// Returns whether a backend was installed. Safe to call once after
/// `Context::create`; the context owns the backend for the window lifetime.
pub fn install_native_clipboard(context: &mut dear_imgui_rs::Context) -> bool {
    match NativeClipboard::try_new() {
        Some(backend) => {
            context.set_clipboard_backend(backend);
            true
        }
        None => false,
    }
}
