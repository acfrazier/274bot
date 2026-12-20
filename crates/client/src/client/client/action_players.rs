// Focused Client implementation slice.
use super::*;

fn player_name_matches(player: &ClientPlayer, name: &str) -> bool {
    player
        .name
        .as_deref()
        .is_some_and(|candidate| candidate.to_lowercase() == name.to_lowercase())
}

impl Client {
    pub(crate) fn do_action_players(&mut self, option_id: i32, action: i32, a: i32) {
        match action {
            x if PLAYER_OP_ACTIONS.contains(&x) => {
                self.do_action_player_operation(action, a);
            }
            MiniMenuAction::ACCEPT_TRADEREQ | MiniMenuAction::ACCEPT_DUELREQ => {
                self.do_action_player_request(option_id, action, a);
            }
            MiniMenuAction::TGT_PLAYER => self.do_action_player_target(a),
            MiniMenuAction::USEHELD_ONPLAYER => self.do_action_player_use(a),
            _ => {}
        }
    }

    fn do_action_player_operation(&mut self, action: i32, a: i32) {
        // TS 8824-8868: walk to the player, crosshair, then the
        // per-op anticheat preamble and the player index.
        let player_route = self
            .players
            .get(a as usize)
            .and_then(|p| p.as_ref())
            .map(|p| (p.route_x[0], p.route_z[0]));
        let local_route = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]));
        if let (Some((tx, tz)), Some((px, pz))) = (player_route, local_route) {
            self.tryMove(TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: tx,
                dz: tz,
                loc_width: 1,
                loc_length: 1,
                move_type: 2,
                ..TryMoveArgs::default()
            });

            self.cross_x = self.shell.mouse_click_x;
            self.cross_y = self.shell.mouse_click_y;
            self.cross_mode = 2;
            self.cross_cycle = 0;

            self.send_player_operation(action, a);
        }
    }

    fn send_player_operation(&mut self, action: i32, a: i32) {
        self.emit_player_operation(action, a);
    }

    fn do_action_player_request(&mut self, option_id: i32, action: i32, a: i32) {
        // TS 8870-8914: the `@whi@`-tagged option name resolves to the
        // matching tracked player; ACCEPT_TRADEREQ is OPPPLAYER4,
        // ACCEPT_DUELREQ OPPPLAYER1.
        let option = self.menu_option[option_id as usize].clone();
        if let Some(tag) = option.find("@whi@") {
            let name = option[tag + 5..].trim().to_string();
            let name = JString::to_screen_name(&JString::to_raw_username(
                JString::to_userhash(&name) as i64,
            ));
            let mut found = false;
            for i in 0..self.player_count as usize {
                let index = self.player_ids[i] as usize;
                let player_route = self
                    .players
                    .get(index)
                    .and_then(|p| p.as_ref())
                    .filter(|p| player_name_matches(p, &name))
                    .map(|p| (p.route_x[0], p.route_z[0]));
                let local_route = self
                    .local_player
                    .as_ref()
                    .map(|p| (p.route_x[0], p.route_z[0]));
                if let (Some((tx, tz)), Some((px, pz))) = (player_route, local_route) {
                    self.tryMove(TryMoveArgs {
                        src_x: px,
                        src_z: pz,
                        dx: tx,
                        dz: tz,
                        loc_width: 1,
                        loc_length: 1,
                        move_type: 2,
                        ..TryMoveArgs::default()
                    });

                    self.send_player_request(action, a, index as i32);
                    found = true;
                    break;
                }
            }
            if !found {
                self.add_chat(0, &format!("Unable to find {name}"), "");
            }
        }
    }

    fn send_player_request(&mut self, action: i32, a: i32, index: i32) {
        self.emit_player_request(action, a, index);
    }

    fn do_action_player_target(&mut self, a: i32) {
        let player_route = self
            .players
            .get(a as usize)
            .and_then(|p| p.as_ref())
            .map(|p| (p.route_x[0], p.route_z[0]));
        let local_route = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]));
        if let (Some((tx, tz)), Some((px, pz))) = (player_route, local_route) {
            self.tryMove(TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: tx,
                dz: tz,
                loc_width: 1,
                loc_length: 1,
                move_type: 2,
                ..TryMoveArgs::default()
            });

            self.cross_x = self.shell.mouse_click_x;
            self.cross_y = self.shell.mouse_click_y;
            self.cross_mode = 2;
            self.cross_cycle = 0;

            self.emit_player_target(a);
        }
    }

    fn do_action_player_use(&mut self, a: i32) {
        let player_route = self
            .players
            .get(a as usize)
            .and_then(|p| p.as_ref())
            .map(|p| (p.route_x[0], p.route_z[0]));
        let local_route = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]));
        if let (Some((tx, tz)), Some((px, pz))) = (player_route, local_route) {
            self.tryMove(TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: tx,
                dz: tz,
                loc_width: 1,
                loc_length: 1,
                move_type: 2,
                ..TryMoveArgs::default()
            });

            self.cross_x = self.shell.mouse_click_x;
            self.cross_y = self.shell.mouse_click_y;
            self.cross_mode = 2;
            self.cross_cycle = 0;

            self.emit_player_use(a);
        }
    }
}
