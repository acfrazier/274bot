//! Dialog, stat, math, string, and queue commands for `rs2vm::sim`.

use crate::commands::{js_arith, ArithOp};
use crate::program::ConfigValue;

use super::exec::Runner;
use super::state::bit_mask;
use super::trace::{RngRoll, SimStop};

impl Runner<'_> {
    pub(super) fn exec_command(&mut self, name: &str, _operand: i32) -> Result<(), SimStop> {
        let lower = name.to_ascii_lowercase();
        let cmd = lower.as_str();
        if self.exec_inv_or_obj(cmd)?
            || self.exec_struct_or_db(cmd)?
            || self.exec_math_and_bits(cmd)?
            || self.exec_strings(cmd)?
            || self.exec_dialog_and_player(cmd)?
            || self.exec_world_loc_npc(cmd)?
        {
            return Ok(());
        }
        self.exec_fallback(cmd)
    }

    fn exec_math_and_bits(&mut self, name: &str) -> Result<bool, SimStop> {
        if self.exec_arith(name)? {
            return Ok(true);
        }
        if self.exec_bit_ops(name)? {
            return Ok(true);
        }
        match name {
            "random" => self.cmd_random()?,
            "randominc" => self.cmd_randominc()?,
            "enum" => self.cmd_enum()?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn exec_arith(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "add" => self.bin_arith(ArithOp::Add)?,
            "sub" => self.bin_arith(ArithOp::Sub)?,
            "multiply" => self.bin_arith(ArithOp::Multiply)?,
            "divide" => self.bin_arith(ArithOp::Divide)?,
            "modulo" => self.bin_arith(ArithOp::Modulo)?,
            "min" => {
                let [a, b] = self.pop_ints::<2>()?;
                self.push_int(a.min(b));
            }
            "max" => {
                let [a, b] = self.pop_ints::<2>()?;
                self.push_int(a.max(b));
            }
            "scale" => {
                let [a, b, c] = self.pop_ints::<3>()?;
                let v = if b == 0 {
                    0
                } else {
                    ((i64::from(a) * i64::from(c)) / i64::from(b)) as i32
                };
                self.push_int(v);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn bin_arith(&mut self, op: ArithOp) -> Result<(), SimStop> {
        let [a, b] = self.pop_ints::<2>()?;
        self.push_int(js_arith(op, a, b));
        Ok(())
    }

    fn exec_bit_ops(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "testbit" => {
                let [val, bit] = self.pop_ints::<2>()?;
                self.push_int(i32::from((val & (1i32.wrapping_shl(bit as u32))) != 0));
            }
            "setbit" => {
                let [val, bit] = self.pop_ints::<2>()?;
                self.push_int(val | (1i32.wrapping_shl(bit as u32)));
            }
            "clearbit" => {
                let [val, bit] = self.pop_ints::<2>()?;
                self.push_int(val & !(1i32.wrapping_shl(bit as u32)));
            }
            "togglebit" => {
                let [val, bit] = self.pop_ints::<2>()?;
                self.push_int(val ^ (1i32.wrapping_shl(bit as u32)));
            }
            "getbit_range" => self.cmd_getbit_range()?,
            "clearbit_range" => self.cmd_clearbit_range()?,
            "setbit_range_toint" => self.cmd_setbit_range_toint()?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn cmd_getbit_range(&mut self) -> Result<(), SimStop> {
        let [val, lo, hi] = self.pop_ints::<3>()?;
        let mask = bit_mask(lo.clamp(0, 31) as u8, hi.clamp(0, 31) as u8);
        self.push_int((((val as u32) >> (lo.clamp(0, 31) as u32)) & mask) as i32);
        Ok(())
    }

    fn cmd_clearbit_range(&mut self) -> Result<(), SimStop> {
        let [val, lo, hi] = self.pop_ints::<3>()?;
        let mask = bit_mask(lo.clamp(0, 31) as u8, hi.clamp(0, 31) as u8);
        self.push_int(((val as u32) & !(mask << (lo.clamp(0, 31) as u32))) as i32);
        Ok(())
    }

    fn cmd_setbit_range_toint(&mut self) -> Result<(), SimStop> {
        let [val, to, lo, hi] = self.pop_ints::<4>()?;
        let l = lo.clamp(0, 31) as u8;
        let h = hi.clamp(0, 31) as u8;
        let mask = bit_mask(l, h);
        let res = ((val as u32) & !(mask << l)) | (((to as u32) & mask) << l);
        self.push_int(res as i32);
        Ok(())
    }

    fn cmd_random(&mut self) -> Result<(), SimStop> {
        let n = self.pop_int()?;
        self.trace.rng_rolls.push(RngRoll {
            site: self.at,
            kind: "random",
            param: n,
            bounds: (0, n),
        });
        let v = if n > 0 {
            self.ctx.random_value.rem_euclid(n)
        } else {
            0
        };
        self.push_int(v);
        Ok(())
    }

    fn cmd_randominc(&mut self) -> Result<(), SimStop> {
        let n = self.pop_int()?;
        self.trace.rng_rolls.push(RngRoll {
            site: self.at,
            kind: "randominc",
            param: n,
            bounds: (0, n),
        });
        let v = if n >= 0 {
            self.ctx.random_value.rem_euclid(n + 1)
        } else {
            0
        };
        self.push_int(v);
        Ok(())
    }

    fn cmd_enum(&mut self) -> Result<(), SimStop> {
        let [_in_ty, out_ty, id, key] = self.pop_ints::<4>()?;
        let Some(table) = self.program.packs.enums.get(&id) else {
            if out_ty == i32::from(b's') {
                self.strings.push("null".to_owned());
            } else {
                self.push_int(0);
            }
            return Ok(());
        };
        match table.values.get(&key) {
            Some(ConfigValue::Text(s)) => self.strings.push(s.to_string()),
            Some(ConfigValue::Int(v)) => self.push_int(*v),
            None if out_ty == i32::from(b's') => {
                self.strings.push(table.string_default.to_string());
            }
            None => self.push_int(table.int_default),
        }
        Ok(())
    }

    fn exec_strings(&mut self, name: &str) -> Result<bool, SimStop> {
        if self.exec_string_basics(name)? {
            return Ok(true);
        }
        if self.exec_split_lines(name)? {
            return Ok(true);
        }
        if self.exec_string_push(name)? {
            return Ok(true);
        }
        Ok(false)
    }

    fn exec_string_basics(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "append" => self.cmd_append()?,
            "append_num" => self.cmd_append_num()?,
            "append_char" => self.cmd_append_char()?,
            "tostring" => self.cmd_tostring()?,
            "string_length" => self.cmd_string_length()?,
            "lowercase" => self.cmd_lowercase()?,
            "compare" => self.cmd_compare()?,
            "string_indexof_string" => self.cmd_string_indexof_string()?,
            "substring" => self.cmd_substring()?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn exec_string_push(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "text_gender" => {
                let _female = self.pop_str()?;
                let male = self.pop_str()?;
                self.strings.push(male);
            }
            "displayname" => self.strings.push("SimPlayer".to_owned()),
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn cmd_append(&mut self) -> Result<(), SimStop> {
        let b = self.pop_str()?;
        let mut a = self.pop_str()?;
        a.push_str(&b);
        self.strings.push(a);
        Ok(())
    }

    fn cmd_append_num(&mut self) -> Result<(), SimStop> {
        let n = self.pop_int()?;
        let mut a = self.pop_str()?;
        a.push_str(&n.to_string());
        self.strings.push(a);
        Ok(())
    }

    fn cmd_append_char(&mut self) -> Result<(), SimStop> {
        let ch = self.pop_int()?;
        let mut a = self.pop_str()?;
        if let Some(c) = char::from_u32(ch as u32) {
            a.push(c);
        }
        self.strings.push(a);
        Ok(())
    }

    fn cmd_tostring(&mut self) -> Result<(), SimStop> {
        let n = self.pop_int()?;
        self.strings.push(n.to_string());
        Ok(())
    }

    fn cmd_string_length(&mut self) -> Result<(), SimStop> {
        let s = self.pop_str()?;
        self.push_int(s.len() as i32);
        Ok(())
    }

    fn cmd_lowercase(&mut self) -> Result<(), SimStop> {
        let s = self.pop_str()?;
        self.strings.push(s.to_ascii_lowercase());
        Ok(())
    }

    fn cmd_compare(&mut self) -> Result<(), SimStop> {
        let b = self.pop_str()?;
        let a = self.pop_str()?;
        let ord = a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase());
        self.push_int(ord as i32);
        Ok(())
    }

    fn cmd_string_indexof_string(&mut self) -> Result<(), SimStop> {
        let text = self.pop_str()?;
        let find = self.pop_str()?;
        let idx = text.find(&find).map_or(-1, |i| i as i32);
        self.push_int(idx);
        Ok(())
    }

    fn cmd_substring(&mut self) -> Result<(), SimStop> {
        let [start, end] = self.pop_ints::<2>()?;
        let s = self.pop_str()?;
        let lo = (start.max(0) as usize).min(s.len());
        let hi = (end.max(0) as usize).min(s.len()).max(lo);
        self.strings.push(s[lo..hi].to_owned());
        Ok(())
    }

    fn exec_split_lines(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "split_init" => self.cmd_split_init()?,
            "split_pagecount" => self.cmd_split_pagecount()?,
            "split_linecount" => self.cmd_split_linecount()?,
            "split_get" => self.cmd_split_get()?,
            "split_getanim" => {
                let _page = self.pop_int()?;
                self.push_int(588);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn cmd_split_init(&mut self) -> Result<(), SimStop> {
        let [_max_w, _font] = self.pop_ints::<2>()?;
        let text = self.pop_str()?;
        self.split_lines = text
            .split('|')
            .map(|l| l.trim().to_owned())
            .filter(|l| !l.is_empty())
            .collect();
        if self.split_lines.is_empty() {
            self.split_lines.push(String::new());
        }
        Ok(())
    }

    fn cmd_split_pagecount(&mut self) -> Result<(), SimStop> {
        self.push_int(self.split_lines.len().div_ceil(4).max(1) as i32);
        Ok(())
    }

    fn cmd_split_linecount(&mut self) -> Result<(), SimStop> {
        let page = self.pop_int()?.max(0) as usize;
        let start = page * 4;
        let rem = self.split_lines.len().saturating_sub(start).min(4);
        self.push_int(rem.max(1) as i32);
        Ok(())
    }

    fn cmd_split_get(&mut self) -> Result<(), SimStop> {
        let [page, line] = self.pop_ints::<2>()?;
        let idx = (page.max(0) as usize) * 4 + (line.max(0) as usize);
        let s = self.split_lines.get(idx).cloned().unwrap_or_default();
        self.strings.push(s);
        Ok(())
    }

    fn exec_fallback(&mut self, name: &str) -> Result<(), SimStop> {
        let lower = name.to_ascii_lowercase();
        let Some(sig) = self.program.signatures.get(lower.as_str()).copied() else {
            return Err(self.err(&format!("unknown command `{name}` with no signature")));
        };
        if !is_benign_cosmetic(&lower) && !self.trace.unmodelled_ops.contains(&lower) {
            self.trace.unmodelled_ops.push(lower);
        }
        for _ in 0..sig.int_in {
            self.pop_int()?;
        }
        for _ in 0..sig.string_in {
            self.pop_str()?;
        }
        for _ in 0..sig.int_out {
            self.push_int(0);
        }
        for _ in 0..sig.string_out {
            self.strings.push(String::new());
        }
        Ok(())
    }
}

fn is_benign_cosmetic(name: &str) -> bool {
    matches!(
        name,
        "anim"
            | "say"
            | "sound_synth"
            | "midi_jingle"
            | "midi_song"
            | "facesquare"
            | "spotanim_pl"
            | "spotanim_map"
            | "spotanim_npc"
            | "projanim_map"
            | "projanim_pl"
            | "projanim_npc"
            | "cam_lookat"
            | "cam_moveto"
            | "cam_reset"
            | "cam_shake"
            | "hint_coord"
            | "hint_npc"
            | "hint_stop"
            | "loc_anim"
            | "loc_add"
            | "loc_change"
            | "loc_del"
            | "p_locmerge"
            | "npc_anim"
            | "npc_say"
            | "npc_facesquare"
            | "npc_walk"
            | "npc_setmode"
            | "npc_delay"
            | "npc_add"
            | "npc_del"
            | "npc_queue"
            | "npc_settimer"
            | "npc_statheal"
            | "obj_add"
            | "obj_del"
            | "session_log"
            | "if_setanim"
            | "if_setcolour"
            | "if_sethide"
            | "if_setmodel"
            | "if_setnpchead"
            | "if_setobject"
            | "if_setplayerhead"
            | "if_settab"
            | "if_settabactive"
            | "inv_transmit"
            | "inv_stoptransmit"
            | "buildappearance"
            | "p_stopaction"
    )
}
