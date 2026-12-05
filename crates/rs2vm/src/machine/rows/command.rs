use super::super::execute::{
    engine, known, pop, pop_args, pop_array, pop_text, unsupported, Exec, ExecResult, Step,
};
use super::*;
use crate::program::{ConfigValue, Enum};
use crate::Coord;

impl Exec<'_, '_> {
    pub(super) fn command_family(
        &mut self,
        st: &mut State,
        name: &'static str,
        slot: usize,
    ) -> ExecResult<Step> {
        if matches!(
            name,
            "add"
                | "sub"
                | "multiply"
                | "divide"
                | "modulo"
                | "testbit"
                | "getbit_range"
                | "clearbit"
                | "clearbit_range"
                | "setbit_range_toint"
                | "movecoord"
                | "coordx"
                | "coordz"
                | "distance"
                | "map_findsquare"
        ) {
            return self.number(st, name);
        }
        if matches!(
            name,
            "string_length"
                | "lowercase"
                | "split_init"
                | "split_pagecount"
                | "split_linecount"
                | "split_get"
                | "split_getanim"
        ) {
            return self.layout(st, name);
        }
        if name.starts_with("npc_") || matches!(name, "spotanim_npc" | "nc_name") {
            return self.npc(st, name, slot);
        }
        self.command_body(st, name, slot)
    }
    fn command_body(
        &mut self,
        st: &mut State,
        name: &'static str,
        slot: usize,
    ) -> ExecResult<Step> {
        match name {
            "p_teleport" | "p_telejump" | "p_exactmove" => self.move_command(st, name),
            "p_delay" | "p_arrivedelay" => self.delay_command(st, name),
            "if_openchat" | "if_close" | "p_pausebutton" => self.modal_command(st, name),
            "uid" | "p_finduid" => self.uid_command(st, name),
            "queue" | "longqueue" | "settimer" | "cleartimer" | "clearqueue" | "gettimer" => {
                self.timer_command(st, name)
            }
            "stat" | "inv_total" | "inv_totalcat" | "inv_getobj" | "inv_del" | "obj_add" => {
                self.inventory_command(st, name)
            }
            _ => self.command_rest_body(st, name, slot),
        }
    }
    fn command_rest_body(
        &mut self,
        st: &mut State,
        name: &'static str,
        slot: usize,
    ) -> ExecResult<Step> {
        match name {
            "mes" | "text_gender" | "coord" | "map_members" | "map_clock" => {
                self.simple_command(st, name)
            }
            "loc_add" | "loc_change" | "loc_del" | "loc_coord" | "loc_type" | "loc_angle"
            | "loc_shape" | "loc_category" | "loc_param" | "loc_name" | "lc_param"
            | "loc_findallzone" | "loc_findnext" => self.loc(st, name, slot),
            "enum" => self.enum_command(st),
            _ => {
                self.cosmetic(st, name)?;
                Ok(Step::Next)
            }
        }
    }
    /// PlayerOps.ts:440-452. The two commands have the same zone-allocation guard.
    fn move_command(&mut self, st: &mut State, name: &'static str) -> ExecResult<Step> {
        if name == "p_exactmove" {
            return self.exactmove_command(st);
        }
        let to = pop(st)?;
        self.move_to(
            st,
            to,
            if name == "p_teleport" {
                MoveKind::Teleport
            } else {
                MoveKind::Telejump
            },
        )
    }
    /// PlayerOps.ts:939-947: exactMove preserves the player's current height plane.
    fn exactmove_command(&mut self, st: &mut State) -> ExecResult<Step> {
        let args = pop_array::<5>(st)?;
        self.validate_coord(st, args[0])?;
        self.validate_coord(st, args[1])?;
        let to = match (known(st, &self.arena, args[1]), st.player) {
            (Some(end), PlayerPos::Tile(cur)) => {
                Value::Known(Coord::new(Coord(end).x(), cur.level(), Coord(end).z()).0)
            }
            _ => {
                return Err(
                    unsupported(st.at, "exact movement needs a proved current level").into(),
                )
            }
        };
        self.move_to(
            st,
            to,
            MoveKind::Exact {
                start: args[0],
                end: args[1],
                start_cycle: args[2],
                end_cycle: args[3],
                direction: args[4],
            },
        )
    }
    /// PlayerOps.ts:359-380. Delay invalidation is one shared transfer.
    fn delay_command(&mut self, st: &mut State, name: &str) -> ExecResult<Step> {
        if name != "p_arrivedelay" {
            let value = pop(st)?;
            let n = self.required(st, value)?;
            if n == -1 {
                return Err(engine(st.at, "null delay").into());
            }
            if n < 0 {
                return Err(unsupported(st.at, "negative delay timing").into());
            }
            self.suspend(st, (n as u32).saturating_add(1), false)?;
        } else {
            self.suspend(st, 1, true)?;
        }
        Ok(Step::Next)
    }
    /// PlayerOps.ts:655-657,724-727; Player.ts:760-813,2222-2229.
    /// PlayerOps.ts:425-427; Player.ts:819-825. Stop at input, not at its cancelled tail.
    fn modal_command(&mut self, st: &mut State, name: &str) -> ExecResult<Step> {
        match name {
            "if_close" => self.close(st, true)?,
            "p_pausebutton" => {
                if st.modal == Modal::default() {
                    return Err(unsupported(st.at, "pause has no modal to cancel").into());
                }
                self.close(st, true)?;
                self.audit.cancellations += 1;
                st.transfers.cancellations += 1;
                return Ok(Step::End(End::AwaitingInput));
            }
            _ => {
                if st.modal.main.is_some() || st.modal.side.is_some() {
                    return Err(unsupported(st.at, "chat open with another modal slot open").into());
                }
                let value = pop(st)?;
                let id = self.not_null(st, value)?;
                st.modal.chat = Some(id);
                self.effect(
                    st,
                    Effect::Modal {
                        state: st.modal.clone(),
                    },
                )?;
            }
        }
        Ok(Step::Next)
    }
    fn uid_command(&mut self, st: &mut State, name: &str) -> ExecResult<Step> {
        if name == "p_finduid" {
            if !st.protected {
                return Err(unsupported(st.at, "p_finduid without protected entry access").into());
            }
            let uid = pop(st)?;
            let own = self.observe(
                st,
                AtomKind::Uid,
                CondClass::Opaque,
                (i32::MIN, i32::MAX),
                false,
            )?;
            let same = uid == own
                || matches!(
                    domains::recorded(
                        &st.conds,
                        &Pred::Cmp {
                            lhs: uid,
                            op: CmpOp::Eq,
                            rhs: own
                        }
                    ),
                    Some(true)
                );
            if !same {
                return Err(unsupported(st.at, "p_finduid does not prove the entry player").into());
            }
            st.protected = true;
            self.push(st, Value::Known(1))?;
        } else {
            let value = self.observe(
                st,
                AtomKind::Uid,
                CondClass::Opaque,
                (i32::MIN, i32::MAX),
                false,
            )?;
            self.push(st, value)?;
        }
        Ok(Step::Next)
    }
    /// PlayerOps.ts:149-181,890-904,1102-1105. Starting never runs the target.
    fn timer_command(&mut self, st: &mut State, name: &'static str) -> ExecResult<Step> {
        if name == "settimer" {
            self.settimer_command(st)?;
        } else if name == "gettimer" {
            return self.gettimer_command(st, name);
        } else if matches!(name, "cleartimer" | "clearqueue") {
            pop(st)?;
            self.effect(
                st,
                Effect::Defer {
                    kind: DeferKind::Cancel,
                    command: name,
                },
            )?;
        } else {
            let args = pop_args(st, if name == "queue" { 3 } else { 4 })?;
            let id = self.required(st, args[0])?;
            if id < 0 || self.machine.program.script(ScriptId(id as u32)).is_none() {
                return Err(engine(st.at, "queue script does not exist").into());
            }
        }
        if matches!(name, "settimer" | "queue" | "longqueue") {
            self.effect(
                st,
                Effect::Defer {
                    kind: DeferKind::Start,
                    command: name,
                },
            )?;
        }
        Ok(Step::Next)
    }
    fn settimer_command(&mut self, st: &mut State) -> ExecResult<()> {
        let Text::Lit(types) = pop_text(st)? else {
            return Err(unsupported(st.at, "unknown timer argument types").into());
        };
        for ty in types.chars().rev() {
            if ty == 's' {
                pop_text(st)?;
            } else {
                for _ in 0..ty.len_utf16() {
                    pop(st)?;
                }
            }
        }
        let args = pop_array::<2>(st)?;
        let id = self.required(st, args[0])?;
        if id < 0 || self.machine.program.script(ScriptId(id as u32)).is_none() {
            return Err(engine(st.at, "timer script does not exist").into());
        }
        Ok(())
    }
    fn gettimer_command(&mut self, st: &mut State, name: &'static str) -> ExecResult<Step> {
        let value = pop(st)?;
        let id = self.required(st, value)?;
        if id < 0 || self.machine.program.script(ScriptId(id as u32)).is_none() {
            return Err(engine(st.at, "timer script does not exist").into());
        }
        let v = self.observe(
            st,
            AtomKind::Live(name),
            CondClass::Live,
            (i32::MIN, i32::MAX),
            true,
        )?;
        self.push(st, v)?;
        Ok(Step::Next)
    }
    fn inventory_command(&mut self, st: &mut State, name: &'static str) -> ExecResult<Step> {
        match name {
            "stat" => self.stat_command(st),
            "inv_del" => self.inv_del_command(st),
            "obj_add" => self.obj_add_command(st, name),
            _ => self.inv_command(st, name),
        }
    }
    fn stat_command(&mut self, st: &mut State) -> ExecResult<Step> {
        let v = pop(st)?;
        let id = self.required(st, v)?;
        if !(0..21).contains(&id) {
            return Err(engine(st.at, "invalid stat id").into());
        }
        let v = self.observe(
            st,
            AtomKind::Stat { id, base: false },
            if st.epoch == 0 {
                CondClass::Requirement
            } else {
                CondClass::Live
            },
            (i32::MIN, i32::MAX),
            false,
        )?;
        self.push(st, v)?;
        Ok(Step::Next)
    }
    fn inv_command(&mut self, st: &mut State, name: &str) -> ExecResult<Step> {
        let args = pop_array::<2>(st)?;
        let inv = self.not_null(st, args[0])?;
        if !self.machine.program.packs.invs.contains_key(&inv) {
            return Err(engine(st.at, "invalid inventory").into());
        }
        let key = self.required(st, args[1])?;
        let value = if name == "inv_total" && key < 0 {
            Value::Known(0)
        } else {
            if key < 0 {
                return Err(engine(st.at, "negative inventory argument").into());
            }
            let kind = inv_kind(name, inv, key);
            let written = self.inventory_was_mutated(st, inv);
            self.observe(
                st,
                kind,
                if st.epoch == 0 && !written {
                    CondClass::Requirement
                } else {
                    CondClass::Live
                },
                if name == "inv_getobj" {
                    (i32::MIN, i32::MAX)
                } else {
                    (0, i32::MAX)
                },
                written,
            )?
        };
        self.push(st, value)?;
        Ok(Step::Next)
    }
    /// InvOps.ts:129-141. Inventory writes refresh later reads without changing suspension age.
    fn inv_del_command(&mut self, st: &mut State) -> ExecResult<Step> {
        if !st.protected {
            return Err(unsupported(st.at, "inventory write without protected access").into());
        }
        let args = pop_array::<3>(st)?;
        let inv = self.not_null(st, args[0])?;
        if !self.machine.program.packs.invs.contains_key(&inv) {
            return Err(engine(st.at, "invalid inventory").into());
        }
        self.not_null(st, args[1])?;
        self.positive(st, args[2], true)?;
        self.effect(st, Effect::Inv { args })?;
        Ok(Step::Next)
    }
    /// Script integers are ToInt32 values, so i32::MAX is the engine stack ceiling.
    fn obj_add_command(&mut self, st: &mut State, name: &'static str) -> ExecResult<Step> {
        let args = pop_array::<4>(st)?;
        let object_id = known(st, &self.arena, args[1]);
        let count = known(st, &self.arena, args[2]);
        if object_id == Some(-1) || count == Some(-1) {
            return Ok(Step::Next);
        }
        let object_id = object_id.ok_or_else(|| unsupported(st.at, "object id is not known"))?;
        let dummy_item = self
            .machine
            .program
            .packs
            .objs
            .get(&object_id)
            .ok_or_else(|| engine(st.at, "invalid object"))?
            .dummy_item;
        self.positive(st, args[3], true)?;
        self.validate_coord(st, args[0])?;
        let count = count.ok_or_else(|| unsupported(st.at, "object count is not known"))?;
        self.positive(st, Value::Known(count), true)?;
        if dummy_item {
            return Err(engine(st.at, "attempted to add dummy item").into());
        }
        self.effect(st, Effect::Obj { command: name })?;
        Ok(Step::Next)
    }
    fn simple_command(&mut self, st: &mut State, name: &'static str) -> ExecResult<Step> {
        match name {
            "mes" => {
                let text = pop_text(st)?;
                self.effect(st, Effect::Message { text })?;
            }
            "text_gender" => {
                pop_text(st)?;
                pop_text(st)?;
                self.push_text(st, Text::Unknown(st.at))?;
            }
            "coord" => {
                let v = self.position(st)?;
                self.push(st, v)?;
            }
            "map_members" => {
                let v =
                    self.observe(st, AtomKind::Members, CondClass::Requirement, (0, 1), false)?;
                self.push(st, v)?;
            }
            _ => {
                let v = self.observe(
                    st,
                    AtomKind::Live(name),
                    CondClass::Live,
                    (i32::MIN, i32::MAX),
                    true,
                )?;
                self.push(st, v)?;
            }
        }
        Ok(Step::Next)
    }
    /// EnumOps.ts:7-23. An absent string enum key pushes the integer default.
    fn enum_command(&mut self, st: &mut State) -> ExecResult<Step> {
        let args = pop_array::<4>(st)?;
        let input = self.required(st, args[0])?;
        let output = self.required(st, args[1])?;
        let id = self.not_null(st, args[2])?;
        let table = self
            .machine
            .program
            .packs
            .enums
            .get(&id)
            .ok_or_else(|| engine(st.at, "invalid enum"))?;
        if input != i32::from(table.input) || output != i32::from(table.output) {
            return Err(engine(st.at, "enum type mismatch").into());
        }
        if let Some(key) = known(st, &self.arena, args[3]) {
            self.enum_known_key(st, table, key)?;
        } else if table
            .values
            .values()
            .any(|v| matches!(v, ConfigValue::Text(_)))
        {
            return Err(unsupported(st.at, "enum has unknown output stack").into());
        } else {
            self.push(st, Value::Opaque(st.at))?;
        }
        Ok(Step::Next)
    }
    fn enum_known_key(&mut self, st: &mut State, table: &Enum, key: i32) -> ExecResult<()> {
        match table.values.get(&key) {
            Some(ConfigValue::Text(v)) => {
                self.charge(v.len(), st.at)?;
                self.push_text(st, Text::Lit(v.clone()))?;
            }
            Some(ConfigValue::Int(v)) => self.push(st, Value::Known(*v))?,
            None => self.push(st, Value::Known(table.int_default))?,
        }
        Ok(())
    }
}
fn inv_kind(name: &str, inv: i32, key: i32) -> AtomKind {
    match name {
        "inv_total" => AtomKind::InvTotal { inv, obj: key },
        "inv_totalcat" => AtomKind::InvCat { inv, category: key },
        _ => AtomKind::InvSlot { inv, slot: key },
    }
}
