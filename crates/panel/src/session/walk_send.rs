//! WalkTo send-to-fleet state and the session methods that drive it.

use super::*;
use frontend_core::command::FleetCommand;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkSendMode {
    Focused,
    Group,
}

/// One bot of the Send list. Whether it is checked is read from the shared
/// marked-bots set (the one the rail, Grid and Fleet use), never stored here.
#[derive(Debug, Clone)]
pub struct WalkSendRow {
    pub name: String,
    identity: frontend_core::ProfileIdentity,
    pub status: WalkSlotStatus,
}

impl WalkSendRow {
    /// Profile name for this send row.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Marked and able to walk.
    pub fn checked(&self, marks: &frontend_core::MarkedSelection) -> bool {
        self.status.is_eligible() && marks.contains(self.identity)
    }
}

/// Send control state. Eligibility rows are rebuilt on open/refresh, not
/// every frame; the checks and the Walk label follow the shared marks live.
/// The bot list is the rail membership when MultiBox has any.
#[derive(Debug, Clone)]
pub struct WalkSendState {
    pub mode: WalkSendMode,
    /// The Send window is open.
    pub open: bool,
    rows: Vec<WalkSendRow>,
    walk_label: String,
    /// The mode and count `walk_label` was built for.
    labelled: (WalkSendMode, usize),
}

impl Default for WalkSendState {
    fn default() -> Self {
        Self {
            mode: WalkSendMode::Focused,
            open: false,
            rows: Vec::new(),
            walk_label: "Walk".into(),
            labelled: (WalkSendMode::Focused, 0),
        }
    }
}

impl WalkSendState {
    pub fn rows(&self) -> &[WalkSendRow] {
        &self.rows
    }

    pub fn walk_label(&self) -> &str {
        &self.walk_label
    }

    pub fn checked_count(&self, marks: &frontend_core::MarkedSelection) -> usize {
        self.rows.iter().filter(|row| row.checked(marks)).count()
    }

    /// Bring the Walk label up to date with the marks. Formats only when the
    /// mode or the count changed, so an idle frame allocates nothing.
    pub fn sync_walk_label(&mut self, marks: &frontend_core::MarkedSelection) {
        let count = match self.mode {
            WalkSendMode::Focused => 0,
            WalkSendMode::Group => self.checked_count(marks),
        };
        if self.labelled == (self.mode, count) {
            return;
        }
        self.labelled = (self.mode, count);
        self.walk_label.clear();
        match self.mode {
            WalkSendMode::Focused => self.walk_label.push_str("Walk"),
            WalkSendMode::Group => {
                use std::fmt::Write as _;
                let _ = write!(self.walk_label, "Walk {count} bots");
            }
        }
    }
}

impl Session {
    fn walk_send_names(&self) -> Vec<String> {
        if !self.core.members().is_empty() {
            return self.core.members().to_vec();
        }
        if let Some(name) = self.focused_name() {
            return vec![name];
        }
        self.statuses
            .iter()
            .map(|s| s.username().to_owned())
            .collect()
    }

    fn fleet_identity(&self, name: &str) -> frontend_core::ProfileIdentity {
        self.core.profile_identity_or_synthetic(name)
    }

    pub fn refresh_walk_send(&mut self) {
        let names = self.walk_send_names();
        let mut rows = Vec::with_capacity(names.len());
        for name in names {
            let status = self.core.walk_slot_status(&name);
            let identity = self.fleet_identity(&name);
            rows.push(WalkSendRow {
                name,
                identity,
                status,
            });
        }
        self.walk_send.rows = rows;
        self.walk_send.sync_walk_label(self.fleet_model.marks());
    }

    /// Focused or Group. Entering Group with nothing marked marks the loaded, shown walkers
    /// that can walk.
    pub fn set_walk_send_mode(&mut self, mode: WalkSendMode) {
        self.walk_send.mode = mode;
        if mode == WalkSendMode::Group
            && self.walk_send.checked_count(self.fleet_model.marks()) == 0
        {
            let identities = self
                .walk_send
                .rows
                .iter()
                .filter(|row| {
                    row.status.is_eligible() && self.fleet_model.in_unmarked_scope(row.identity)
                })
                .map(|row| row.identity)
                .collect::<Vec<_>>();
            self.core.stage_mark_all(identities);
            self.submit(
                OperatorCommand::Fleet(FleetCommand::MarkAll),
                Targets::Application,
            );
        }
        self.walk_send.sync_walk_label(self.fleet_model.marks());
    }

    pub fn walk_send_all_eligible(&mut self) {
        let identities = self
            .walk_send
            .rows
            .iter()
            .filter(|row| row.status.is_eligible())
            .map(|row| row.identity)
            .collect::<Vec<_>>();
        self.core.stage_mark_all(identities);
        self.submit(
            OperatorCommand::Fleet(FleetCommand::MarkAll),
            Targets::Application,
        );
        self.walk_send.sync_walk_label(self.fleet_model.marks());
    }

    /// Fleet toolbar Walk: open the WalkTo picker in Group mode over the toolbar scope.
    /// With nothing marked, Group mode marks the loaded, shown walkers; filter-hidden bots
    /// are not added.
    pub fn open_walkto_for_fleet(&mut self) {
        self.open_window(PanelWindow::WalkTo);
        self.refresh_walk_send();
        if self.fleet_model.marks().is_empty() {
            self.set_walk_send_mode(WalkSendMode::Group);
        } else {
            self.walk_send.mode = WalkSendMode::Group;
            self.walk_send.sync_walk_label(self.fleet_model.marks());
        }
    }

    pub fn walk_send_none(&mut self) {
        self.submit(
            OperatorCommand::Fleet(FleetCommand::ClearMarks),
            Targets::Application,
        );
        self.walk_send.sync_walk_label(self.fleet_model.marks());
    }

    /// Toggle the Send list's bot at `index` in the shared mark set; a bot that cannot walk
    /// is left as is.
    pub fn set_walk_send_checked(&mut self, index: usize, checked: bool) {
        let name = self
            .walk_send
            .rows
            .get(index)
            .filter(|row| row.status.is_eligible())
            .map(|row| row.name.clone());
        if let Some(name) = name {
            self.submit(
                OperatorCommand::Fleet(FleetCommand::SetMark(checked)),
                Targets::Profile(&name),
            );
        }
        self.walk_send.sync_walk_label(self.fleet_model.marks());
    }
}
