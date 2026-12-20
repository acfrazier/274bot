use crate::client::client::{level_experience, Client};
use crate::client::skill::Skill;
use crate::render::Renderer;

struct ScriptState<'a> {
    client: &'a Client,
    script: &'a [i32],
    pc: usize,
    acc: i32,
    arithmetic: i32,
}

impl Renderer {
    /// `getIfVar` from client-ts (10394): run the IfType script VM (opcodes
    /// 0-20) for the comparator and `%1`-`%5` scripts. `None` stands in for
    /// TS `-2` (no scripts / script id out of range), which keeps
    /// `get_if_active` treating such components as inactive; malformed
    /// scripts map to TS `-1` (the catch).
    pub fn get_if_var(client: &Client, com_id: i32, script_id: i32) -> Option<i32> {
        let com = client.if_(com_id as usize)?;
        let scripts = com.scripts.as_ref()?;
        if script_id < 0 || script_id as usize >= scripts.len() {
            return None;
        }
        ScriptState {
            client,
            script: &scripts[script_id as usize],
            pc: 0,
            acc: 0,
            arithmetic: 0,
        }
        .run()
    }

    /// `getIfActive` from client-ts (10361): comparator scripts pick the
    /// active colour for a component. Every comparator's script runs
    /// through `get_if_var`; a component without scripts reads inactive.
    pub(crate) fn get_if_active(client: &Client, com_id: i32) -> bool {
        let Some(com) = client.if_(com_id as usize) else {
            return false;
        };
        let Some(comparator) = &com.script_comparator else {
            return false;
        };
        let Some(operand) = &com.script_operand else {
            return false;
        };
        for (i, op) in comparator.iter().enumerate() {
            if !interface_comparator_passes(client, com_id, operand[i], *op, i) {
                return false;
            }
        }
        true
    }
}

impl ScriptState<'_> {
    fn run(mut self) -> Option<i32> {
        loop {
            let Some(opcode) = self.next_opcode() else {
                return Some(-1);
            };
            if opcode == 0 {
                return Some(self.acc);
            }
            let Some((register, next_arithmetic)) = self.execute(opcode) else {
                return Some(-1);
            };
            self.apply_arithmetic(register, next_arithmetic);
        }
    }

    fn next_opcode(&mut self) -> Option<i32> {
        let opcode = self.script.get(self.pc).copied()?;
        self.pc += 1;
        Some(opcode)
    }

    fn operand(&mut self) -> Option<i32> {
        let value = self.script.get(self.pc).copied()?;
        self.pc += 1;
        Some(value)
    }

    fn execute(&mut self, opcode: i32) -> Option<(i32, i32)> {
        match opcode {
            15..=17 => Some((0, opcode - 14)),
            18 => Some((self.coord_x(), 0)),
            19 => Some((self.coord_z(), 0)),
            20 => Some((self.operand()?, 0)),
            1..=14 => self.execute_value(opcode).map(|value| (value, 0)),
            _ => Some((0, 0)),
        }
    }

    fn execute_value(&mut self, opcode: i32) -> Option<i32> {
        match opcode {
            1..=3 | 6 => self.execute_stat(opcode),
            4 | 10 => self.execute_inventory(opcode),
            5 | 7 | 13 | 14 => self.execute_var(opcode),
            8 | 9 | 11 | 12 => Some(self.execute_misc(opcode)),
            _ => Some(0),
        }
    }

    fn execute_stat(&mut self, opcode: i32) -> Option<i32> {
        match opcode {
            1 => self.stat_level(),
            2 => self.stat_base_level(),
            3 => self.stat_xp(),
            6 => self.stat_xp_remaining(),
            _ => Some(0),
        }
    }

    fn execute_inventory(&mut self, opcode: i32) -> Option<i32> {
        match opcode {
            4 => self.inv_count(),
            10 => self.inv_contains(),
            _ => Some(0),
        }
    }

    fn execute_var(&mut self, opcode: i32) -> Option<i32> {
        match opcode {
            5 => self.push_var(),
            7 => self.var_percentage(),
            13 => self.test_bit(),
            14 => self.push_varbit(),
            _ => Some(0),
        }
    }

    fn execute_misc(&self, opcode: i32) -> i32 {
        match opcode {
            8 => self.combat_level(),
            9 => self.total_level(),
            11 => self.client.runenergy,
            12 => self.client.runweight,
            _ => 0,
        }
    }

    fn stat_level(&mut self) -> Option<i32> {
        let skill = self.operand()?;
        Some(
            self.client
                .stat_effective_level
                .get(skill as usize)
                .copied()
                .unwrap_or(0),
        )
    }

    fn stat_base_level(&mut self) -> Option<i32> {
        let skill = self.operand()?;
        Some(
            self.client
                .stat_base_level
                .get(skill as usize)
                .copied()
                .unwrap_or(0),
        )
    }

    fn stat_xp(&mut self) -> Option<i32> {
        let skill = self.operand()?;
        Some(
            self.client
                .stat_xp
                .get(skill as usize)
                .copied()
                .unwrap_or(0),
        )
    }

    fn stat_xp_remaining(&mut self) -> Option<i32> {
        let skill = self.operand()?;
        let base = self
            .client
            .stat_base_level
            .get(skill as usize)
            .copied()
            .unwrap_or(0);
        Some(
            level_experience()
                .get((base - 1) as usize)
                .copied()
                .unwrap_or(0),
        )
    }

    fn inv_count(&mut self) -> Option<i32> {
        let com_id = self.operand()?;
        let obj = self.operand()? + 1;
        let com = self.client.if_(com_id as usize)?;
        let Some((link_obj_type, link_obj_number)) =
            com.link_obj_type.as_ref().zip(com.link_obj_number.as_ref())
        else {
            return Some(0);
        };
        if obj < 0 || obj as usize >= self.client.cache.objs.len() {
            return Some(0);
        }
        let object = &self.client.cache.objs[obj as usize];
        if object.members && !self.client.config.members {
            return Some(0);
        }
        Some(
            link_obj_type
                .iter()
                .zip(link_obj_number)
                .filter_map(|(link_type, link_number)| (*link_type == obj).then_some(*link_number))
                .sum(),
        )
    }

    fn inv_contains(&mut self) -> Option<i32> {
        let com_id = self.operand()?;
        let obj = self.operand()? + 1;
        let com = self.client.if_(com_id as usize)?;
        let Some(link_obj_type) = com.link_obj_type.as_ref() else {
            return Some(0);
        };
        if obj >= 0
            && (obj as usize) < self.client.cache.objs.len()
            && (!self.client.cache.objs[obj as usize].members || self.client.config.members)
            && link_obj_type.contains(&obj)
        {
            Some(999_999_999)
        } else {
            Some(0)
        }
    }

    fn push_var(&mut self) -> Option<i32> {
        let id = self.operand()?;
        Some(self.client.var.get(id as usize).copied().unwrap_or(0))
    }

    fn var_percentage(&mut self) -> Option<i32> {
        let id = self.operand()?;
        let value = self.client.var.get(id as usize).copied().unwrap_or(0);
        Some(((value as i64 * 100) / 46875) as i32)
    }

    fn test_bit(&mut self) -> Option<i32> {
        let varp = self.operand()?;
        let lsb = self.operand()?;
        let varp = self.client.var.get(varp as usize).copied().unwrap_or(0);
        let lsb = (lsb & 31) as u32;
        Some(i32::from(varp & (1i32 << lsb) != 0))
    }

    fn push_varbit(&mut self) -> Option<i32> {
        let id = self.operand()?;
        let varbit = self.client.cache.varbits.get(id as usize)?;
        let value = self
            .client
            .var
            .get(varbit.basevar as usize)
            .copied()
            .unwrap_or(0);
        let startbit = (varbit.startbit & 31) as u32;
        let mask = match varbit.endbit - varbit.startbit {
            0..=30 => (1 << (varbit.endbit - varbit.startbit + 1)) - 1,
            _ => -1,
        };
        Some((value >> startbit) & mask)
    }

    fn combat_level(&self) -> i32 {
        self.client
            .local_player
            .as_ref()
            .map(|p| p.combat_level)
            .unwrap_or(0)
    }

    fn total_level(&self) -> i32 {
        let mut total = 0;
        for i in 0..Skill::count {
            if Skill::used[i] {
                total += self.client.stat_base_level.get(i).copied().unwrap_or(0);
            }
        }
        total
    }

    fn coord_x(&self) -> i32 {
        self.client
            .local_player
            .as_ref()
            .map_or(0, |player| (player.x >> 7) + self.client.map_build_base_x)
    }

    fn coord_z(&self) -> i32 {
        self.client
            .local_player
            .as_ref()
            .map_or(0, |player| (player.z >> 7) + self.client.map_build_base_z)
    }

    fn apply_arithmetic(&mut self, register: i32, next_arithmetic: i32) {
        if next_arithmetic != 0 {
            self.arithmetic = next_arithmetic;
            return;
        }
        match self.arithmetic {
            0 => self.acc = self.acc.wrapping_add(register),
            1 => self.acc = self.acc.wrapping_sub(register),
            2 if register != 0 => self.acc = self.acc.wrapping_div(register),
            3 => self.acc = self.acc.wrapping_mul(register),
            _ => {}
        }
        self.arithmetic = 0;
    }
}

fn interface_comparator_passes(
    client: &Client,
    com_id: i32,
    operand: i32,
    comparator: i32,
    index: usize,
) -> bool {
    let Some(value) = Renderer::get_if_var(client, com_id, index as i32) else {
        return false;
    };
    match comparator {
        2 => value < operand,
        3 => value > operand,
        4 => value != operand,
        _ => value == operand,
    }
}

pub(super) fn inf(value: i32) -> String {
    if value >= 999_999_999 {
        "*".into()
    } else {
        value.to_string()
    }
}
