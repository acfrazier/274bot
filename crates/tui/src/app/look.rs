//! The TUI's saved look: its colour theme and its simple-layout choice.
//!
//! The operator changes them with a command; the new value shows at once
//! and the session saves it ([`Look::take_theme_write`]). Until the saved
//! value shows the same choice, the draft is the operator's and a refresh
//! of the saved preferences does not overwrite it.

use frontend_core::ThemePreset;

/// The theme and the layout choice, with what is waiting to be saved.
#[derive(Debug, Default)]
pub struct Look {
    pub theme: ThemePreset,
    pub simple_mode: bool,
    theme_write: Option<ThemePreset>,
    simple_write: Option<bool>,
    theme_held: bool,
    simple_held: bool,
}

impl Look {
    /// Show the next theme; it is saved on the next pump.
    pub fn cycle_theme(&mut self) {
        self.theme = self.theme.next();
        self.theme_write = Some(self.theme);
        self.theme_held = true;
    }

    /// Show `theme`; it is saved on the next pump when it changed.
    pub fn set_theme(&mut self, theme: ThemePreset) {
        if self.theme != theme {
            self.theme = theme;
            self.theme_write = Some(theme);
            self.theme_held = true;
        }
    }

    /// Switch the layout choice; it is saved on the next pump.
    pub fn toggle_simple_mode(&mut self) {
        self.simple_mode = !self.simple_mode;
        self.simple_write = Some(self.simple_mode);
        self.simple_held = true;
    }

    /// The theme to submit for saving, once.
    pub(crate) fn take_theme_write(&mut self) -> Option<ThemePreset> {
        self.theme_write.take()
    }

    /// The layout choice to submit for saving, once.
    pub(crate) fn take_simple_write(&mut self) -> Option<bool> {
        self.simple_write.take()
    }

    /// The save of the theme was refused: the saved value shows again.
    pub(crate) fn release_theme(&mut self) {
        self.theme_write = None;
        self.theme_held = false;
    }

    /// The save of the layout choice was refused: the saved value shows
    /// again.
    pub(crate) fn release_simple(&mut self) {
        self.simple_write = None;
        self.simple_held = false;
    }

    /// Follow the saved values. A choice the operator made stays until the
    /// saved value is the same.
    pub(crate) fn follow(&mut self, theme: ThemePreset, simple_mode: bool) {
        if self.theme_held {
            if self.theme_write.is_none() && theme == self.theme {
                self.theme_held = false;
            }
        } else {
            self.theme = theme;
        }
        if self.simple_held {
            if self.simple_write.is_none() && simple_mode == self.simple_mode {
                self.simple_held = false;
            }
        } else {
            self.simple_mode = simple_mode;
        }
    }
}

#[cfg(test)]
#[path = "look_tests.rs"]
mod tests;
