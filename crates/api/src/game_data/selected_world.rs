use super::*;

impl SelectedGameData {
    pub fn loc_names(&self) -> Option<&LocNameFacts> {
        self.loc_names.as_ref()
    }

    /// Every ground spawn of the revision, in map-file order. A row's pick
    /// index is its position here. Empty when the data has no `OBJ` rows.
    pub fn obj_spawns(&self) -> &[ObjSpawn] {
        self.obj_spawns
            .as_ref()
            .map_or(&[][..], |facts| facts.rows.as_slice())
    }

    pub fn loc_by_config(&self, config: &str) -> Option<&LocNameRow> {
        self.loc_names
            .as_ref()?
            .rows
            .iter()
            .find(|row| row.config == config)
    }

    pub fn karamja(&self) -> Option<&KaramjaFacts> {
        self.karamja.as_ref()
    }

    /// The loc op dialogues derived from the content scripts, shared without a copy.
    /// `None` is family absence (a revision the generator does not cover), not an empty extract.
    pub fn crossing_dialogues(&self) -> Option<Arc<[crate::crossing_dialogue::CrossingDialogue]>> {
        self.crossing_dialogues
            .as_ref()
            .map(crate::crossing_dialogue::CrossingDialogueFacts::rows)
    }

    /// Trail inventory and challenge answers. `None` is family absence, not an empty extract.
    pub fn trails(&self) -> Option<&TrailFacts> {
        self.trails.as_ref()
    }
}
