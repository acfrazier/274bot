use super::*;

impl SelectedGameData {
    /// Talk steps and key keepers. `None` is family absence, not an empty extract.
    pub fn talk_key(&self) -> Option<&TalkKeyFacts> {
        self.talk_key.as_ref()
    }

    pub fn trio_givers(&self) -> Option<&TrioGiverFacts> {
        self.trio_givers.as_ref()
    }

    /// The selected held-item alias's content-derived direction-seeking facts.
    pub fn direction_seek(&self, held: &str) -> Option<&DirectionSeekFacts> {
        self.direction_seek
            .as_ref()
            .filter(|facts| facts.held == held)
    }
}
