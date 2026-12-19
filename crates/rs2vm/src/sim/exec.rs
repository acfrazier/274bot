//! Core concrete bytecode interpreter loop for `rs2vm::sim`.

use std::collections::BTreeMap;

use crate::program::{Instruction, OpCode, Operand, Program, ProgramIndex, Script};
use crate::{Coord, ScriptId, Site, VarpId};

use super::state::SimState;
use super::trace::{BranchCheck, Origin, SimRun, SimStop, SimTrace, VarpWrite};
use super::{SimContext, SimWorldView};

type BoundArgs = (Vec<(i32, Origin)>, Vec<String>);

pub(super) struct SimFrame {
    pub(super) script: ScriptId,
    pub(super) pc: i32,
    pub(super) ints: Vec<(i32, Origin)>,
    pub(super) strings: Vec<String>,
}

pub(super) struct Runner<'a> {
    pub(super) program: &'a Program,
    pub(super) index: ProgramIndex,
    pub(super) state: &'a mut SimState,
    pub(super) ctx: &'a SimContext,
    pub(super) world: &'a dyn SimWorldView,
    pub(super) frames: Vec<SimFrame>,
    pub(super) ints: Vec<(i32, Origin)>,
    pub(super) strings: Vec<String>,
    pub(super) trace: SimTrace,
    pub(super) at: Site,
    pub(super) com_text: BTreeMap<i32, String>,
    pub(super) resume_buttons: Vec<i32>,
    pub(super) last_com: i32,
    pub(super) used_choices: Vec<bool>,
    pub(super) active_loc: Option<(i32, Coord, u8, u8)>,
    pub(super) active_npc: Option<(i32, Coord)>,
    pub(super) split_lines: Vec<String>,
    pub(super) db_query_rows: Vec<i32>,
    pub(super) db_query_pos: usize,
    pub(super) dialog_turns: u16,
    pub(super) last_unmatched_opts: Option<Vec<String>>,
}

pub(super) fn run(
    program: &Program,
    state: &mut SimState,
    ctx: &SimContext,
    world: &dyn SimWorldView,
) -> SimRun {
    let mut runner = Runner {
        index: ProgramIndex::build(program),
        program,
        state,
        ctx,
        world,
        frames: Vec::new(),
        ints: Vec::new(),
        strings: Vec::new(),
        trace: SimTrace::default(),
        at: Site {
            script: ctx.script,
            pc: 0,
        },
        com_text: BTreeMap::new(),
        resume_buttons: Vec::new(),
        last_com: -1,
        used_choices: vec![false; ctx.choices.len()],
        active_loc: ctx.active_loc,
        active_npc: ctx.active_npc,
        split_lines: Vec::new(),
        db_query_rows: Vec::new(),
        db_query_pos: 0,
        dialog_turns: 0,
        last_unmatched_opts: None,
    };
    let stop = runner.execute_all();
    runner.state.track_peak_inv();
    SimRun {
        stop,
        trace: runner.trace,
    }
}

impl<'a> Runner<'a> {
    fn execute_all(&mut self) -> SimStop {
        for &v in &self.ctx.int_args {
            self.ints.push((v, Origin::Plain));
        }
        for s in &self.ctx.string_args {
            self.strings.push(s.clone());
        }
        if let Err(stop) = self.call_script(self.ctx.script, false) {
            return stop;
        }
        let stop = self.run_loop();
        if stop != SimStop::Finished || !self.ctx.run_queued {
            return stop;
        }
        self.drain_queued()
    }

    fn drain_queued(&mut self) -> SimStop {
        let mut drained = 0u32;
        while let Some((sid, int_args, str_args)) = self.state.queued.pop_front() {
            drained += 1;
            if drained > 32 {
                break;
            }
            self.ints.clear();
            self.strings.clear();
            if let Some(script) = self.program.script(sid) {
                let want_i = usize::from(script.int_args);
                for &v in int_args.iter().take(want_i) {
                    self.ints.push((v, Origin::Plain));
                }
                while self.ints.len() < want_i {
                    self.ints.push((0, Origin::Plain));
                }
                let want_s = usize::from(script.string_args);
                for s in str_args.iter().take(want_s) {
                    self.strings.push(s.clone());
                }
                while self.strings.len() < want_s {
                    self.strings.push(String::new());
                }
            }
            if let Err(stop) = self.call_script(sid, false) {
                return stop;
            }
            let stop = self.run_loop();
            if stop != SimStop::Finished {
                return stop;
            }
        }
        SimStop::Finished
    }

    fn run_loop(&mut self) -> SimStop {
        loop {
            if self.frames.is_empty() {
                return SimStop::Finished;
            }
            if self.trace.instructions >= self.ctx.max_instructions {
                return SimStop::InstructionLimit { site: self.at };
            }
            match self.step_one() {
                Ok(true) => {}
                Ok(false) => return SimStop::Finished,
                Err(stop) => return stop,
            }
        }
    }

    fn step_one(&mut self) -> Result<bool, SimStop> {
        let Some(frame) = self.frames.last_mut() else {
            return Ok(false);
        };
        let next = frame.pc + 1;
        let sid = frame.script;
        self.at = Site {
            script: sid,
            pc: next.max(0) as u32,
        };
        let Some(script) = self.program.script(sid) else {
            return Err(self.err("missing script"));
        };
        let Some(ins) = script.code.get(next as usize) else {
            return Err(self.err("pc out of bounds"));
        };
        frame.pc = next;
        self.trace.instructions = self.trace.instructions.saturating_add(1);
        let Some(op) = self.index.opcode_kind(ins.opcode) else {
            return Err(self.err("unnamed opcode"));
        };
        let operand = ins.int().unwrap_or(0);
        self.dispatch(op, ins.opcode, operand, ins)?;
        Ok(!self.frames.is_empty())
    }

    fn dispatch(
        &mut self,
        op: OpCode,
        raw_opcode: u16,
        operand: i32,
        ins: &Instruction,
    ) -> Result<(), SimStop> {
        if self.dispatch_stack(op, operand, ins)? {
            return Ok(());
        }
        if self.dispatch_pops(op, operand)? {
            return Ok(());
        }
        self.dispatch_flow(op, raw_opcode, operand)
    }

    fn dispatch_stack(
        &mut self,
        op: OpCode,
        operand: i32,
        ins: &Instruction,
    ) -> Result<bool, SimStop> {
        match op {
            OpCode::PushConstantInt => self.push_int(operand),
            OpCode::PushConstantString => self.push_const_str(ins),
            OpCode::PushIntLocal => self.op_push_int_local(operand)?,
            OpCode::PushStringLocal => self.op_push_str_local(operand)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn dispatch_pops(&mut self, op: OpCode, operand: i32) -> Result<bool, SimStop> {
        match op {
            OpCode::JoinString => self.op_join_string(operand)?,
            OpCode::PopIntLocal => self.op_pop_int_local(operand)?,
            OpCode::PopStringLocal => self.op_pop_str_local(operand)?,
            OpCode::PopIntDiscard => {
                self.pop_int()?;
            }
            OpCode::PopStringDiscard => {
                self.pop_str()?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn dispatch_flow(&mut self, op: OpCode, raw_opcode: u16, operand: i32) -> Result<(), SimStop> {
        if let Some(name) = branch_cmp_name(op) {
            return self.op_branch_cmp(name, operand);
        }
        match op {
            OpCode::Branch => self.jump_rel(operand),
            OpCode::Switch => self.op_switch(operand)?,
            OpCode::Return => {
                self.frames.pop();
            }
            OpCode::GosubWithParams | OpCode::JumpWithParams | OpCode::Gosub | OpCode::Jump => {
                self.op_call(op, operand)?;
            }
            _ => return self.dispatch_vars_or_cmd(op, raw_opcode, operand),
        }
        Ok(())
    }

    fn dispatch_vars_or_cmd(
        &mut self,
        op: OpCode,
        raw_opcode: u16,
        operand: i32,
    ) -> Result<(), SimStop> {
        match op {
            OpCode::PushVarp => self.op_push_varp(operand),
            OpCode::PopVarp => self.op_pop_varp(operand)?,
            OpCode::PushVarbit => self.op_push_varbit(operand),
            OpCode::PopVarbit => self.op_pop_varbit(operand)?,
            OpCode::PushVarn => self.push_int(
                self.state
                    .varns
                    .get(&(operand as u16))
                    .copied()
                    .unwrap_or(0),
            ),
            OpCode::PopVarn => {
                let v = self.pop_int()?;
                self.state.varns.insert(operand as u16, v);
            }
            OpCode::PushVars => self.push_int(
                self.state
                    .varss
                    .get(&(operand as u16))
                    .copied()
                    .unwrap_or(0),
            ),
            OpCode::PopVars => {
                let v = self.pop_int()?;
                self.state.varss.insert(operand as u16, v);
            }
            OpCode::Command(name) => self.exec_command(name, operand)?,
            _ => {
                let name = self
                    .program
                    .opcode(raw_opcode)
                    .ok_or_else(|| self.err("unnamed opcode"))?;
                self.exec_command(name, operand)?;
            }
        }
        Ok(())
    }

    fn push_const_str(&mut self, ins: &Instruction) {
        if let Operand::Text(s) = &ins.operand {
            self.strings.push(s.to_string());
        } else {
            self.strings.push(String::new());
        }
    }

    fn op_join_string(&mut self, count: i32) -> Result<(), SimStop> {
        let n = usize::try_from(count).unwrap_or(0);
        if n > self.strings.len() {
            return Err(self.err("string stack underflow in JOIN_STRING"));
        }
        let start = self.strings.len() - n;
        let joined: String = self.strings[start..].concat();
        self.strings.truncate(start);
        self.strings.push(joined);
        Ok(())
    }

    fn op_push_int_local(&mut self, idx: i32) -> Result<(), SimStop> {
        let val = self
            .frames
            .last()
            .and_then(|f| f.ints.get(idx as usize))
            .copied()
            .unwrap_or((0, Origin::Plain));
        self.ints.push(val);
        Ok(())
    }

    fn op_pop_int_local(&mut self, idx: i32) -> Result<(), SimStop> {
        let val = self.pop_tagged()?;
        if let Some(slot) = self
            .frames
            .last_mut()
            .and_then(|f| f.ints.get_mut(idx as usize))
        {
            *slot = val;
        }
        Ok(())
    }

    fn op_push_str_local(&mut self, idx: i32) -> Result<(), SimStop> {
        let val = self
            .frames
            .last()
            .and_then(|f| f.strings.get(idx as usize))
            .cloned()
            .unwrap_or_default();
        self.strings.push(val);
        Ok(())
    }

    fn op_pop_str_local(&mut self, idx: i32) -> Result<(), SimStop> {
        let val = self.pop_str()?;
        if let Some(slot) = self
            .frames
            .last_mut()
            .and_then(|f| f.strings.get_mut(idx as usize))
        {
            *slot = val;
        }
        Ok(())
    }

    fn op_branch_cmp(&mut self, name: &str, offset: i32) -> Result<(), SimStop> {
        let (rhs, rhs_orig) = self.pop_tagged()?;
        let (lhs, lhs_orig) = self.pop_tagged()?;
        let (op_sym, taken) = eval_branch(name, lhs, rhs);
        self.record_branch_spy(lhs, lhs_orig, rhs, rhs_orig, op_sym, taken);
        if taken {
            self.jump_rel(offset);
        }
        Ok(())
    }

    fn record_branch_spy(
        &mut self,
        lhs: i32,
        lhs_orig: Origin,
        rhs: i32,
        rhs_orig: Origin,
        op: &'static str,
        taken: bool,
    ) {
        if lhs_orig != Origin::Plain {
            self.trace.branch_checks.push(BranchCheck {
                site: self.at,
                origin: lhs_orig,
                actual: lhs,
                op,
                threshold: rhs,
                taken,
            });
        } else if rhs_orig != Origin::Plain {
            self.trace.branch_checks.push(BranchCheck {
                site: self.at,
                origin: rhs_orig,
                actual: rhs,
                op: flip_op(op),
                threshold: lhs,
                taken,
            });
        }
    }

    fn op_switch(&mut self, table_idx: i32) -> Result<(), SimStop> {
        let key = self.pop_int()?;
        let offset = self
            .program
            .script(self.at.script)
            .and_then(|s| s.switches.get(table_idx as usize))
            .and_then(|tbl| tbl.get(&key))
            .copied();
        if let Some(delta) = offset {
            self.jump_rel(delta);
        }
        Ok(())
    }

    fn op_call(&mut self, op: OpCode, operand: i32) -> Result<(), SimStop> {
        let target = if matches!(op, OpCode::Gosub | OpCode::Jump) {
            self.pop_int()?
        } else {
            operand
        };
        let is_jump = matches!(op, OpCode::Jump | OpCode::JumpWithParams);
        self.call_script(ScriptId(target as u32), is_jump)
    }

    pub(super) fn call_script(&mut self, target: ScriptId, is_jump: bool) -> Result<(), SimStop> {
        if !is_jump && self.frames.len() > 50 {
            return Err(self.err("frame depth exceeded 50"));
        }
        let Some(script) = self.program.script(target) else {
            return Err(self.err(&format!("missing script {}", target.0)));
        };
        let (ints, strings) = self.bind_args(script)?;
        if is_jump {
            self.frames.clear();
        }
        self.frames.push(SimFrame {
            script: target,
            pc: -1,
            ints,
            strings,
        });
        Ok(())
    }

    fn bind_args(&mut self, script: &Script) -> Result<BoundArgs, SimStop> {
        let mut ints = vec![(0, Origin::Plain); usize::from(script.int_locals)];
        let ia = usize::from(script.int_args);
        if self.ints.len() < ia {
            return Err(self.err(&format!("int arg underflow calling {}", script.name)));
        }
        let start = self.ints.len() - ia;
        ints[..ia].copy_from_slice(&self.ints[start..]);
        self.ints.truncate(start);

        let mut strings = vec![String::new(); usize::from(script.string_locals)];
        let sa = usize::from(script.string_args);
        if self.strings.len() < sa {
            return Err(self.err(&format!("string arg underflow calling {}", script.name)));
        }
        for i in (0..sa).rev() {
            strings[i] = self.strings.pop().unwrap_or_default();
        }
        Ok((ints, strings))
    }

    fn op_push_varp(&mut self, operand: i32) {
        let id = VarpId((operand & 0xffff) as u16);
        let is_str = self.program.packs.varps.get(&id).is_some_and(|v| v.string);
        if is_str {
            let s = self
                .state
                .string_varps
                .get(&id)
                .cloned()
                .unwrap_or_default();
            self.strings.push(s);
        } else {
            let v = self.state.varp(id);
            self.ints.push((v, Origin::Varp(id)));
        }
    }

    fn op_pop_varp(&mut self, operand: i32) -> Result<(), SimStop> {
        let id = VarpId((operand & 0xffff) as u16);
        let is_str = self.program.packs.varps.get(&id).is_some_and(|v| v.string);
        if is_str {
            let s = self.pop_str()?;
            self.state.string_varps.insert(id, s);
        } else {
            let new = self.pop_int()?;
            let old = self.state.set_varp(id, new);
            if old != new {
                self.trace.varp_writes.push(VarpWrite {
                    site: self.at,
                    varp: id,
                    old,
                    new,
                });
            }
        }
        Ok(())
    }

    fn op_push_varbit(&mut self, operand: i32) {
        let id = (operand & 0xffff) as u16;
        let v = self.state.varbit(self.program, id);
        self.ints.push((v, Origin::Varbit(id)));
    }

    fn op_pop_varbit(&mut self, operand: i32) -> Result<(), SimStop> {
        let id = (operand & 0xffff) as u16;
        let val = self.pop_int()?;
        if let Some((varp, old, new)) = self.state.set_varbit(self.program, id, val) {
            if old != new {
                self.trace.varp_writes.push(VarpWrite {
                    site: self.at,
                    varp,
                    old,
                    new,
                });
            }
        }
        Ok(())
    }

    fn jump_rel(&mut self, delta: i32) {
        if let Some(frame) = self.frames.last_mut() {
            frame.pc += delta;
        }
    }

    pub(super) fn push_int(&mut self, v: i32) {
        self.ints.push((v, Origin::Plain));
    }

    pub(super) fn push_origin(&mut self, v: i32, origin: Origin) {
        self.ints.push((v, origin));
    }

    pub(super) fn pop_tagged(&mut self) -> Result<(i32, Origin), SimStop> {
        self.ints
            .pop()
            .ok_or_else(|| self.err("int stack underflow"))
    }

    pub(super) fn pop_int(&mut self) -> Result<i32, SimStop> {
        Ok(self.pop_tagged()?.0)
    }

    pub(super) fn pop_ints<const N: usize>(&mut self) -> Result<[i32; N], SimStop> {
        let mut out = [0; N];
        for slot in out.iter_mut().rev() {
            *slot = self.pop_int()?;
        }
        Ok(out)
    }

    pub(super) fn pop_str(&mut self) -> Result<String, SimStop> {
        self.strings
            .pop()
            .ok_or_else(|| self.err("string stack underflow"))
    }

    pub(super) fn err(&self, msg: &str) -> SimStop {
        SimStop::Error {
            site: self.at,
            reason: msg.to_owned(),
        }
    }
}

fn branch_cmp_name(op: OpCode) -> Option<&'static str> {
    match op {
        OpCode::BranchNot => Some("BRANCH_NOT"),
        OpCode::BranchEquals => Some("BRANCH_EQUALS"),
        OpCode::BranchLessThan => Some("BRANCH_LESS_THAN"),
        OpCode::BranchGreaterThan => Some("BRANCH_GREATER_THAN"),
        OpCode::BranchLessThanOrEquals => Some("BRANCH_LESS_THAN_OR_EQUALS"),
        OpCode::BranchGreaterThanOrEquals => Some("BRANCH_GREATER_THAN_OR_EQUALS"),
        _ => None,
    }
}

fn eval_branch(name: &str, lhs: i32, rhs: i32) -> (&'static str, bool) {
    match name {
        "BRANCH_NOT" => ("!=", lhs != rhs),
        "BRANCH_EQUALS" => ("==", lhs == rhs),
        "BRANCH_LESS_THAN" => ("<", lhs < rhs),
        "BRANCH_GREATER_THAN" => (">", lhs > rhs),
        "BRANCH_LESS_THAN_OR_EQUALS" => ("<=", lhs <= rhs),
        _ => (">=", lhs >= rhs),
    }
}

fn flip_op(op: &'static str) -> &'static str {
    match op {
        "<" => ">",
        "<=" => ">=",
        ">" => "<",
        ">=" => "<=",
        other => other,
    }
}
