use super::*;

impl Pages for ObservedPages<'_> {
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

    fn has_npcs(&self) -> bool {
        self.0.npcs().is_some()
    }

    fn has_projectiles(&self) -> bool {
        self.0.projectiles().is_some()
    }

    fn has_varps(&self) -> bool {
        self.0.varps().is_some()
    }

    fn has_inv(&self) -> bool {
        self.0.inv().is_some()
    }

    fn has_walk_missing_carry(&self) -> bool {
        self.0.walk_missing_carry().is_some()
    }

    fn for_each_npc(&self, f: &mut dyn FnMut(NpcRef<'_>) -> ControlFlow<()>) {
        let Some(rows) = self.0.npcs() else {
            return;
        };
        for row in rows {
            if f(npc_ref(row)).is_break() {
                break;
            }
        }
    }

    fn for_each_loc(&self, f: &mut dyn FnMut(LocRef<'_>) -> ControlFlow<()>) {
        let Some(rows) = self.0.locs() else {
            return;
        };
        for row in rows {
            if f(loc_ref(row)).is_break() {
                break;
            }
        }
    }

    fn for_each_ground(&self, f: &mut dyn FnMut(LocRef<'_>) -> ControlFlow<()>) {
        let Some(rows) = self.0.ground() else {
            return;
        };
        for row in rows {
            if f(loc_ref(row)).is_break() {
                break;
            }
        }
    }

    fn for_each_inv(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>) {
        let Some(rows) = self.0.inv() else {
            return;
        };
        for row in rows {
            if f(item_ref(row)).is_break() {
                break;
            }
        }
    }

    fn for_each_equipment(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>) {
        let Some(rows) = self.0.equipment() else {
            return;
        };
        for row in rows {
            if f(item_ref(row)).is_break() {
                break;
            }
        }
    }

    fn for_each_bank(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>) {
        let Some(rows) = self.0.bank() else {
            return;
        };
        for row in rows {
            if f(item_ref(row)).is_break() {
                break;
            }
        }
    }

    fn for_each_bank_side(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>) {
        let Some(rows) = self.0.bank_side() else {
            return;
        };
        for row in rows {
            if f(item_ref(row)).is_break() {
                break;
            }
        }
    }

    fn for_each_chat_line(&self, f: &mut dyn FnMut(ChatLineRef<'_>) -> ControlFlow<()>) {
        let Some(lines) = self.0.chat_lines() else {
            return;
        };
        for line in lines {
            let view = ChatLineRef {
                seq: line.seq,
                text: line.text.as_ref(),
            };
            if f(view).is_break() {
                break;
            }
        }
    }

    fn for_each_chat_option(&self, f: &mut dyn FnMut(&str) -> ControlFlow<()>) {
        let Some(options) = self.0.chat_options() else {
            return;
        };
        for option in options {
            if f(option.as_str()).is_break() {
                break;
            }
        }
    }

    fn for_each_varp(&self, f: &mut dyn FnMut(Varp) -> ControlFlow<()>) {
        let Some(rows) = self.0.varps() else {
            return;
        };
        for row in rows {
            if f(Varp {
                index: row.index,
                value: row.value,
            })
            .is_break()
            {
                break;
            }
        }
    }

    fn for_each_projectile(&self, f: &mut dyn FnMut(Projectile) -> ControlFlow<()>) {
        let Some(rows) = self.0.projectiles() else {
            return;
        };
        for row in rows {
            if f(Projectile {
                spotanim: row.spotanim,
                target_player_index: row.target_player_index,
            })
            .is_break()
            {
                break;
            }
        }
    }

    fn for_each_walk_missing_carry(&self, f: &mut dyn FnMut(CarryRef) -> ControlFlow<()>) {
        let Some(rows) = self.0.walk_missing_carry() else {
            return;
        };
        for row in rows {
            if f(CarryRef {
                id: row.id,
                count: row.count,
            })
            .is_break()
            {
                break;
            }
        }
    }
}
