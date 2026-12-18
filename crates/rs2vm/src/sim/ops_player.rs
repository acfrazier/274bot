//! Dialog, player, timer, and queue commands for `rs2vm::sim`.

use crate::{Coord, ScriptId};

use super::exec::Runner;
use super::trace::{DialogPrompt, Origin, RngRoll, SimStop};

impl Runner<'_> {
    pub(super) fn exec_dialog_and_player(&mut self, name: &str) -> Result<bool, SimStop> {
        if self.exec_dialog(name)? {
            return Ok(true);
        }
        if self.exec_player_state(name)? {
            return Ok(true);
        }
        if self.exec_player_moves(name)? {
            return Ok(true);
        }
        if self.exec_queue(name)? {
            return Ok(true);
        }
        Ok(false)
    }

    fn exec_dialog(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "if_settext" => {
                let com = self.pop_int()?;
                let text = self.pop_str()?;
                self.com_text.insert(com, text);
            }
            "if_addresumebutton" => {
                let com = self.pop_int()?;
                self.resume_buttons.push(com);
            }
            "if_openchat" | "if_openmain" | "if_openmainmodal" | "if_openoverlay" => {
                let _id = self.pop_int()?;
            }
            "if_close" => {
                self.resume_buttons.clear();
            }
            "p_pausebutton" => self.cmd_pausebutton()?,
            "mes" => {
                let text = self.pop_str()?;
                self.trace.messages.push(text);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn exec_player_state(&mut self, name: &str) -> Result<bool, SimStop> {
        if self.exec_player_last(name)? {
            return Ok(true);
        }
        self.exec_player_stats(name)
    }

    fn exec_player_last(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "last_com" => self.push_int(self.last_com),
            "last_useitem" => self.push_int(self.ctx.last_useitem),
            "last_useslot" => self.push_int(self.ctx.last_useslot),
            "last_item" => self.push_int(self.ctx.last_item),
            "last_slot" => self.push_int(self.ctx.last_slot),
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn exec_player_stats(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "stat" => self.cmd_stat(false)?,
            "stat_base" => self.cmd_stat(true)?,
            "stat_advance" => {
                let [_stat, _xp] = self.pop_ints::<2>()?;
            }
            "stat_sub" | "stat_add" | "stat_heal" => {
                let [_stat, _c, _pct] = self.pop_ints::<3>()?;
            }
            "stat_random" => self.cmd_stat_random()?,
            "damage" => {
                let [_uid, _ty, _amt] = self.pop_ints::<3>()?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn exec_player_moves(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "p_teleport" => self.cmd_move("p_teleport")?,
            "p_telejump" => self.cmd_move("p_telejump")?,
            "p_walk" => self.cmd_move("p_walk")?,
            "p_exactmove" => self.cmd_exactmove()?,
            "p_delay" => {
                let d = self.pop_int()?.max(0);
                self.state.clock = self.state.clock.saturating_add(d + 1);
            }
            "p_arrivedelay" => {
                self.state.clock = self.state.clock.saturating_add(1);
            }
            "uid" => self.push_int(1),
            "p_finduid" | "finduid" => {
                let _uid = self.pop_int()?;
                self.push_int(1);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn exec_queue(&mut self, name: &str) -> Result<bool, SimStop> {
        if self.exec_queue_push(name)? {
            return Ok(true);
        }
        if self.exec_queue_var(name)? {
            return Ok(true);
        }
        self.exec_queue_timers(name)
    }

    fn exec_queue_push(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "queue" | "strongqueue" | "weakqueue" => {
                let [script, _delay, arg] = self.pop_ints::<3>()?;
                self.queue_push(script, arg);
            }
            "longqueue" => {
                let [script, _delay, arg, _logout] = self.pop_ints::<4>()?;
                self.queue_push(script, arg);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn queue_push(&mut self, script: i32, arg: i32) {
        if script >= 0 {
            self.state
                .queued
                .push_back((ScriptId(script as u32), vec![arg], Vec::new()));
        }
    }

    fn exec_queue_var(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "queuevararg" | "strongqueuevararg" | "weakqueuevararg" => {
                self.cmd_queue_vararg(false)?;
            }
            "longqueuevararg" => {
                self.cmd_queue_vararg(true)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn exec_queue_timers(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "gettimer" => self.cmd_gettimer()?,
            "settimer" => self.cmd_settimer()?,
            "cleartimer" => {
                let id = self.pop_int()?;
                self.state.timers.remove(&id);
            }
            "clearqueue" => {
                let id = self.pop_int()?;
                self.state.queued.retain(|(s, _, _)| s.0 != id as u32);
            }
            "map_members" => self.push_int(i32::from(self.state.members)),
            "map_clock" => self.push_int(self.state.clock),
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn cmd_gettimer(&mut self) -> Result<(), SimStop> {
        let id = self.pop_int()?;
        let rem = self.state.timers.get(&id).copied().unwrap_or(0);
        self.push_int(rem);
        Ok(())
    }

    fn cmd_pausebutton(&mut self) -> Result<(), SimStop> {
        self.dialog_turns = self.dialog_turns.saturating_add(1);
        if self.dialog_turns > 60 {
            return Err(SimStop::UnmatchedDialog {
                site: self.at,
                options: vec!["<dialog exceeded 60 turns>".to_owned()],
            });
        }
        if self.resume_buttons.len() >= 2 {
            return self.pause_with_choice();
        }
        self.last_com = self.resume_buttons.first().copied().unwrap_or(-1);
        self.resume_buttons.clear();
        Ok(())
    }

    fn pause_with_choice(&mut self) -> Result<(), SimStop> {
        let options: Vec<String> = self
            .resume_buttons
            .iter()
            .map(|com| self.com_text.get(com).cloned().unwrap_or_default())
            .collect();
        let (chosen_idx, matched) = self.pick_choice(&options);
        let is_repeat_miss =
            matched.is_none() && self.last_unmatched_opts.as_deref() == Some(options.as_slice());
        self.last_com = self.resume_buttons.get(chosen_idx).copied().unwrap_or(-1);
        if matched.is_none() {
            self.last_unmatched_opts = Some(options.clone());
        } else {
            self.last_unmatched_opts = None;
        }
        if !is_repeat_miss {
            self.trace.dialogs.push(DialogPrompt {
                site: self.at,
                options: options.clone(),
                chosen_index: matched.as_ref().map(|_| chosen_idx),
                matched_choice: matched,
            });
        }
        self.resume_buttons.clear();
        if is_repeat_miss {
            return Err(SimStop::UnmatchedDialog {
                site: self.at,
                options,
            });
        }
        Ok(())
    }

    fn pick_choice(&mut self, options: &[String]) -> (usize, Option<String>) {
        self.pick_choice_unused(options)
            .or_else(|| self.pick_choice_any(options))
            .unwrap_or((0, None))
    }

    fn pick_choice_unused(&mut self, options: &[String]) -> Option<(usize, Option<String>)> {
        for (pi, want) in self.ctx.choices.iter().enumerate() {
            if self.used_choices.get(pi).copied().unwrap_or(false) {
                continue;
            }
            if let Some(result) = self.pick_choice_option(pi, want, options, true) {
                return Some(result);
            }
        }
        None
    }

    fn pick_choice_any(&mut self, options: &[String]) -> Option<(usize, Option<String>)> {
        for (pi, want) in self.ctx.choices.iter().enumerate() {
            if let Some(result) = self.pick_choice_option(pi, want, options, false) {
                return Some(result);
            }
        }
        None
    }

    fn pick_choice_option(
        &mut self,
        pi: usize,
        want: &str,
        options: &[String],
        mark_used: bool,
    ) -> Option<(usize, Option<String>)> {
        let needle = want.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return None;
        }
        let oi = options
            .iter()
            .position(|o| o.to_ascii_lowercase().contains(&needle))?;
        if mark_used {
            if let Some(flag) = self.used_choices.get_mut(pi) {
                *flag = true;
            }
        }
        Some((oi, Some(want.to_owned())))
    }

    fn cmd_stat(&mut self, base: bool) -> Result<(), SimStop> {
        let id = self.pop_int()?;
        let val = usize::try_from(id)
            .ok()
            .and_then(|i| {
                if base {
                    self.state.stats_base.get(i)
                } else {
                    self.state.stats_cur.get(i)
                }
            })
            .copied()
            .unwrap_or(1);
        self.push_origin(
            val,
            Origin::Stat {
                id: id.clamp(0, 20) as u8,
                base,
            },
        );
        Ok(())
    }

    fn cmd_stat_random(&mut self) -> Result<(), SimStop> {
        let [stat_id, low, high] = self.pop_ints::<3>()?;
        self.trace.rng_rolls.push(RngRoll {
            site: self.at,
            kind: "stat_random",
            param: stat_id,
            bounds: (low, high),
        });
        self.push_int(i32::from(self.ctx.stat_random_succeeds));
        Ok(())
    }

    fn cmd_move(&mut self, kind: &'static str) -> Result<(), SimStop> {
        let raw = self.pop_int()?;
        let from = self.state.player_pos;
        let to = Coord(raw);
        self.state.player_pos = to;
        self.trace.moves.push((from, to, kind));
        Ok(())
    }

    fn cmd_exactmove(&mut self) -> Result<(), SimStop> {
        let [_start, end, _c1, _c2, _dir] = self.pop_ints::<5>()?;
        let from = self.state.player_pos;
        let end_c = Coord(end);
        let to = Coord::new(end_c.x(), from.level(), end_c.z());
        self.state.player_pos = to;
        self.trace.moves.push((from, to, "p_exactmove"));
        Ok(())
    }

    fn cmd_settimer(&mut self) -> Result<(), SimStop> {
        let types = self.pop_str()?;
        for ch in types.chars().rev() {
            if ch == 's' {
                self.pop_str()?;
            } else {
                for _ in 0..ch.len_utf16() {
                    self.pop_int()?;
                }
            }
        }
        let [id, interval] = self.pop_ints::<2>()?;
        self.state.timers.insert(id, interval);
        Ok(())
    }

    fn cmd_queue_vararg(&mut self, long: bool) -> Result<(), SimStop> {
        let types = self.pop_str()?;
        let mut int_args = Vec::new();
        let mut str_args = Vec::new();
        for ch in types.chars().rev() {
            if ch == 's' {
                str_args.push(self.pop_str()?);
            } else {
                for _ in 0..ch.len_utf16() {
                    int_args.push(self.pop_int()?);
                }
            }
        }
        int_args.reverse();
        str_args.reverse();
        let script = if long {
            let [sid, _delay, _logout] = self.pop_ints::<3>()?;
            sid
        } else {
            let [sid, _delay] = self.pop_ints::<2>()?;
            sid
        };
        if script >= 0 {
            self.state
                .queued
                .push_back((ScriptId(script as u32), int_args, str_args));
        }
        Ok(())
    }
}
