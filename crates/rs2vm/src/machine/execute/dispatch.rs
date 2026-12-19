use super::stack::{jump, known, pop, pop_text};
use super::*;
use crate::program::{Instruction, OpCode, Operand, Script};

struct Fetched<'a> {
    op: OpCode,
    operand: i32,
    instruction: &'a Instruction,
}

impl<'a, 'b> Exec<'a, 'b> {
    pub(super) fn dispatch(&mut self, st: &mut State) -> ExecResult<Step> {
        let fetched = self.fetch(st)?;
        self.exec(st, fetched.op, fetched.operand, fetched.instruction)
    }
    fn fetch(&mut self, st: &mut State) -> Result<Fetched<'a>, Stop> {
        if let Some(end) = st.forced_end.take() {
            return Err(Stop::Path(end));
        }
        let Some(frame) = st.frames.last_mut() else {
            return Err(Stop::Path(End::Finished));
        };
        let next = frame
            .pc
            .checked_add(1)
            .ok_or_else(|| engine(st.at, "instruction index overflow"))?;
        st.at = Site {
            script: frame.script,
            pc: next as u32,
        };
        op_limit_stop(st.ops, st.at)?;
        let count = self.stats.instructions + 1;
        if count > self.limits.instructions {
            return Err(self
                .failure("instructions", self.limits.instructions, count, st.at)
                .into());
        }
        self.stats.instructions = count;
        st.ops.min += 1;
        st.ops.max += 1;
        let instruction = fetch_instruction(self, st.at, frame.script, next)?;
        frame.pc = next;
        let op = self
            .machine
            .program
            .opcode_kind(instruction.opcode)
            .ok_or_else(|| unsupported(st.at, "unnamed opcode"))?;
        let operand = match &instruction.operand {
            Operand::Int(i) => *i,
            Operand::Text(_) => 0,
        };
        Ok(Fetched {
            op,
            operand,
            instruction,
        })
    }
    fn exec(
        &mut self,
        st: &mut State,
        op: OpCode,
        operand: i32,
        instruction: &Instruction,
    ) -> ExecResult<Step> {
        match op {
            OpCode::PushConstantInt => self.push(st, Value::Known(operand))?,
            OpCode::PushConstantString => self.push_constant_string(st, instruction)?,
            OpCode::JoinString => self.join_strings(st, operand)?,
            OpCode::PushIntLocal => self.push_int_local(st, operand)?,
            OpCode::PopIntLocal => self.pop_int_local(st, operand)?,
            OpCode::PushStringLocal => self.push_string_local(st, operand)?,
            OpCode::PopStringLocal => self.pop_string_local(st, operand)?,
            _ => return self.exec_control(st, op, operand),
        }
        Ok(Step::Next)
    }
    fn exec_control(&mut self, st: &mut State, op: OpCode, operand: i32) -> ExecResult<Step> {
        match op {
            OpCode::PopIntDiscard => {
                pop(st)?;
            }
            OpCode::PopStringDiscard => {
                pop_text(st)?;
            }
            OpCode::Branch => jump(st, operand)?,
            OpCode::BranchNot => return self.branch_compare(st, CmpOp::Ne, operand),
            OpCode::BranchEquals => return self.branch_compare(st, CmpOp::Eq, operand),
            OpCode::BranchLessThan => return self.branch_compare(st, CmpOp::Lt, operand),
            OpCode::BranchGreaterThan => return self.branch_compare(st, CmpOp::Gt, operand),
            OpCode::BranchLessThanOrEquals => return self.branch_compare(st, CmpOp::Le, operand),
            OpCode::BranchGreaterThanOrEquals => {
                return self.branch_compare(st, CmpOp::Ge, operand)
            }
            OpCode::Switch => return self.switch(st, operand),
            OpCode::Return => return self.return_frame(st),
            OpCode::GosubWithParams => self.jump_or_call(st, false, false, operand)?,
            OpCode::JumpWithParams => self.jump_or_call(st, true, false, operand)?,
            OpCode::Gosub => self.jump_or_call(st, false, true, operand)?,
            OpCode::Jump => self.jump_or_call(st, true, true, operand)?,
            _ => return self.exec_vars(st, op, operand),
        }
        Ok(Step::Next)
    }
    fn return_frame(&mut self, st: &mut State) -> ExecResult<Step> {
        if st.frames.len() > 1 {
            st.frames.pop();
            return Ok(Step::Returned);
        }
        self.finish(st)?;
        Ok(Step::End(End::Finished))
    }
    fn exec_vars(&mut self, st: &mut State, op: OpCode, operand: i32) -> ExecResult<Step> {
        match op {
            OpCode::PushVarp => self.var_op(st, op, operand)?,
            OpCode::PopVarp => self.var_op(st, op, operand)?,
            OpCode::PushVarbit => self.var_op(st, op, operand)?,
            OpCode::PopVarbit => self.var_op(st, op, operand)?,
            OpCode::PushVarn => self.var_op(st, op, operand)?,
            OpCode::PushVars => self.var_op(st, op, operand)?,
            OpCode::DefineArray | OpCode::PushArrayInt | OpCode::PopArrayInt => {
                return Ok(Step::End(engine(st.at, "engine array opcode throws")))
            }
            OpCode::Command(name) => return self.command_resolved(st, name, operand),
            _ => {
                return Err(
                    unsupported(st.at, "opcode is outside the closed command inventory").into(),
                );
            }
        }
        Ok(Step::Next)
    }
    fn push_constant_string(
        &mut self,
        st: &mut State,
        instruction: &Instruction,
    ) -> ExecResult<()> {
        let Operand::Text(text) = &instruction.operand else {
            return Err(engine(st.at, "string operand missing").into());
        };
        self.charge(text.len(), st.at)?;
        self.push_text(st, Text::Lit(text.clone()))?;
        Ok(())
    }
    fn push_int_local(&mut self, st: &mut State, operand: i32) -> ExecResult<()> {
        let v = st
            .frames
            .last()
            .and_then(|f| f.ints.get(operand as usize))
            .copied()
            .ok_or_else(|| unsupported(st.at, "int local outside frame"))?;
        self.push(st, v)?;
        Ok(())
    }
    fn pop_int_local(&mut self, st: &mut State, operand: i32) -> ExecResult<()> {
        let v = pop(st)?;
        let at = st.at;
        let dst = st
            .frames
            .last_mut()
            .and_then(|f| f.ints.get_mut(operand as usize))
            .ok_or_else(|| unsupported(at, "int local outside frame"))?;
        *dst = v;
        Ok(())
    }
    fn push_string_local(&mut self, st: &mut State, operand: i32) -> ExecResult<()> {
        let v = st
            .frames
            .last()
            .and_then(|f| f.strings.get(operand as usize))
            .ok_or_else(|| unsupported(st.at, "string local outside frame"))?;
        let v = self.clone_text(v, st.at)?;
        self.push_text(st, v)?;
        Ok(())
    }
    fn pop_string_local(&mut self, st: &mut State, operand: i32) -> ExecResult<()> {
        let v = pop_text(st)?;
        let at = st.at;
        let dst = st
            .frames
            .last_mut()
            .and_then(|f| f.strings.get_mut(operand as usize))
            .ok_or_else(|| unsupported(at, "string local outside frame"))?;
        *dst = v;
        Ok(())
    }
    fn branch_compare(&mut self, st: &mut State, op: CmpOp, operand: i32) -> ExecResult<Step> {
        let rhs = pop(st)?;
        let lhs = pop(st)?;
        if let (Some(a), Some(b)) = (known(st, &self.arena, lhs), known(st, &self.arena, rhs)) {
            if op.test(a, b) {
                jump(st, operand)?;
            }
            return Ok(Step::Next);
        }
        let pred = Pred::Cmp { lhs, op, rhs };
        if let Some(truth) = domains::recorded(&st.conds, &pred) {
            if truth {
                jump(st, operand)?;
            }
            return Ok(Step::Next);
        }
        let mut children = self.split(st, pred)?;
        for child in &mut children {
            if pop(child)? == Value::Known(1) {
                jump(child, operand)?;
            }
        }
        Ok(Step::Split(children))
    }
    fn join_strings(&mut self, st: &mut State, operand: i32) -> ExecResult<()> {
        if operand < 0 || operand as usize > st.strings.len() {
            return Err(unsupported(st.at, "string stack underflow").into());
        }
        let start = st.strings.len() - operand as usize;
        let parts = &st.strings[start..];
        let text = if parts.iter().all(|p| matches!(p, Text::Lit(_))) {
            let len = parts.iter().map(Text::bytes).sum();
            self.charge(len, st.at)?;
            let mut joined = String::with_capacity(len);
            for part in parts {
                if let Text::Lit(text) = part {
                    joined.push_str(text);
                }
            }
            Text::Lit(joined.into_boxed_str())
        } else {
            Text::Unknown(st.at)
        };
        st.strings.truncate(start);
        self.push_text(st, text)?;
        Ok(())
    }
    fn jump_or_call(
        &mut self,
        st: &mut State,
        is_jump: bool,
        from_stack: bool,
        operand: i32,
    ) -> ExecResult<()> {
        let target = if from_stack {
            let v = pop(st)?;
            known(st, &self.arena, v)
                .ok_or_else(|| unsupported(st.at, "unknown stack call target"))?
        } else {
            operand
        };
        self.call(st, ScriptId(target as u32), is_jump)?;
        Ok(())
    }
    /// Call or jump procedure semantics follow `CoreOps.ts:225-261` and
    /// `ScriptState.ts:334-376`; the frame's `called` site counts callers.
    fn call(&mut self, st: &mut State, target: ScriptId, jump: bool) -> ExecResult<()> {
        if !jump && st.frames.len() > 50 {
            return Err(engine(st.at, "engine frame limit").into());
        }
        let script = self
            .machine
            .program
            .script(target)
            .ok_or_else(|| engine(st.at, "call target missing"))?;
        if st.ints.len() < script.int_args as usize
            || st.strings.len() < script.string_args as usize
        {
            return Err(unsupported(st.at, "call argument stack underflow").into());
        }
        if script.int_args > script.int_locals || script.string_args > script.string_locals {
            return Err(engine(st.at, "callee argument exceeds locals").into());
        }
        self.charge(
            script.int_locals as usize * std::mem::size_of::<Value>()
                + script.string_locals as usize * std::mem::size_of::<Text>(),
            st.at,
        )?;
        let ints = take_int_args(st, script);
        let strings = take_string_args(st, script)?;
        let called = if jump { None } else { Some(st.at) };
        if jump {
            st.frames.clear();
        }
        self.reserve(&mut st.frames, 1, st.at)?;
        st.frames.push(Frame {
            script: target,
            pc: -1,
            ints,
            strings,
            called,
        });
        Ok(())
    }
    fn switch(&mut self, st: &mut State, index: i32) -> ExecResult<Step> {
        let value = pop(st)?;
        let Some(table) = self
            .machine
            .program
            .script(st.at.script)
            .and_then(|s| s.switches.get(index as usize))
        else {
            return Ok(Step::Next);
        };
        if let Some(value) = known(st, &self.arena, value) {
            if let Some(offset) = table.get(&value) {
                jump(st, *offset)?;
            }
            return Ok(Step::Next);
        }
        let targets = self.switch_targets(table, st.at)?;
        if targets.is_empty() {
            return Ok(Step::Next);
        }
        let arms = self.switch_arms(&targets, value, st.at)?;
        let mut possible = Vec::with_capacity(arms.len());
        for (pred, truth, offset) in arms {
            if domains::recorded(&st.conds, &pred).is_some_and(|known| known != truth) {
                continue;
            }
            if let Some(narrowed) = self.narrow(st, &pred, truth)? {
                possible.push((pred, truth, offset, narrowed));
            }
        }
        let choice = if possible.len() > 1 {
            Some(self.new_choice(st, possible.len())?)
        } else {
            None
        };
        self.switch_children(st, possible, choice)
    }
    fn switch_targets(
        &mut self,
        table: &std::collections::BTreeMap<i32, i32>,
        at: Site,
    ) -> Result<Vec<(i32, i32)>, EntryFailure> {
        let count = table.values().filter(|offset| **offset != 0).count();
        if count == 0 {
            return Ok(Vec::new());
        }
        self.charge(count * std::mem::size_of::<(i32, i32)>(), at)?;
        let mut targets = Vec::with_capacity(count);
        for (&key, &offset) in table {
            if offset != 0 {
                targets.push((offset, key));
            }
        }
        targets.sort_unstable();
        Ok(targets)
    }
    fn switch_arms(
        &mut self,
        targets: &[(i32, i32)],
        value: Value,
        at: Site,
    ) -> Result<Vec<(Pred, bool, i32)>, EntryFailure> {
        let count = targets.len();
        let groups = targets
            .iter()
            .enumerate()
            .filter(|(i, (offset, _))| *i == 0 || targets[*i - 1].0 != *offset)
            .count();
        self.charge(
            count * 4 + (groups + 1) * std::mem::size_of::<(Pred, bool, i32)>(),
            at,
        )?;
        let mut all = Vec::with_capacity(count);
        all.extend(targets.iter().map(|(_, key)| *key));
        let mut arms = Vec::with_capacity(groups + 1);
        let mut start = 0;
        while start < targets.len() {
            let (end, keys, offset) = group_keys(targets, start);
            self.charge((end - start) * 4, at)?;
            arms.push((
                Pred::In {
                    of: value,
                    set: keys.into_boxed_slice(),
                },
                true,
                offset,
            ));
            start = end;
        }
        arms.push((
            Pred::In {
                of: value,
                set: all.into_boxed_slice(),
            },
            false,
            0,
        ));
        self.charge(
            arms.len() * std::mem::size_of::<(Pred, bool, i32, domains::Domains)>(),
            at,
        )?;
        Ok(arms)
    }
    fn switch_children(
        &mut self,
        st: &mut State,
        possible: Vec<(Pred, bool, i32, domains::Domains)>,
        choice: Option<(u32, Vec<Site>)>,
    ) -> ExecResult<Step> {
        self.charge(possible.len() * std::mem::size_of::<State>(), st.at)?;
        let mut children = Vec::with_capacity(possible.len());
        for (n, (pred, truth, offset, narrowed)) in possible.into_iter().enumerate() {
            let mut child = self.copy_with_domains(st, narrowed)?;
            if let Some((id, chain)) = &choice {
                self.mark_choice(&mut child, pred, truth, (*id, n as u16), chain)?;
            }
            jump(&mut child, offset)?;
            children.push(child);
        }
        Ok(Step::Split(children))
    }
}
fn take_int_args(st: &mut State, script: &Script) -> Vec<Value> {
    let mut ints = vec![Value::Known(0); script.int_locals as usize];
    let start = st.ints.len() - script.int_args as usize;
    ints[..script.int_args as usize].copy_from_slice(&st.ints[start..]);
    st.ints.truncate(start);
    ints
}
fn take_string_args(st: &mut State, script: &Script) -> Result<Vec<Text>, End> {
    let mut strings = vec![Text::Lit("".into()); script.string_locals as usize];
    for index in (0..usize::from(script.string_args)).rev() {
        strings[index] = pop_text(st)?;
    }
    Ok(strings)
}
fn op_limit_stop(ops: OpCount, at: Site) -> Result<(), Stop> {
    if ops.min > ENGINE_OP_LIMIT {
        return Err(Stop::Path(engine(at, "engine instruction limit")));
    }
    if ops.max > ENGINE_OP_LIMIT {
        return Err(Stop::Path(unsupported(at, "InstructionLimitUndecided")));
    }
    Ok(())
}
fn fetch_instruction<'a>(
    e: &Exec<'a, '_>,
    at: Site,
    script_id: ScriptId,
    next: i32,
) -> Result<&'a Instruction, Stop> {
    let script = e
        .machine
        .program
        .script(script_id)
        .ok_or_else(|| engine(at, "script missing"))?;
    let instruction = script
        .code
        .get(next as usize)
        .ok_or_else(|| engine(at, "instruction outside script"))?;
    Ok(instruction)
}
fn group_keys(targets: &[(i32, i32)], start: usize) -> (usize, Vec<i32>, i32) {
    let offset = targets[start].0;
    let end = start
        + targets[start..]
            .iter()
            .take_while(|(other, _)| *other == offset)
            .count();
    let keys: Vec<i32> = targets[start..end].iter().map(|(_, key)| *key).collect();
    (end, keys, offset)
}
