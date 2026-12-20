// Focused Client implementation slice.
use super::*;

impl Client {
    pub(crate) fn do_action_npcs(&mut self, action: i32, a: i32) {
        match action {
            x if NPC_OP_ACTIONS.contains(&x) => self.do_action_npc_operation(action, a),
            MiniMenuAction::OP_NPC6 => self.do_action_npc_examine(a),
            MiniMenuAction::TGT_NPC => self.do_action_npc_target(a),
            MiniMenuAction::USEHELD_ONNPC => self.do_action_npc_use(a),
            _ => {}
        }
    }

    fn do_action_npc_operation(&mut self, action: i32, a: i32) {
        // The original guards on the NPC entity and walks to its tile
        // first (MOVE_OPCLICK), then encodes the action opcode.
        let npc_route = self
            .npc
            .get(a as usize)
            .and_then(|n| n.as_ref())
            .map(|n| (n.route_x[0], n.route_z[0]));
        let local_route = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]));
        if let (Some((npc_x, npc_z)), Some((px, pz))) = (npc_route, local_route) {
            self.tryMove(TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: npc_x,
                dz: npc_z,
                loc_width: 1,
                loc_length: 1,
                move_type: 2,
                ..TryMoveArgs::default()
            });

            self.cross_x = self.shell.mouse_click_x;
            self.cross_y = self.shell.mouse_click_y;
            self.cross_mode = 2;
            self.cross_cycle = 0;

            self.send_npc_operation(action, a);
        }
    }

    fn send_npc_operation(&mut self, action: i32, a: i32) {
        self.emit_npc_operation(action, a);
    }

    fn do_action_npc_examine(&mut self, a: i32) {
        let examine = self
            .npc
            .get(a as usize)
            .and_then(|n| n.as_ref())
            .and_then(|n| n.r#type)
            .and_then(|id| self.cache.npcs.get(id))
            .map(|t| {
                if t.desc.is_empty() {
                    format!("It's a {}.", t.name)
                } else {
                    t.desc.clone()
                }
            });
        if let Some(examine) = examine {
            self.add_chat(0, &examine, "");
        }
    }

    fn do_action_npc_target(&mut self, a: i32) {
        let npc_route = self
            .npc
            .get(a as usize)
            .and_then(|n| n.as_ref())
            .map(|n| (n.route_x[0], n.route_z[0]));
        let local_route = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]));
        if let (Some((npc_x, npc_z)), Some((px, pz))) = (npc_route, local_route) {
            self.tryMove(TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: npc_x,
                dz: npc_z,
                loc_width: 1,
                loc_length: 1,
                move_type: 2,
                ..TryMoveArgs::default()
            });

            self.cross_x = self.shell.mouse_click_x;
            self.cross_y = self.shell.mouse_click_y;
            self.cross_mode = 2;
            self.cross_cycle = 0;

            self.emit_npc_target(a);
        }
    }

    fn do_action_npc_use(&mut self, a: i32) {
        let npc_route = self
            .npc
            .get(a as usize)
            .and_then(|n| n.as_ref())
            .map(|n| (n.route_x[0], n.route_z[0]));
        let local_route = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]));
        if let (Some((npc_x, npc_z)), Some((px, pz))) = (npc_route, local_route) {
            self.tryMove(TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: npc_x,
                dz: npc_z,
                loc_width: 1,
                loc_length: 1,
                move_type: 2,
                ..TryMoveArgs::default()
            });

            self.cross_x = self.shell.mouse_click_x;
            self.cross_y = self.shell.mouse_click_y;
            self.cross_mode = 2;
            self.cross_cycle = 0;

            self.emit_npc_use(a);
        }
    }
}
