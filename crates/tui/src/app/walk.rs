use crate::app::{MarkAction, TerminalAction};
use frontend_core::walk_map::WalkSlotStatus;

use super::types::{AppAction, TuiApp, WalkSendMode, WalkSendRow};

impl TuiApp {
    /// Select `dest` as the map's pending walk for the map context
    /// `context`, for a route armed from the 3D viewport (the Map tab need
    /// not be open).
    pub(crate) fn select_walk_destination(
        &mut self,
        context: frontend_core::walk_map::WalkMapContext,
        dest: nav_planner::tile::Tile,
    ) {
        self.map_model.bind(context);
        if let Some(world) = self.world.clone() {
            self.map_model.select_tile(&world, dest);
        }
    }

    /// Group-walk rows: every member with its host eligibility. The fleet
    /// model's marks are the group checklist: a row is checked when its
    /// member is marked and eligible ([`WalkSendRow::checked`]).
    pub fn refresh_walk_send(&mut self, eligibility: impl Fn(&str) -> WalkSlotStatus) {
        let names: Vec<String> = if !self.names.is_empty() {
            self.names.clone()
        } else {
            self.fleet_model
                .rows()
                .iter()
                .filter(|row| row.loaded())
                .map(|row| row.name().to_owned())
                .collect()
        };
        let mut rows = Vec::with_capacity(names.len());
        for name in names {
            let status = eligibility(&name);
            let identity = self.profile_id_for_name(&name);
            rows.push(WalkSendRow {
                name,
                identity,
                status,
            });
        }
        self.walk_send.set_rows(rows);
    }

    /// Bring the Walk button label up to date with the fleet model's
    /// marks (nothing to do while they, the rows and the mode are
    /// unchanged), then borrow it.
    pub fn sync_walk_label(&mut self) -> &str {
        self.walk_send
            .sync_label(self.fleet_model.marks(), self.fleet_model.generation());
        self.walk_send.walk_label()
    }

    /// Focused ↔ Group. Entering Group with no eligible row marked marks
    /// the loaded, shown walk-eligible members (the returned `MarkAll`);
    /// members the fleet filter hides are not added.
    pub(crate) fn toggle_walk_send_mode(&mut self) -> AppAction {
        self.walk_send.mode = match self.walk_send.mode {
            WalkSendMode::Focused => WalkSendMode::Group,
            WalkSendMode::Group => WalkSendMode::Focused,
        };
        if self.walk_send.mode == WalkSendMode::Group
            && self.walk_send.checked_count(self.fleet_model.marks()) == 0
        {
            let eligible_ids = self
                .walk_send
                .rows
                .iter()
                .filter(|row| {
                    row.status.is_eligible() && self.fleet_model.in_unmarked_scope(row.identity)
                })
                .map(|row| row.identity)
                .collect::<Vec<_>>();
            if !eligible_ids.is_empty() {
                return AppAction::Marks(MarkAction::MarkAll(eligible_ids));
            }
        }
        AppAction::Terminal(TerminalAction::None)
    }

    /// Space on the map: mark / unmark the selected bot for the group: the
    /// returned `SetMark` marks or unmarks it.
    pub(crate) fn toggle_walk_send_focused(&mut self) -> AppAction {
        let Some(focused) = self.focused_name() else {
            return AppAction::Terminal(TerminalAction::None);
        };
        match self.walk_send.rows.iter().find(|row| row.name() == focused) {
            Some(row) if row.status.is_eligible() => {
                let on = !self.fleet_model.marks().contains(row.identity);
                AppAction::Marks(MarkAction::SetMark(focused, on))
            }
            _ => AppAction::Terminal(TerminalAction::None),
        }
    }
}
