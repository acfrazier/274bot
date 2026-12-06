use super::*;

impl GameSnapshot {
    /// Quest-journal entries from the last quest-statuses rebuild.
    pub fn quest_statuses(&self) -> &[QuestStatusView] {
        &self.quest_statuses
    }

    /// Whether the native quest-tab root was loaded for the last rebuild.
    pub fn quest_statuses_available(&self) -> bool {
        self.quest_statuses_available
    }

    /// The run-toggle pair from the last controls rebuild.
    pub fn run_controls(&self) -> Option<&ToggleControlsView> {
        self.run_controls.as_ref()
    }

    /// The auto-retaliate toggle pair from the last controls rebuild.
    pub fn retaliate_controls(&self) -> Option<&ToggleControlsView> {
        self.retaliate_controls.as_ref()
    }
}
