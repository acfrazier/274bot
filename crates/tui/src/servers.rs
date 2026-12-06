//! Servers popup: non-blocking SQLite server-roster CRUD (S9e, C6 parity).
//!
//! Mirrors the panel Servers window over the exact same `frontend-core`
//! commands (`AddServer`, `AddServerPreset`, `EditServer`, `RemoveServer`).
//! Keys return a [`ServersIntent`] that `TuiSession` submits asynchronously
//! without blocking the terminal loop on SQLite I/O.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Widget, Wrap};

use frontend_core::server_roster::{
    format_login_key_text, format_worlds_text, parse_login_key_text, parse_worlds_text,
    LaunchProfile, LaunchTransport, ServerRoster, StoreVersion,
};

/// Mutable presentation state for the TUI Servers overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServersState {
    pub open: bool,
    /// 0 selected server, 1 name, 2 vault, 3 revision, 4 transport, 5 worlds,
    /// 6 login_key, 7 members, 8 plaintext_offhost, 9 [save edit],
    /// 10 [add custom], 11 [remove], 12 [add shipped preset].
    pub row: usize,
    pub selected_index: usize,
    pub preset_index: usize,
    pub target_name: String,
    pub name_scratch: String,
    pub vault_scratch: String,
    pub revision: u16,
    pub transport: LaunchTransport,
    pub worlds_scratch: String,
    pub login_key_scratch: String,
    pub members: Option<bool>,
    pub allow_plaintext_offhost: bool,
    pub local_error: Option<String>,
    pub reopened: bool,
    pub synced_version: Option<StoreVersion>,
}

impl Default for ServersState {
    fn default() -> Self {
        Self {
            open: false,
            row: 0,
            selected_index: 0,
            preset_index: 0,
            target_name: String::new(),
            name_scratch: String::new(),
            vault_scratch: String::new(),
            revision: 289,
            transport: LaunchTransport::Tcp,
            worlds_scratch: "1:127.0.0.1:44594:1:127.0.0.1:1080".into(),
            login_key_scratch: "engine-dir".into(),
            members: None,
            allow_plaintext_offhost: false,
            local_error: None,
            reopened: false,
            synced_version: None,
        }
    }
}

/// What one key press in the Servers popup asks of `TuiSession`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServersIntent {
    None,
    SelectNext,
    SaveEdit,
    AddCustom,
    Remove,
    AddPreset,
    CyclePreset,
}

impl ServersState {
    pub fn reopen(&mut self) {
        self.open = true;
        self.reopened = true;
        self.row = 0;
        self.local_error = None;
    }

    pub fn fill_from_roster(&mut self, roster: &ServerRoster) {
        self.synced_version = Some(roster.version());
        let servers = &roster.servers().servers;
        if servers.is_empty() {
            self.selected_index = 0;
            self.target_name.clear();
            return;
        }
        if self.selected_index >= servers.len() {
            self.selected_index = 0;
        }
        let profile = &servers[self.selected_index];
        self.target_name.clone_from(&profile.name);
        self.name_scratch.clone_from(&profile.name);
        self.vault_scratch.clone_from(&profile.vault);
        self.revision = profile.revision;
        self.transport = profile.transport;
        self.worlds_scratch = format_worlds_text(&profile.worlds);
        self.login_key_scratch = format_login_key_text(&profile.login_key);
        self.members = profile.members;
        self.allow_plaintext_offhost = profile.allow_plaintext_offhost;
        self.local_error = None;
    }

    /// Reload only when reopened or when the durable roster version advances,
    /// keeping the operator's typed draft intact after a refused edit.
    pub fn sync_from_roster_if_changed(&mut self, roster: &ServerRoster) -> bool {
        let reopened = std::mem::take(&mut self.reopened);
        if !reopened && self.synced_version == Some(roster.version()) {
            return false;
        }
        self.fill_from_roster(roster);
        true
    }

    pub fn build_profile(&self) -> Result<LaunchProfile, String> {
        let name = self.name_scratch.trim().to_string();
        if name.is_empty() {
            return Err("server name is required".into());
        }
        let vault = self.vault_scratch.trim().to_string();
        if vault.is_empty() {
            return Err("vault component is required".into());
        }
        let worlds = parse_worlds_text(&self.worlds_scratch)?;
        let login_key = parse_login_key_text(&self.login_key_scratch)?;
        Ok(LaunchProfile {
            name,
            revision: self.revision,
            transport: self.transport,
            worlds,
            login_key,
            vault,
            members: self.members,
            allow_plaintext_offhost: self.allow_plaintext_offhost,
        })
    }

    pub fn on_key(
        &mut self,
        key: KeyEvent,
        server_count: usize,
        preset_count: usize,
    ) -> ServersIntent {
        let is_text_row = matches!(self.row, 1 | 2 | 5 | 6);
        match key.code {
            KeyCode::Esc => {
                self.open = false;
                ServersIntent::None
            }
            KeyCode::Up | KeyCode::BackTab => {
                self.row = self.row.saturating_sub(1);
                ServersIntent::None
            }
            KeyCode::Char('k') if !is_text_row => {
                self.row = self.row.saturating_sub(1);
                ServersIntent::None
            }
            KeyCode::Down | KeyCode::Tab => {
                self.row = (self.row + 1).min(12);
                ServersIntent::None
            }
            KeyCode::Char('j') if !is_text_row => {
                self.row = (self.row + 1).min(12);
                ServersIntent::None
            }
            KeyCode::Right | KeyCode::Left if self.row == 12 && preset_count > 0 => {
                self.preset_index = (self.preset_index + 1) % preset_count;
                ServersIntent::CyclePreset
            }
            KeyCode::Enter | KeyCode::Char(' ') if !is_text_row || key.code == KeyCode::Enter => {
                self.enter_row(self.row, server_count, preset_count)
            }
            KeyCode::Char(c) if is_text_row => {
                self.text_scratch(self.row).push(c);
                ServersIntent::None
            }
            KeyCode::Backspace if is_text_row => {
                self.text_scratch(self.row).pop();
                ServersIntent::None
            }
            _ => ServersIntent::None,
        }
    }

    /// The scratch text of row `row` (1, 2, 5 or 6).
    fn text_scratch(&mut self, row: usize) -> &mut String {
        match row {
            1 => &mut self.name_scratch,
            2 => &mut self.vault_scratch,
            5 => &mut self.worlds_scratch,
            _ => &mut self.login_key_scratch,
        }
    }

    /// What `Enter` on row `row` does: cycle the server, flip a setting
    /// or run the row's action.
    fn enter_row(&mut self, row: usize, server_count: usize, preset_count: usize) -> ServersIntent {
        match row {
            0 if server_count > 0 => {
                self.selected_index = (self.selected_index + 1) % server_count;
                ServersIntent::SelectNext
            }
            3 => cycle_revision(self),
            4 => cycle_transport(self),
            7 => cycle_members(self),
            8 => {
                if self.transport == LaunchTransport::Tcp {
                    self.allow_plaintext_offhost = !self.allow_plaintext_offhost;
                }
                ServersIntent::None
            }
            1 | 2 | 5 | 6 => {
                self.row = (self.row + 1).min(12);
                ServersIntent::None
            }
            _ => enter_actions(row, preset_count),
        }
    }
}

/// The revision row's cycle: 274 → 289 → 377 → 274.
fn cycle_revision(state: &mut ServersState) -> ServersIntent {
    state.revision = match state.revision {
        274 => 289,
        289 => 377,
        _ => 274,
    };
    ServersIntent::None
}

/// The transport row's cycle: tcp ↔ wss, dropping the plaintext grant
/// when moving to wss.
fn cycle_transport(state: &mut ServersState) -> ServersIntent {
    state.transport = match state.transport {
        LaunchTransport::Tcp => {
            state.allow_plaintext_offhost = false;
            LaunchTransport::Wss
        }
        LaunchTransport::Wss => LaunchTransport::Tcp,
    };
    ServersIntent::None
}

/// The members row's cycle: auto → true → false → auto.
fn cycle_members(state: &mut ServersState) -> ServersIntent {
    state.members = match state.members {
        None => Some(true),
        Some(true) => Some(false),
        Some(false) => None,
    };
    ServersIntent::None
}

/// The action rows' intents: save, add, remove and the preset add.
fn enter_actions(row: usize, preset_count: usize) -> ServersIntent {
    match row {
        9 => ServersIntent::SaveEdit,
        10 => ServersIntent::AddCustom,
        11 => ServersIntent::Remove,
        12 if preset_count > 0 => ServersIntent::AddPreset,
        _ => ServersIntent::None,
    }
}

/// Drawable TUI overlay for the shared durable server roster.
pub struct ServersPane<'a> {
    pub roster: Option<&'a ServerRoster>,
    pub available_presets: &'a [LaunchProfile],
    pub pending: bool,
    pub status: Option<&'a str>,
    pub error: Option<&'a str>,
    pub state: &'a ServersState,
}

impl Widget for ServersPane<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let popup = centered(area, 76, 22);
        Clear.render(popup, buf);
        let lines = pane_lines(
            self.roster,
            self.available_presets,
            self.state,
            self.pending,
            self.status,
            self.error,
        );
        Paragraph::new(lines)
            .block(
                Block::default()
                    .title(" Servers (Up/Down, Enter, Esc) ")
                    .borders(Borders::ALL),
            )
            .wrap(Wrap { trim: false })
            .render(popup, buf);
    }
}

/// The popup's lines: the roster header, the form rows and the pending,
/// status and error notices.
fn pane_lines(
    roster: Option<&ServerRoster>,
    presets: &[LaunchProfile],
    state: &ServersState,
    pending: bool,
    status: Option<&str>,
    error: Option<&str>,
) -> Vec<Line<'static>> {
    let mark = |row| if state.row == row { "> " } else { "  " };
    let header = roster_header(roster);
    let selected_label = if state.target_name.is_empty() {
        "<none>".into()
    } else {
        state.target_name.clone()
    };
    let transport = transport_label(state.transport);
    let members = members_label(state.members);
    let preset_label = presets
        .get(state.preset_index)
        .or_else(|| presets.first())
        .map_or_else(
            || "none available".to_string(),
            |preset| format!("{} (Left/Right to cycle)", preset.name),
        );
    let mut lines = vec![
        Line::from(header),
        Line::from(format!("{}server:    {}", mark(0), selected_label)),
        Line::from(format!("{}name:      {}", mark(1), state.name_scratch)),
        Line::from(format!("{}vault:     {}", mark(2), state.vault_scratch)),
        Line::from(format!("{}revision:  {}", mark(3), state.revision)),
        Line::from(format!("{}transport: {}", mark(4), transport)),
        Line::from(format!("{}worlds:    {}", mark(5), state.worlds_scratch)),
        Line::from(format!("{}login key: {}", mark(6), state.login_key_scratch)),
        Line::from(format!("{}members:   {}", mark(7), members)),
        Line::from(format!(
            "{}plaintext: {}",
            mark(8),
            state.allow_plaintext_offhost
        )),
        Line::from(format!("{}[save edit]", mark(9))),
        Line::from(format!("{}[add custom]", mark(10))),
        Line::from(format!("{}[remove selected]", mark(11))),
        Line::from(format!("{}[add preset: {}]", mark(12), preset_label)),
    ];
    if pending {
        lines.push(Line::from("Saving server roster..."));
    }
    if let Some(status) = status {
        lines.push(Line::from(status.to_string()));
    }
    if let Some(error) = state.local_error.as_deref().or(error) {
        lines.push(Line::from(format!("Error: {error}")));
    }
    lines
}

/// The roster header row, or the loading notice while it is absent.
fn roster_header(roster: Option<&ServerRoster>) -> String {
    match roster {
        Some(roster) => format!(
            "Saved roster v{} ({} servers) — edits apply on next selection",
            roster.version().get(),
            roster.servers().servers.len()
        ),
        None => "Server profiles are still loading...".into(),
    }
}

/// The transport's label.
fn transport_label(transport: LaunchTransport) -> &'static str {
    match transport {
        LaunchTransport::Tcp => "tcp",
        LaunchTransport::Wss => "wss",
    }
}

/// The members setting's label.
fn members_label(members: Option<bool>) -> &'static str {
    match members {
        None => "auto",
        Some(true) => "true",
        Some(false) => "false",
    }
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width.saturating_sub(2)).max(20);
    let h = height.min(area.height.saturating_sub(2)).max(10);
    Rect {
        x: area.x + area.width.saturating_sub(w) / 2,
        y: area.y + area.height.saturating_sub(h) / 2,
        width: w,
        height: h,
    }
}
