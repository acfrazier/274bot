//! The New profile overlay: the shared profile form's blank row
//! (`frontend_core::ProfileEditor`, opened by `OpenNewProfileForm`),
//! rendered for the terminal. The editor is owned by the binary; this
//! view only holds what the overlay shows (the typed username, the
//! password's length and the form's save notice) and which field takes
//! typing. Keys go to the binary as `crate::app::ProfileAction::NewProfileKey`, which
//! edits the editor's draft and saves it through `CreateProfile`, so
//! the profile logic stays in frontend-core, shared with the panel.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Widget, Wrap};

use crate::layout::centered;

/// Which field of the form takes typing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NewProfileField {
    #[default]
    Username,
    Password,
}

impl NewProfileField {
    /// The other field (Tab and the arrow keys move between them).
    pub fn other(self) -> Self {
        match self {
            Self::Username => Self::Password,
            Self::Password => Self::Username,
        }
    }
}

/// What the overlay shows. The binary rebuilds it from the editor after
/// each key and after each pump while the form's save settles. The
/// password itself is never copied here: only its length, so the
/// derived `Debug` holds no password.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewProfileView {
    pub username: String,
    pub password_len: usize,
    pub field: NewProfileField,
    /// The form's save refusal or failure, shown over
    /// `frontend_core::NOTHING_SAVED`.
    pub error: Option<String>,
    /// The form's save is still being written.
    pub saving: bool,
    /// The form opened by itself because the vault has no profile yet (not
    /// from a key): it says so, so the first keys typed are understood to
    /// go into it.
    pub first_run: bool,
}

impl NewProfileView {
    pub fn hints(&self) -> &'static str {
        if self.saving {
            "saving the profile…"
        } else {
            "Tab next field · Enter save · Esc close"
        }
    }

    /// Draw over `area`; returns the popup rectangle. The labels are
    /// built to fit the popup's width, so no label truncates: the
    /// username field keeps its last cells on screen and the password
    /// mask is capped, with its length named when it is longer.
    pub fn render(&self, area: Rect, buf: &mut Buffer) -> Rect {
        let popup_width = 56.min(area.width);
        let width = usize::from(popup_width.saturating_sub(2));
        let field_width = width.saturating_sub(11);
        let lines = self.form_lines(field_width);
        let extra_error_rows = self.error.as_deref().map_or(0, |error| {
            wrapped_rows(error, width.max(1)).saturating_sub(1)
        });
        let height =
            u16::try_from((lines.len() + extra_error_rows + 3).max(11)).unwrap_or(u16::MAX);
        let popup = centered(area, 56, height);
        Clear.render(popup, buf);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(" New profile ");
        let inner = block.inner(popup);
        block.render(popup, buf);
        if inner.height < 2 || inner.width < 12 {
            return popup;
        }
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let width = usize::from(inner.width);
        Paragraph::new(lines).wrap(Wrap { trim: false }).render(
            Rect::new(inner.x, inner.y, inner.width, inner.height - 1),
            buf,
        );
        buf.set_stringn(
            inner.x,
            inner.y + inner.height - 1,
            self.hints(),
            width,
            bold,
        );
        popup
    }

    /// The form's lines: the intro, the two fields and the error, saving
    /// or save footer.
    fn form_lines(&self, field_width: usize) -> Vec<Line<'static>> {
        let username = tail(&self.username, field_width);
        let mask = "*".repeat(self.password_len.min(field_width));
        let mut password = mask;
        if self.password_len > field_width {
            password = format!("{} ({})", "*".repeat(field_width), self.password_len);
            password = tail(&password, field_width + 1);
        }
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let intro = if self.first_run {
            "No profiles yet: add your first account."
        } else {
            "Add a game account to the vault."
        };
        let mut lines = vec![
            Line::from(intro),
            Line::from("Type the account's own username and password."),
            Line::from(""),
            field_line(
                "Username",
                username,
                self.field == NewProfileField::Username,
                bold,
            ),
            field_line(
                "Password",
                password,
                self.field == NewProfileField::Password,
                bold,
            ),
            Line::from(""),
        ];
        if let Some(error) = &self.error {
            lines.push(Line::styled(error.clone(), Style::default().fg(Color::Red)));
            lines.push(Line::from(frontend_core::NOTHING_SAVED));
        } else if self.saving {
            lines.push(Line::from("Saving…"));
        } else {
            lines.push(Line::styled("[Save Enter]  [Close Esc]", bold));
        }
        lines
    }
}

/// One field line of the form: its marker, label, value and the bold of
/// the field that takes typing.
fn field_line(label: &str, value: String, active: bool, bold: Style) -> Line<'static> {
    Line::styled(
        format!("{}{label}: {value}_", marker(active)),
        if active { bold } else { Style::default() },
    )
}

/// Count the rows used by paragraph word wrapping.
fn wrapped_rows(text: &str, width: usize) -> usize {
    let width = width.max(1);
    text.split('\n')
        .map(|line| {
            let mut rows = 0;
            let mut used: usize = 0;
            let mut has_content = false;
            for word in line.split_whitespace() {
                let word_width = Span::raw(word).width();
                if has_content && used.saturating_add(1).saturating_add(word_width) <= width {
                    used += 1 + word_width;
                    continue;
                }
                if has_content {
                    rows += 1;
                }
                let wrapped = word_width.div_ceil(width);
                let remainder = word_width % width;
                rows += wrapped.saturating_sub(1);
                used = if remainder == 0 { width } else { remainder };
                has_content = true;
            }
            if has_content || line.is_empty() {
                rows + 1
            } else {
                rows
            }
        })
        .sum()
}

fn marker(active: bool) -> &'static str {
    if active {
        "> "
    } else {
        "  "
    }
}

/// The last `width` characters of `text`, so the end of a typed field
/// (where the cursor sits) stays on screen.
fn tail(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width {
        return text.to_string();
    }
    text.chars().skip(count - width).collect()
}
