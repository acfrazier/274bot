use super::*;

impl PagesState for ObservedPages<'_> {
    fn here(&self) -> Option<Tile> {
        self.0.here().map(Tile::from)
    }

    fn ingame(&self) -> Option<bool> {
        self.0.ingame()
    }

    fn hold(&self) -> Option<bool> {
        self.0.hold()
    }

    fn ours(&self) -> Option<bool> {
        self.0.ours()
    }

    fn scene_state(&self) -> Option<i32> {
        self.0.scene_state()
    }

    fn user_move_intent_seq(&self) -> Option<u64> {
        self.0.user_move_intent_seq()
    }

    fn chat_continue(&self) -> Option<bool> {
        self.0.chat_continue()
    }

    fn chat_open(&self) -> Option<bool> {
        self.0.chat_open()
    }

    fn chat_modal_id(&self) -> Option<i32> {
        self.0.chat_modal_id()
    }

    fn main_modal_id(&self) -> Option<i32> {
        self.0.main_modal_id()
    }

    fn animating(&self) -> Option<bool> {
        self.0.animating()
    }

    fn self_target_kind(&self) -> Option<i32> {
        self.0.self_target_kind()
    }

    fn self_target_index(&self) -> Option<i32> {
        self.0.self_target_index()
    }

    fn self_slot(&self) -> Option<i32> {
        self.0.self_slot()
    }

    fn inv_size(&self) -> Option<i32> {
        self.0.inv_size()
    }

    fn bank_open(&self) -> Option<bool> {
        self.0.bank_open()
    }

    fn bank_loaded(&self) -> Option<bool> {
        self.0.bank_loaded()
    }

    fn bank_generation(&self) -> Option<u64> {
        self.0.bank_generation()
    }

    fn bank_op_result_seq(&self) -> Option<u64> {
        self.0.bank_op_result_seq()
    }

    fn bank_op_result(&self) -> Option<bool> {
        self.0.bank_op_result()
    }

    fn withdraw_x_result_seq(&self) -> Option<u64> {
        self.0.withdraw_x_result_seq()
    }

    fn withdraw_x_result(&self) -> Option<bool> {
        self.0.withdraw_x_result()
    }

    fn stats(&self) -> Option<Skills> {
        self.0.stats().map(|stats| Skills {
            hitpoints: convert_skill(stats.hitpoints),
            prayer: convert_skill(stats.prayer),
            magic: convert_skill(stats.magic),
        })
    }

    fn collision(&self) -> Option<CollisionQuery> {
        self.0.collision().cloned()
    }

    fn door_crossing(&self) -> Option<DoorCrossingRef<'_>> {
        self.0.door_crossing().map(|row| DoorCrossingRef {
            request_id: row.request_id,
            tile: Tile::from(row.tile),
            name: &row.name,
            open_sent: row.open_sent,
            opened: row.opened,
            stepped: row.stepped,
            crossed: row.crossed,
        })
    }
}

impl Pages for ObservedPages<'_> {}
