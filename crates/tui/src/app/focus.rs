use api::snapshot::WorldTile;
use frontend_core::SlotDetail;

use super::types::TuiApp;

impl TuiApp {
    /// The header title (profile, server and revision).
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The selected slot's projected detail, `None` when nothing is
    /// selected (or the projection has not caught up with the selection).
    pub fn focused_detail(&self) -> Option<&SlotDetail> {
        let name = self.focused_str()?;
        self.detail
            .as_ref()
            .filter(|detail| detail.row().name() == name)
    }

    /// The focused bot's script park or wait reason, whole: what the Status
    /// and Script panes cut to one line.
    pub fn focused_reason(&self) -> Option<frontend_core::ReasonLine<'_>> {
        let detail = self.focused_detail()?;
        if let Some(reason) = detail
            .native_status()
            .and_then(frontend_core::views::script_status_reason)
        {
            return Some(reason);
        }
        detail.script_phase().and_then(|phase| phase.reason())
    }

    /// The focused slot's username.
    pub fn focused_name(&self) -> Option<String> {
        self.focused.and_then(|i| self.names.get(i)).cloned()
    }

    /// The focused slot's username, borrowed.
    pub(crate) fn focused_str(&self) -> Option<&str> {
        self.focused
            .and_then(|i| self.names.get(i))
            .map(String::as_str)
    }

    /// Whether a bot has the focus ([`Self::focused_name`] without the copy).
    pub(crate) fn has_focus(&self) -> bool {
        self.focused.is_some_and(|i| i < self.names.len())
    }

    /// Whether Log out acts on the focused bot: the shared projection's
    /// answer from its fleet row, the same one Fleet Log out uses.
    pub(crate) fn focused_logout_eligible(&self) -> bool {
        self.focused
            .and_then(|i| self.names.get(i))
            .and_then(|name| {
                let index = self.fleet_model.index_of_name(name)?;
                self.fleet_model.rows().get(index)
            })
            .is_some_and(|row| row.logout_eligibility().eligible())
    }

    pub(crate) fn profile_id_for_name(&self, name: &str) -> frontend_core::ProfileIdentity {
        frontend_core::profile_id_for_name(&self.names, &self.profile_ids, name)
    }

    /// Whether the profile called `name` (loaded or not) is marked.
    pub(crate) fn is_marked_name(&self, name: &str) -> bool {
        self.fleet_model
            .index_of_name(name)
            .is_some_and(|index| self.fleet_model.is_marked(index))
    }

    /// The identity of the focused member, for the table's `*` marker.
    pub(crate) fn focused_identity(&self) -> Option<frontend_core::ProfileIdentity> {
        self.focused
            .and_then(|index| frontend_core::profile_id_at(&self.profile_ids, &self.names, index))
    }

    /// Re-sync the view from the fresh projection: the selected slot's
    /// `here` tile (the map re-centres on it when the view is not panned).
    pub fn refresh(&mut self) {
        self.here = self
            .focused_detail()
            .and_then(|detail| detail.ready_tile())
            .map(|(x, z, level)| WorldTile { x, z, level });
        if !self.map_active {
            if let Some(here) = self.here {
                self.map.plane = here.level.clamp(0, 3) as u8;
            }
        }
    }
}
