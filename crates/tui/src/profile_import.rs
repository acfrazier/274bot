//! The rs2b0t profile import overlay: type the export file's path, read the
//! preview (nothing is written yet), choose what happens to profiles already
//! in the vault, confirm, read the report, and optionally delete the export
//! file. The flow itself is `frontend_core::rs2b0t_import::ProfileImport`,
//! owned by the binary; this overlay only holds the text it shows and turns
//! keys into [`ImportAction`]s.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use frontend_core::rs2b0t_import::{ConflictPolicy, Stage, PROFILE_FILE_NAME};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Widget, Wrap};

use crate::layout::centered;

/// What the overlay shows. The binary rebuilds it from the flow after each
/// action and while the import's writes settle. `lines` and `error` are
/// the flow's own, which it redacts as it builds them, so the derived
/// `Debug` holds no export password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportView {
    pub stage: Stage,
    /// The path being typed (Path stage).
    pub path: String,
    /// The preview or the report.
    pub lines: Vec<String>,
    pub error: Option<String>,
    pub policy: ConflictPolicy,
    /// Accounts the 289 client cannot log in with (the preview's count).
    pub unusable: usize,
    /// Whether those accounts are imported anyway.
    pub include_unusable: bool,
    /// Every write of the confirmed import has settled.
    pub settled: bool,
    pub can_delete: bool,
    pub delete_asked: bool,
    pub scroll: u16,
}

impl Default for ImportView {
    fn default() -> Self {
        Self {
            stage: Stage::Path,
            path: String::new(),
            lines: Vec::new(),
            error: None,
            policy: ConflictPolicy::Skip,
            unusable: 0,
            include_unusable: false,
            settled: false,
            can_delete: false,
            delete_asked: false,
            scroll: 0,
        }
    }
}

/// One step of the import, for the binary to run on its flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportAction {
    /// Read and preview the file at this path.
    Preview(String),
    Policy(ConflictPolicy),
    /// Import accounts the 289 client cannot log in with too (or not).
    IncludeUnusable(bool),
    /// Write the previewed import.
    Confirm,
    /// Back to the path, dropping the parsed file.
    Back,
    AskDelete,
    ConfirmDelete,
    CancelDelete,
    Close,
}

fn is_text(key: &KeyEvent) -> bool {
    !key.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
}

impl ImportView {
    pub fn hints(&self) -> &'static str {
        match self.stage {
            Stage::Path => "type the file path · Enter preview · Esc close",
            Stage::Preview if self.unusable > 0 && self.include_unusable => {
                "o skip/overwrite existing · u leave unusable accounts out · Enter/y import · Up/Down scroll · Esc back"
            }
            Stage::Preview if self.unusable > 0 => {
                "o skip/overwrite existing · u import unusable accounts too · Enter/y import · Up/Down scroll · Esc back"
            }
            Stage::Preview => {
                "o skip/overwrite existing · Enter/y import · Up/Down scroll · Esc back"
            }
            Stage::Report if self.delete_asked => "y delete the export file · n keep it",
            Stage::Report if self.can_delete => {
                "d delete the export file… · Up/Down scroll · Esc close"
            }
            Stage::Report => "Up/Down scroll · Esc close",
        }
    }

    /// One key: `None` keeps the overlay open with no action.
    pub fn on_key(&mut self, key: KeyEvent) -> Option<ImportAction> {
        match self.stage {
            Stage::Path => self.path_key(key),
            Stage::Preview => self.preview_key(key),
            Stage::Report if self.delete_asked => self.delete_key(key),
            Stage::Report => self.report_key(key),
        }
    }

    /// One key while the path field is edited.
    fn path_key(&mut self, key: KeyEvent) -> Option<ImportAction> {
        match key.code {
            KeyCode::Esc => Some(ImportAction::Close),
            KeyCode::Enter => Some(ImportAction::Preview(self.path.clone())),
            KeyCode::Backspace => {
                self.path.pop();
                None
            }
            KeyCode::Char(c) if is_text(&key) => {
                self.path.push(c);
                None
            }
            _ => None,
        }
    }

    /// One key on the preview stage.
    fn preview_key(&mut self, key: KeyEvent) -> Option<ImportAction> {
        match key.code {
            KeyCode::Esc | KeyCode::Char('b') => Some(ImportAction::Back),
            KeyCode::Enter | KeyCode::Char('y') => Some(ImportAction::Confirm),
            KeyCode::Char('o') => Some(ImportAction::Policy(match self.policy {
                ConflictPolicy::Skip => ConflictPolicy::Overwrite,
                ConflictPolicy::Overwrite => ConflictPolicy::Skip,
            })),
            KeyCode::Char('u') if self.unusable > 0 => {
                Some(ImportAction::IncludeUnusable(!self.include_unusable))
            }
            _ => {
                self.scroll_key(key.code);
                None
            }
        }
    }

    /// One key on the report stage while the delete question stands.
    fn delete_key(&mut self, key: KeyEvent) -> Option<ImportAction> {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                Some(ImportAction::ConfirmDelete)
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                Some(ImportAction::CancelDelete)
            }
            _ => None,
        }
    }

    /// One key on the report stage.
    fn report_key(&mut self, key: KeyEvent) -> Option<ImportAction> {
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => Some(ImportAction::Close),
            KeyCode::Char('d') if self.can_delete => Some(ImportAction::AskDelete),
            _ => {
                self.scroll_key(key.code);
                None
            }
        }
    }

    fn scroll_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Up | KeyCode::Char('k') => self.scroll_by_lines(-1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_by_lines(1),
            KeyCode::PageUp => self.scroll_by_lines(-10),
            KeyCode::PageDown => self.scroll_by_lines(10),
            KeyCode::Home => self.scroll = 0,
            _ => {}
        }
    }

    /// The wheel: three lines a notch.
    pub fn scroll_by(&mut self, delta: i32) {
        self.scroll_by_lines(delta.saturating_mul(3));
    }

    /// Scroll, stopping with the last line still at the top.
    fn scroll_by_lines(&mut self, delta: i32) {
        let last = u16::try_from(self.lines.len().saturating_sub(1)).unwrap_or(u16::MAX);
        let next = i32::from(self.scroll).saturating_add(delta);
        self.scroll = u16::try_from(next.max(0)).unwrap_or(u16::MAX).min(last);
    }

    /// Draw over `area`; returns the popup rectangle.
    pub fn render(&self, area: Rect, buf: &mut Buffer) -> Rect {
        let popup = centered(
            area,
            area.width.saturating_sub(6).max(30),
            area.height.saturating_sub(4).max(8),
        );
        Clear.render(popup, buf);
        let title = stage_title(self.stage, self.settled);
        let block = Block::default().borders(Borders::ALL).title(title);
        let inner = block.inner(popup);
        block.render(popup, buf);
        if inner.height < 2 {
            return popup;
        }
        let body = Rect::new(inner.x, inner.y, inner.width, inner.height - 1);
        let lines = import_lines(self.stage, self.error.as_deref(), &self.path, &self.lines);
        let scroll = if self.stage == Stage::Path {
            0
        } else {
            self.scroll
        };
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0))
            .render(body, buf);
        let footer = if self.delete_asked {
            "Delete the export file now? It cannot be undone. [y delete] [n keep]"
        } else {
            self.hints()
        };
        buf.set_stringn(
            inner.x,
            inner.y + inner.height - 1,
            footer,
            usize::from(inner.width),
            Style::default().add_modifier(Modifier::BOLD),
        );
        popup
    }
}

/// The body lines: the error notice over the stage's lines.
fn import_lines(
    stage: Stage,
    error: Option<&str>,
    path: &str,
    lines: &[String],
) -> Vec<Line<'static>> {
    let mut body: Vec<Line> = Vec::new();
    if let Some(error) = error {
        body.push(Line::styled(
            error.to_owned(),
            Style::default().add_modifier(Modifier::BOLD),
        ));
        body.push(Line::from(""));
    }
    body.extend(stage_lines(stage, path, lines));
    body
}

/// The popup's title for the stage.
fn stage_title(stage: Stage, settled: bool) -> &'static str {
    match stage {
        Stage::Path => " Import rs2b0t profiles ",
        Stage::Preview => " Import rs2b0t profiles · preview (nothing written yet) ",
        Stage::Report if settled => " Import rs2b0t profiles · report ",
        Stage::Report => " Import rs2b0t profiles · saving… ",
    }
}

/// The stage's body lines: the path prompt or the preview / report text.
fn stage_lines(stage: Stage, path: &str, lines: &[String]) -> Vec<Line<'static>> {
    match stage {
        Stage::Path => vec![
            Line::from(format!(
                "Path of the {PROFILE_FILE_NAME} file rs2b0t exported (Settings → export):"
            )),
            Line::styled(
                format!("> {path}_"),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Line::from(""),
            Line::from("The preview shows every account and setting before anything is written."),
            Line::from("That file holds your account passwords in plain text: keep it private."),
        ],
        Stage::Preview | Stage::Report => {
            lines.iter().map(|line| Line::from(line.clone())).collect()
        }
    }
}
