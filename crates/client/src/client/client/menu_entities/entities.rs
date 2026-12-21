use super::super::*;

#[derive(Clone, Copy)]
struct MenuParams {
    a: i32,
    b: i32,
    c: i32,
}

impl Client {
    pub fn add_npc_options(&mut self, npc_id: i32, a: i32, b: i32, c: i32) {
        if self.menu_num_entries >= 400 {
            return;
        }
        let Some((name, vislevel, ops)) = self
            .cache
            .npcs
            .get(npc_id as usize)
            .map(|npc| (npc.name.clone(), npc.vislevel, npc.op.clone()))
        else {
            return;
        };
        let tooltip = self.npc_tooltip(name, vislevel);
        let params = MenuParams { a, b, c };
        if self.use_mode == 1 {
            let option = format!("Use {} with @yel@{}", self.obj_selected_name, tooltip);
            self.push_option(option, MiniMenuAction::USEHELD_ONNPC, a, b, c);
            return;
        }
        if self.target_mode == 1 {
            self.add_npc_target_option(&tooltip, params);
            return;
        }
        self.add_npc_normal_options(&tooltip, &ops, vislevel, params);
    }

    fn npc_tooltip(&self, mut name: String, vislevel: i32) -> String {
        if vislevel != 0 {
            if let Some(local) = &self.local_player {
                name.push_str(combat_colour_code(local.combat_level, vislevel));
                name.push_str(&format!(" (level-{vislevel})"));
            }
        }
        name
    }

    fn add_npc_target_option(&mut self, tooltip: &str, params: MenuParams) {
        if (self.target_mask & 0x2) != 0x2 {
            return;
        }
        let option = format!("{} @yel@{}", self.target_op, tooltip);
        self.push_option(
            option,
            MiniMenuAction::TGT_NPC,
            params.a,
            params.b,
            params.c,
        );
    }

    fn add_npc_normal_options(
        &mut self,
        tooltip: &str,
        ops: &[Option<String>],
        vislevel: i32,
        params: MenuParams,
    ) {
        self.add_npc_regular_ops(tooltip, ops, params);
        self.add_npc_attack_ops(tooltip, ops, vislevel, params);
        let option = format!("Examine @yel@{tooltip}");
        self.push_option(
            option,
            MiniMenuAction::OP_NPC6,
            params.a,
            params.b,
            params.c,
        );
    }

    fn add_npc_regular_ops(&mut self, tooltip: &str, ops: &[Option<String>], params: MenuParams) {
        for i in (0..=4).rev() {
            let Some(op) = ops.get(i).and_then(|o| o.clone()) else {
                continue;
            };
            if op.eq_ignore_ascii_case("attack") {
                continue;
            }
            let option = format!("{op} @yel@{tooltip}");
            self.push_option(option, NPC_OP_ACTIONS[i], params.a, params.b, params.c);
        }
    }

    fn add_npc_attack_ops(
        &mut self,
        tooltip: &str,
        ops: &[Option<String>],
        vislevel: i32,
        params: MenuParams,
    ) {
        for i in (0..=4).rev() {
            let Some(op) = ops.get(i).and_then(|o| o.clone()) else {
                continue;
            };
            if !op.eq_ignore_ascii_case("attack") {
                continue;
            }
            let priority = self.npc_attack_priority(vislevel);
            let option = format!("{op} @yel@{tooltip}");
            self.push_option(
                option,
                priority + NPC_OP_ACTIONS[i],
                params.a,
                params.b,
                params.c,
            );
        }
    }

    fn npc_attack_priority(&self, vislevel: i32) -> i32 {
        let Some(local) = &self.local_player else {
            return 0;
        };
        if vislevel > local.combat_level {
            MiniMenuAction::_PRIORITY
        } else {
            0
        }
    }

    pub fn add_player_options(&mut self, a: i32, b: i32, c: i32) {
        if a == LOCAL_PLAYER_INDEX || self.menu_num_entries >= 400 {
            return;
        }
        let Some((name, combat_level, skill_level, team)) = self
            .players
            .get(a as usize)
            .and_then(|p| p.as_ref())
            .map(|p| {
                (
                    p.name.clone().unwrap_or_default(),
                    p.combat_level,
                    p.skill_level,
                    p.team,
                )
            })
        else {
            return;
        };
        let tooltip = self.player_tooltip(name, combat_level, skill_level);
        let params = MenuParams { a, b, c };
        self.add_player_mode_options(&tooltip, combat_level, team, params);
        self.update_walk_option(&tooltip);
    }

    fn player_tooltip(&self, name: String, combat_level: i32, skill_level: i32) -> String {
        if skill_level != 0 {
            return format!("{name} (skill-{skill_level})");
        }
        let Some(local) = &self.local_player else {
            return format!("{name} (skill-{skill_level})");
        };
        format!(
            "{name}{} (level-{combat_level})",
            combat_colour_code(local.combat_level, combat_level)
        )
    }

    fn add_player_mode_options(
        &mut self,
        tooltip: &str,
        combat_level: i32,
        team: u8,
        params: MenuParams,
    ) {
        if self.use_mode == 1 {
            let option = format!("Use {} with @whi@{}", self.obj_selected_name, tooltip);
            self.push_option(
                option,
                MiniMenuAction::USEHELD_ONPLAYER,
                params.a,
                params.b,
                params.c,
            );
            return;
        }
        if self.target_mode == 1 {
            self.add_player_target_option(tooltip, params);
            return;
        }
        self.add_player_normal_options(tooltip, combat_level, team, params);
    }

    fn add_player_target_option(&mut self, tooltip: &str, params: MenuParams) {
        if (self.target_mask & 0x8) != 0x8 {
            return;
        }
        let option = format!("{} @whi@{}", self.target_op, tooltip);
        self.push_option(
            option,
            MiniMenuAction::TGT_PLAYER,
            params.a,
            params.b,
            params.c,
        );
    }

    fn add_player_normal_options(
        &mut self,
        tooltip: &str,
        combat_level: i32,
        team: u8,
        params: MenuParams,
    ) {
        for i in (0..=4).rev() {
            let Some(op) = self.player_op[i].clone() else {
                continue;
            };
            let priority = self.player_option_priority(&op, i, combat_level, team);
            let option = format!("{op} @whi@{tooltip}");
            self.push_option(
                option,
                priority + PLAYER_OP_ACTIONS[i],
                params.a,
                params.b,
                params.c,
            );
        }
    }

    fn player_option_priority(&self, op: &str, index: usize, combat_level: i32, team: u8) -> i32 {
        if op.eq_ignore_ascii_case("attack") {
            return self.attack_player_priority(combat_level, team);
        }
        if self.player_op_priority[index] {
            MiniMenuAction::_PRIORITY
        } else {
            0
        }
    }

    fn attack_player_priority(&self, combat_level: i32, team: u8) -> i32 {
        let Some(local) = &self.local_player else {
            return 0;
        };
        let mut priority = 0;
        if combat_level > local.combat_level {
            priority = MiniMenuAction::_PRIORITY;
        }
        // Java 289 client.java:9252-9258 and Java 377
        // Client.java:10642-10648 let nonzero teams override the
        // combat-level priority.
        if local.team != 0 && team != 0 {
            priority = if local.team == team {
                MiniMenuAction::_PRIORITY
            } else {
                0
            };
        }
        priority
    }

    fn update_walk_option(&mut self, tooltip: &str) {
        for i in 0..self.menu_num_entries as usize {
            let Some(&action) = self.menu_action.get(i) else {
                break;
            };
            if action == MiniMenuAction::WALK {
                let Some(option) = self.menu_option.get_mut(i) else {
                    break;
                };
                *option = format!("Walk here @whi@{tooltip}");
                break;
            }
        }
    }
}
