use super::*;

impl PagesRows for ObservedPages<'_> {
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
