use super::super::*;

#[derive(Clone, Copy)]
struct WorldPick {
    typecode: i32,
    x: i32,
    z: i32,
    entity_type: i32,
    type_id: i32,
}

impl WorldPick {
    fn new(typecode: i32) -> Self {
        Self {
            typecode,
            x: typecode & 0x7f,
            z: (typecode >> 7) & 0x7f,
            entity_type: (typecode >> 29) & 0x3,
            type_id: (typecode >> 14) & 0x7fff,
        }
    }
}

impl Client {
    pub fn add_world_options(&mut self) {
        if self.use_mode == 0 && self.target_mode == 0 {
            let option = "Walk here".to_string();
            self.push_option(
                option,
                MiniMenuAction::WALK,
                0,
                self.shell.mouse_x,
                self.shell.mouse_y,
            );
        }
        let mut last_typecode = -1i32;
        for picked in 0..self.pick_count {
            let Some(&typecode) = self.pick_typecodes.get(picked as usize) else {
                break;
            };
            let pick = WorldPick::new(typecode);
            if pick.typecode == last_typecode {
                continue;
            }
            last_typecode = pick.typecode;
            self.add_picked_world_options(pick);
        }
    }

    fn add_picked_world_options(&mut self, pick: WorldPick) {
        if pick.entity_type == 2 {
            if self.type_code2(self.minusedlevel, pick.x, pick.z, pick.typecode) >= 0 {
                self.add_loc_pick_options(pick);
            }
        } else if pick.entity_type == 1 {
            self.add_npc_pick_options(pick);
        } else if pick.entity_type == 0 {
            self.add_player_pick_options(pick);
        } else if pick.entity_type == 3 {
            self.add_ground_object_pick_options(pick);
        }
    }

    fn add_loc_pick_options(&mut self, pick: WorldPick) {
        let Some((loc_name, loc_ops, examine_code)) = self
            .cache
            .resolve_loc(pick.type_id as usize, &self.var)
            .map(|loc| (loc.name.clone(), loc.op.clone(), loc.id << 14))
        else {
            return;
        };
        if self.use_mode == 1 {
            let option = format!("Use {} with @cya@{}", self.obj_selected_name, loc_name);
            self.push_option(
                option,
                MiniMenuAction::USEHELD_ONLOC,
                pick.typecode,
                pick.x,
                pick.z,
            );
            return;
        }
        if self.target_mode == 1 {
            self.add_loc_target_option(&loc_name, pick);
            return;
        }
        for i in (0..=4).rev() {
            if let Some(op) = loc_ops.get(i).and_then(|o| o.clone()) {
                let option = format!("{op} @cya@{loc_name}");
                self.push_option(option, LOC_OP_ACTIONS[i], pick.typecode, pick.x, pick.z);
            }
        }
        let option = format!("Examine @cya@{loc_name}");
        self.push_option(
            option,
            MiniMenuAction::OP_LOC6,
            examine_code,
            pick.x,
            pick.z,
        );
    }

    fn add_loc_target_option(&mut self, loc_name: &str, pick: WorldPick) {
        if (self.target_mask & 0x4) != 0x4 {
            return;
        }
        let option = format!("{} @cya@{}", self.target_op, loc_name);
        self.push_option(
            option,
            MiniMenuAction::TGT_LOC,
            pick.typecode,
            pick.x,
            pick.z,
        );
    }

    fn add_npc_pick_options(&mut self, pick: WorldPick) {
        let Some((npc_type, npc_x, npc_z)) = self
            .npc
            .get(pick.type_id as usize)
            .and_then(|n| n.as_ref())
            .map(|npc| (npc.r#type, npc.x, npc.z))
        else {
            return;
        };
        if let Some(npc_type) = npc_type {
            let size_one = self
                .cache
                .npcs
                .get(npc_type)
                .map(|t| t.size == 1)
                .unwrap_or(false);
            if size_one && (npc_x & 0x7f) == 64 && (npc_z & 0x7f) == 64 {
                self.add_stacked_npc_options(pick, npc_x, npc_z);
            }
        }
        if let Some(npc_type) = npc_type {
            self.add_npc_options(npc_type as i32, pick.type_id, pick.x, pick.z);
        }
    }

    fn add_stacked_npc_options(&mut self, pick: WorldPick, npc_x: i32, npc_z: i32) {
        for i in 0..self.npc_count {
            let Some(id) = self.npc_ids.get(i as usize).copied() else {
                break;
            };
            if id == pick.type_id {
                continue;
            }
            let Some((other_type, other_x, other_z)) = self
                .npc
                .get(id as usize)
                .and_then(|n| n.as_ref())
                .map(|npc| (npc.r#type, npc.x, npc.z))
            else {
                continue;
            };
            let Some(other_type) = other_type else {
                continue;
            };
            let size_one = self
                .cache
                .npcs
                .get(other_type)
                .map(|t| t.size == 1)
                .unwrap_or(false);
            if size_one && other_x == npc_x && other_z == npc_z {
                self.add_npc_options(other_type as i32, id, pick.x, pick.z);
            }
        }
    }

    fn add_player_pick_options(&mut self, pick: WorldPick) {
        let Some((player_x, player_z)) = self
            .players
            .get(pick.type_id as usize)
            .and_then(|p| p.as_ref())
            .map(|player| (player.x, player.z))
        else {
            return;
        };
        if (player_x & 0x7f) == 64 && (player_z & 0x7f) == 64 {
            self.add_player_tile_npcs(pick, player_x, player_z);
            self.add_tile_players(pick, player_x, player_z);
        }
        self.add_player_options(pick.type_id, pick.x, pick.z);
    }

    fn add_player_tile_npcs(&mut self, pick: WorldPick, player_x: i32, player_z: i32) {
        for i in 0..self.npc_count {
            let Some(id) = self.npc_ids.get(i as usize).copied() else {
                break;
            };
            let Some((other_type, other_x, other_z)) = self
                .npc
                .get(id as usize)
                .and_then(|n| n.as_ref())
                .map(|npc| (npc.r#type, npc.x, npc.z))
            else {
                continue;
            };
            let Some(other_type) = other_type else {
                continue;
            };
            let size_one = self
                .cache
                .npcs
                .get(other_type)
                .map(|t| t.size == 1)
                .unwrap_or(false);
            if size_one && other_x == player_x && other_z == player_z {
                self.add_npc_options(other_type as i32, id, pick.x, pick.z);
            }
        }
    }

    fn add_tile_players(&mut self, pick: WorldPick, player_x: i32, player_z: i32) {
        for i in 0..self.player_count {
            let Some(id) = self.player_ids.get(i as usize).copied() else {
                break;
            };
            if id == pick.type_id {
                continue;
            }
            let Some((other_x, other_z)) = self
                .players
                .get(id as usize)
                .and_then(|p| p.as_ref())
                .map(|player| (player.x, player.z))
            else {
                continue;
            };
            if other_x == player_x && other_z == player_z {
                self.add_player_options(id, pick.x, pick.z);
            }
        }
    }

    fn add_ground_object_pick_options(&mut self, pick: WorldPick) {
        let level = self.minusedlevel;
        let mut cell = self.ground_obj.take(level, pick.x, pick.z);
        if let Some(objs) = cell.as_mut() {
            let mut node = objs.tail();
            while let Some(obj) = node {
                let obj_id = obj.id;
                self.add_ground_object_options(obj_id, pick.x, pick.z);
                node = objs.prev();
            }
        }
        self.ground_obj.set(level, pick.x, pick.z, cell);
    }

    fn add_ground_object_options(&mut self, obj_id: i32, x: i32, z: i32) {
        let (type_name, type_ops) = self
            .cache
            .objs
            .get(obj_id as usize)
            .map(|obj| (obj.name.clone(), obj.op.clone()))
            .unwrap_or_default();
        if self.use_mode == 1 {
            let option = format!("Use {} with @lre@{}", self.obj_selected_name, type_name);
            self.push_option(option, MiniMenuAction::USEHELD_ONOBJ, obj_id, x, z);
            return;
        }
        if self.target_mode == 1 {
            if (self.target_mask & 0x1) == 0x1 {
                let option = format!("{} @lre@{}", self.target_op, type_name);
                self.push_option(option, MiniMenuAction::TGT_OBJ, obj_id, x, z);
            }
            return;
        }
        for op in (0..=4).rev() {
            if let Some(operation) = type_ops[op].as_deref() {
                let option = format!("{operation} @lre@{type_name}");
                self.push_option(option, OBJ_OP_ACTIONS[op], obj_id, x, z);
            } else if op == 2 {
                let option = format!("Take @lre@{type_name}");
                self.push_option(option, MiniMenuAction::OP_OBJ3, obj_id, x, z);
            }
        }
        let option = format!("Examine @lre@{type_name}");
        self.push_option(option, MiniMenuAction::OP_OBJ6, obj_id, x, z);
    }
}
