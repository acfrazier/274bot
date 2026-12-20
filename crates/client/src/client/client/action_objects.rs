// Focused Client implementation slice.
use super::*;

impl Client {
    pub(crate) fn do_action_objects(&mut self, action: i32, a: i32, b: i32, c: i32) {
        match action {
            x if OBJ_OP_ACTIONS.contains(&x) => {
                self.do_action_object_operation(action, a, b, c);
            }
            MiniMenuAction::OP_OBJ6 => self.do_action_object_examine(a),
            MiniMenuAction::TGT_OBJ => self.do_action_object_target(a, b, c),
            MiniMenuAction::USEHELD_ONOBJ => self.do_action_object_use(a, b, c),
            _ => {}
        }
    }

    fn do_action_object_operation(&mut self, action: i32, a: i32, b: i32, c: i32) {
        // TS 8568-8623: walk to the obj tile (with the 1x1 retry),
        // arm the crosshair, then the per-op anticheat preamble.
        let local_route = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]));
        if let Some((px, pz)) = local_route {
            let args = TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: b,
                dz: c,
                move_type: 2,
                ..TryMoveArgs::default()
            };
            if !self.tryMove(args) {
                self.tryMove(TryMoveArgs {
                    loc_width: 1,
                    loc_length: 1,
                    ..args
                });
            }

            self.cross_x = self.shell.mouse_click_x;
            self.cross_y = self.shell.mouse_click_y;
            self.cross_mode = 2;
            self.cross_cycle = 0;

            self.send_object_operation(action, a, b, c);
        }
    }

    fn send_object_operation(&mut self, action: i32, a: i32, b: i32, c: i32) {
        self.emit_object_operation(action, a, b, c);
    }

    fn do_action_object_examine(&mut self, a: i32) {
        let obj = self.cache.objs.get(a as usize).cloned().unwrap_or_default();
        let examine = if obj.desc.is_empty() {
            format!("It's a {}.", obj.name)
        } else {
            obj.desc
        };
        self.add_chat(0, &examine, "");
    }

    fn do_action_object_target(&mut self, a: i32, b: i32, c: i32) {
        // TS 8638-8654: walk, crosshair, then OPOBJT.
        let local_route = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]));
        if let Some((px, pz)) = local_route {
            let args = TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: b,
                dz: c,
                move_type: 2,
                ..TryMoveArgs::default()
            };
            if !self.tryMove(args) {
                self.tryMove(TryMoveArgs {
                    loc_width: 1,
                    loc_length: 1,
                    ..args
                });
            }

            self.cross_x = self.shell.mouse_click_x;
            self.cross_y = self.shell.mouse_click_y;
            self.cross_mode = 2;
            self.cross_cycle = 0;

            self.emit_object_target(a, b, c);
        }
    }

    fn do_action_object_use(&mut self, a: i32, b: i32, c: i32) {
        let local_route = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]));
        if let Some((px, pz)) = local_route {
            let args = TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: b,
                dz: c,
                move_type: 2,
                ..TryMoveArgs::default()
            };
            if !self.tryMove(args) {
                self.tryMove(TryMoveArgs {
                    loc_width: 1,
                    loc_length: 1,
                    ..args
                });
            }

            self.cross_x = self.shell.mouse_click_x;
            self.cross_y = self.shell.mouse_click_y;
            self.cross_mode = 2;
            self.cross_cycle = 0;

            self.emit_object_use(a, b, c);
        }
    }
}
