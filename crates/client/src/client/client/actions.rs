// Focused Client implementation slice.
use super::*;

struct LocationRoute {
    px: i32,
    pz: i32,
    x: i32,
    z: i32,
    shape: i32,
    angle: i32,
    loc_id: i32,
}

impl Client {
    pub(crate) fn collision_index(x: i32, z: i32) -> usize {
        (x * BUILD_AREA_SIZE + z) as usize
    }

    pub(crate) fn client_opcode(&self, p: crate::io::ClientProt) -> i32 {
        let opcode = self.revision.map_client_prot(p).id;
        if opcode < 0 {
            if let Some(r377) = self.revision_state.r377_outbound() {
                if r377.unmapped.get().is_none() {
                    eprintln!(
                        "377 unsupported outbound legacy opcode={}; discarding pending batch",
                        p.id
                    );
                    r377.unmapped.set(Some(p.id));
                }
            }
        }
        opcode
    }

    pub(crate) fn try_move_tiles(
        dir_map: &[i32],
        mut x: i32,
        mut z: i32,
        src_x: i32,
        src_z: i32,
    ) -> Vec<(i32, i32)> {
        let cap = (BUILD_AREA_SIZE * BUILD_AREA_SIZE) as usize;
        let mut tiles = Vec::with_capacity(64);
        tiles.push((x, z));
        while (x != src_x || z != src_z) && tiles.len() < cap {
            let prev = (x, z);
            let next = dir_map[Self::collision_index(x, z)];
            if next & DirectionFlag::EAST != 0 {
                x += 1;
            } else if next & DirectionFlag::WEST != 0 {
                x -= 1;
            }
            if next & DirectionFlag::NORTH != 0 {
                z += 1;
            } else if next & DirectionFlag::SOUTH != 0 {
                z -= 1;
            }
            if (x, z) == prev {
                break;
            }
            tiles.push((x, z));
        }
        tiles.reverse();
        tiles
    }

    pub const RUN_VARP: usize = 173;

    pub(crate) const RUN_ORB_OFF: usize = 152;

    pub(crate) const RUN_ORB_ON: usize = 153;

    pub fn run_enabled(&self) -> bool {
        if self.var.get(Self::RUN_VARP).copied() == Some(1) {
            return true;
        }
        let off = self.if_(Self::RUN_ORB_OFF);
        let on = self.if_(Self::RUN_ORB_ON);
        match (off, on) {
            (Some(off), Some(on)) if off.hide != on.hide => !off.hide,
            _ => false,
        }
    }

    #[expect(
        non_snake_case,
        reason = "Java/TS `doAction` name kept for the RawClient mapping; called by client-adapter and the integration tests"
    )]
    pub fn doAction(&mut self, option_id: i32) {
        if option_id < 0 {
            return;
        }
        let index = option_id as usize;
        let (Some(action), Some(a), Some(b), Some(c)) = (
            self.menu_action.get(index).copied(),
            self.menu_param_a.get(index).copied(),
            self.menu_param_b.get(index).copied(),
            self.menu_param_c.get(index).copied(),
        ) else {
            return;
        };
        let mut action = action;

        // TS 8553-8556: an open enter-name dialog closes on any action.
        self.clear_name_dialog_mode_377();
        if self.dialog_input_open {
            self.dialog_input_open = false;
            self.redraw_chat = true;
        }

        if action >= MiniMenuAction::_PRIORITY {
            action -= MiniMenuAction::_PRIORITY;
        }

        if let Some(t) = self
            .shell
            .ground_trace
            .as_mut()
            .filter(|t| t.active() && t.input_pending)
        {
            t.event(
                "selection",
                &[
                    ("walk", (action == MiniMenuAction::WALK) as i64),
                    ("menu_open", self.is_menu_open as i64),
                ],
            );
        }

        self.do_action_objects(action, a, b, c);

        self.do_action_npcs(action, a);

        self.do_action_locs(action, a, b, c);

        self.do_action_players(option_id, action, a);

        if self.do_action_items(option_id, action, a, b, c) {
            return;
        }

        self.do_action_social(option_id, action, b, c);

        self.use_mode = 0;
        self.target_mode = 0;
        self.redraw_side = true;
    }

    pub(crate) fn interact_with_loc(&mut self, x: i32, z: i32, typecode: i32, opcode: i32) -> bool {
        let Some((px, pz)) = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]))
        else {
            return false;
        };

        let loc_id = (typecode >> 14) & 0x7fff;
        let info = self.type_code2(self.minusedlevel, x, z, typecode);
        if info == -1 {
            return false;
        }

        let shape = info & 0x1f;
        let angle = (info >> 6) & 0x3;

        if self.revision.spec().uses_legacy_wire {
            self.cyclelogic2 += 1;
            self.send_legacy_cyclelogic2();
        }
        self.route_location_interaction(LocationRoute {
            px,
            pz,
            x,
            z,
            shape,
            angle,
            loc_id,
        });
        self.set_location_crosshair();
        if !self.revision.spec().uses_legacy_wire {
            return true;
        }

        self.send_location_packet(x, z, loc_id, opcode);
        true
    }

    fn send_legacy_cyclelogic2(&mut self) {
        if self.cyclelogic2 > 1086 {
            self.cyclelogic2 = 0;
            self.out
                .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_CYCLELOGIC2));
            self.out.p1(0);
            let start = self.out.pos;
            // the Math.random draws become 0 and both 2.0-roll conditionals
            // take their first branch (TS 5554-5568), kept deterministic
            self.out.p2(16791);
            self.out.p1(254);
            self.out.p2(0);
            self.out.p2(16128);
            self.out.p2(52610);
            self.out.p2(0);
            self.out.p2(55420);
            self.out.p2(35025);
            self.out.p2(46628);
            self.out.p1(0);
            self.out.psize1((self.out.pos - start) as i32);
        }
    }

    fn route_location_interaction(&mut self, route: LocationRoute) {
        let LocationRoute {
            px,
            pz,
            x,
            z,
            shape,
            angle,
            loc_id,
        } = route;
        if shape == LocShape::CENTREPIECE_STRAIGHT
            || shape == LocShape::CENTREPIECE_DIAGONAL
            || shape == LocShape::GROUND_DECOR
        {
            let (loc_width, loc_length, loc_forceapproach) = self
                .cache
                .locs
                .get(loc_id as usize)
                .map(|loc| (loc.width, loc.length, loc.forceapproach))
                .unwrap_or((0, 0, 0));
            let (width, height) = if angle == LocAngle::WEST || angle == LocAngle::EAST {
                (loc_width, loc_length)
            } else {
                (loc_length, loc_width)
            };
            let mut forceapproach = loc_forceapproach;
            if angle != 0 {
                forceapproach = ((forceapproach << angle) & 0xf) + (forceapproach >> (4 - angle));
            }
            self.tryMove(TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: x,
                dz: z,
                loc_width: width,
                loc_length: height,
                forceapproach,
                move_type: 2,
                ..TryMoveArgs::default()
            });
        } else {
            self.tryMove(TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: x,
                dz: z,
                loc_angle: angle,
                loc_shape: shape + 1,
                move_type: 2,
                ..TryMoveArgs::default()
            });
        }
    }

    fn set_location_crosshair(&mut self) {
        self.cross_x = self.shell.mouse_click_x;
        self.cross_y = self.shell.mouse_click_y;
        self.cross_mode = 2;
        self.cross_cycle = 0;
    }

    fn send_location_packet(&mut self, x: i32, z: i32, loc_id: i32, opcode: i32) {
        self.out.p1_enc(opcode);
        self.out.p2(x + self.map_build_base_x);
        self.out.p2(z + self.map_build_base_z);
        self.out.p2(loc_id);
    }

    pub(crate) fn mark_selected(&mut self, b: i32, c: i32) {
        self.selected_cycle = 0;
        self.selected_com_id = c;
        self.selected_item = b;
        self.selected_area = 2;
        let layer_id = self.if_(c as usize).map(|com| com.layer_id);
        if layer_id == Some(self.main_modal_id) {
            self.selected_area = 1;
        }
        if layer_id == Some(self.chat_modal_id) {
            self.selected_area = 3;
        }
    }
}
