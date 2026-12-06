//! The reviewed movement and interaction primitives a forced handler may
//! call: walk, exact move, teleport, delay, dialogue close and proc calls.
use super::motion::Motion;
use super::movement::proc_block;
use super::*;

struct CloseGate {
    entry_modal_closed: bool,
    dialogue_close_allowed: bool,
}

impl Motion<'_> {
    pub(super) fn call(&mut self, name: &str, args: &[Expr], env: &Env) -> End {
        let entry_modal_closed = std::mem::replace(&mut self.entry_modal_closed, false);
        let dialogue_close_allowed = std::mem::replace(&mut self.dialogue_close_allowed, false);
        if name == "if_close" {
            // OpLoc closes modals before starting the handler. A later close is
            // admitted only immediately after structurally proven dialogue
            // whose opened interfaces have no IF_CLOSE script.
            return self.close_call(
                CloseGate {
                    entry_modal_closed,
                    dialogue_close_allowed,
                },
                args,
            );
        }
        if let Some(end) = self.call_gate(name, args, env) {
            return end;
        }
        End::Refused
    }

    fn call_gate(&mut self, name: &str, args: &[Expr], env: &Env) -> Option<End> {
        if let Some(end) = self.dialogue_call(name, args, env) {
            return Some(end);
        }
        if self.entrance.is_some() {
            if let Some(end) = self.entrance_call(name, args, env) {
                return Some(end);
            }
        }
        if let Some(end) = self.obstacle_call(name, args, env) {
            return Some(end);
        }
        if let Some(end) = self.movement_call(name, args, env) {
            return Some(end);
        }
        if name.starts_with('~') {
            return Some(self.proc_call(name, args, env));
        }
        None
    }

    fn close_call(&self, gate: CloseGate, args: &[Expr]) -> End {
        if self.entrance.is_some()
            && (gate.entry_modal_closed && self.ticks == 1 || gate.dialogue_close_allowed)
            && !self.value_query
            && self.timer.is_none()
            && args.is_empty()
        {
            End::Continue
        } else {
            End::Refused
        }
    }

    fn dialogue_call(&mut self, name: &str, args: &[Expr], env: &Env) -> Option<End> {
        let proc_name = name.strip_prefix('~')?;
        if !(self.entrance.is_some() && self.dialogue_procs.contains(proc_name)) {
            return None;
        }
        let Some(block) = proc_block(self.base.src, proc_name) else {
            return Some(End::Refused);
        };
        if block.params.len() != args.len() || args.iter().any(|arg| self.value(arg, env).is_none())
        {
            return Some(End::Refused);
        }
        self.dialogue_close_pending = true;
        Some(End::Continue)
    }

    fn movement_call(&mut self, name: &str, args: &[Expr], env: &Env) -> Option<End> {
        let result = match name {
            "~forcemove" | "~agility_exactmove" | "~agility_force_move" => {
                self.proof_gated_move(name, args, env)
            }
            // The reviewed gate follows `playerwalk` with a same-target
            // teleport if the walk did not settle at its destination.
            "~playerwalk"
                if self.proofs.contains("playerwalk")
                    && self.obstacle == Some(obstacles::Class::Gate) =>
            {
                self.coord_move(args, env)
            }
            "p_exactmove" => self.exact_move_plain(args, env),
            "p_teleport" | "p_telejump" => self.teleport(args, env),
            "p_delay" => self.delay(args, env),
            "p_arrivedelay" if args.is_empty() => self.price(1),
            // Temporary loc replacements are part of the interaction, not an
            // open-door settle token or permission to walk through scenery.
            "loc_change" => self.loc_change(args, env),
            _ => return None,
        };
        Some(if result.is_some() {
            End::Continue
        } else {
            End::Refused
        })
    }

    fn proof_gated_move(&mut self, name: &str, args: &[Expr], env: &Env) -> Option<()> {
        let proof = match name {
            "~forcemove" => "forcemove",
            "~agility_exactmove" => "agility_exactmove",
            "~agility_force_move" => "agility_force_move",
            _ => return None,
        };
        if !self.proofs.contains(proof) {
            return None;
        }
        match name {
            "~forcemove" => self.coord_move(args, env),
            "~agility_force_move" => self.xp_anim_move(args, env),
            _ => self.exact_move_delayed(args, env),
        }
    }

    fn proc_call(&mut self, name: &str, args: &[Expr], env: &Env) -> End {
        let Some(block) = proc_block(self.base.src, &name[1..]) else {
            return End::Refused;
        };
        match self.invoke(block, args, env) {
            End::Refused => End::Refused,
            _ => End::Continue,
        }
    }

    fn coord_move(&mut self, args: &[Expr], env: &Env) -> Option<()> {
        let [dest] = args else {
            return None;
        };
        self.value(dest, env).and_then(|value| match value {
            Val::Coord(to) => self.price_and_relocate_chebyshev(to),
            _ => None,
        })
    }

    fn xp_anim_move(&mut self, args: &[Expr], env: &Env) -> Option<()> {
        let [xp, animation, dest] = args else {
            return None;
        };
        if !matches!(self.value(xp, env), Some(Val::Int(n)) if n >= 0)
            || self.value(animation, env).is_none()
        {
            return None;
        }
        self.value(dest, env).and_then(|value| match value {
            Val::Coord(to) => self.price_and_relocate_chebyshev(to),
            _ => None,
        })
    }

    fn exact_move_delayed(&mut self, args: &[Expr], env: &Env) -> Option<()> {
        let [animation, animation_delay, delay, start, end, cycle0, cycle1, direction, merge] =
            args
        else {
            return None;
        };
        if self.value(animation, env).is_none()
            || !matches!(self.value(animation_delay, env), Some(Val::Int(n)) if n >= 0)
        {
            return None;
        }
        let values = (
            self.value(delay, env),
            self.value(start, env),
            self.value(end, env),
            self.value(cycle0, env),
            self.value(cycle1, env),
            self.value(direction, env),
            self.value(merge, env),
        );
        match values {
            (
                Some(Val::Int(delay)),
                Some(Val::Coord(start)),
                Some(Val::Coord(end)),
                Some(Val::Int(cycle0)),
                Some(Val::Int(cycle1)),
                Some(Val::Int(direction)),
                Some(Val::Bool(_)),
            ) if start == self.here
                && end.level == self.here.level
                && delay >= 0
                && cycle0 >= 0
                && cycle1 >= cycle0
                && (0..=3).contains(&direction) =>
            {
                delay
                    .checked_add(1)
                    .and_then(|delay| self.price(delay))
                    .and_then(|()| self.relocate(end))
                    .map(|()| self.moved = true)
            }
            _ => None,
        }
    }

    fn exact_move_plain(&mut self, args: &[Expr], env: &Env) -> Option<()> {
        let [start, end, cycle0, cycle1, direction] = args else {
            return None;
        };
        let values = (
            self.value(start, env),
            self.value(end, env),
            self.value(cycle0, env),
            self.value(cycle1, env),
            self.value(direction, env),
        );
        match values {
            (
                Some(Val::Coord(start)),
                Some(Val::Coord(end)),
                Some(Val::Int(cycle0)),
                Some(Val::Int(cycle1)),
                Some(Val::Int(direction)),
            ) if start == self.here
                && end.level == self.here.level
                && cycle0 >= 0
                && cycle1 >= cycle0
                && (0..=3).contains(&direction) =>
            {
                self.relocate(end).map(|()| self.moved = true)
            }
            _ => None,
        }
    }

    fn teleport(&mut self, args: &[Expr], env: &Env) -> Option<()> {
        let [dest] = args else {
            return None;
        };
        self.value(dest, env).and_then(|value| match value {
            Val::Coord(to) => self.relocate_moved(to),
            _ => None,
        })
    }

    fn relocate_moved(&mut self, to: WorldTile) -> Option<()> {
        self.relocate(to).map(|()| self.moved = true)
    }

    fn delay(&mut self, args: &[Expr], env: &Env) -> Option<()> {
        let [delay] = args else {
            return None;
        };
        self.value(delay, env).and_then(|value| match value {
            Val::Int(delay) if delay >= 0 => self.price_delay(delay),
            _ => None,
        })
    }

    fn price_delay(&mut self, delay: i32) -> Option<()> {
        delay.checked_add(1).and_then(|n| self.price(n))
    }

    fn loc_change(&mut self, args: &[Expr], env: &Env) -> Option<()> {
        let [loc, duration] = args else {
            return None;
        };
        match (self.value(loc, env), self.value(duration, env)) {
            (Some(Val::Name(loc)), Some(Val::Int(n)))
                if n >= 0 && self.base.src.ids.contains_key(&loc) =>
            {
                self.loc_modified = true;
                Some(())
            }
            _ => None,
        }
    }
}
