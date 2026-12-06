use crate::scene::observed::{self, ItemRow, QuestTab, Scene, SceneRow};
use api::snapshot::WorldTile;
use script::bank::ops::same_name;
use script::task::SceneView;

fn world(tile: observed::Tile) -> WorldTile {
    WorldTile {
        x: tile.x,
        z: tile.z,
        level: tile.level,
    }
}

impl SceneView for Scene {
    type Item = ItemRow;
    type Loc = SceneRow;

    fn tick(&self) -> Option<u64> {
        Scene::tick(self)
    }

    fn here(&self) -> Option<WorldTile> {
        self.since_login().here().map(world)
    }

    fn latest_here(&self) -> Option<WorldTile> {
        self.latest().here().map(world)
    }

    fn ingame(&self) -> Option<bool> {
        self.since_login().ingame()
    }

    fn hitpoints(&self) -> Option<(i32, i32)> {
        let hp = self.since_login().stats()?.hitpoints?;
        Some((hp.effective, hp.base))
    }

    fn magic(&self) -> Option<i32> {
        Some(self.since_login().stats()?.magic?.effective)
    }

    fn quest_status(&self, quest: &str) -> Option<&str> {
        let Some(QuestTab::Bound(rows)) = self.since_login().quest_statuses() else {
            return None;
        };
        rows.iter()
            .find(|row| same_name(&row.name, quest))
            .map(|row| &*row.status)
    }

    fn inv(&self) -> Option<&[ItemRow]> {
        self.since_login().inv().map(Vec::as_slice)
    }

    fn inv_size(&self) -> Option<i32> {
        self.since_login().inv_size()
    }

    fn bank(&self) -> Option<&[ItemRow]> {
        self.latest().bank().map(Vec::as_slice)
    }

    fn bank_open(&self) -> Option<bool> {
        self.since_login().bank_open()
    }

    fn bank_side(&self) -> Option<&[ItemRow]> {
        self.since_login().bank_side().map(Vec::as_slice)
    }

    fn side_modal_id(&self) -> Option<i32> {
        self.since_login().side_modal_id()
    }

    fn locs(&self) -> Option<&[SceneRow]> {
        self.since_login().locs().map(Vec::as_slice)
    }

    fn chat_continue(&self) -> Option<bool> {
        self.since_login().chat_continue()
    }

    fn chat_options(&self) -> Option<&[String]> {
        self.since_login().chat_options().map(Vec::as_slice)
    }

    fn chat_modal_id(&self) -> Option<i32> {
        self.since_login().chat_modal_id()
    }

    fn main_modal_id(&self) -> Option<i32> {
        self.since_login().main_modal_id()
    }

    fn chat_page_fingerprint(&self) -> Option<u64> {
        self.since_login().chat_page_fingerprint()
    }
}
