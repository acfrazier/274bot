//! Entrance evaluation during a forced walk: the value, condition and call
//! readers an entrance handler script performs while the motion interpreter
//! runs, plus the bounded alternative inputs they read.
use super::edges::is_open_proc;
use super::stages::quest_gate;
use super::stages::stage_partition;
use super::stages::StagePartition;
use super::*;

#[derive(Clone, Copy)]
pub(in super::super) struct Inputs<'a> {
    pub(super) facts: &'a Facts,
    pub(super) positions: &'a HashMap<i32, Vec<Placement>>,
    pub(super) absent: &'a [i32],
    pub(super) npc_queries: &'a [Expr],
    pub(super) npc_mask: usize,
    pub(super) scenery_queries: &'a [Expr],
    pub(super) scenery_mask: usize,
    pub(super) complete: bool,
    pub(super) stage_ranges: Option<&'a [StagePartition]>,
    pub(super) above_queries: &'a [String],
    pub(super) above_mask: usize,
}

impl<'a> Motion<'a> {
    pub(in super::super) fn entrance_value(
        &mut self,
        expr: &Expr,
        env: &Env,
    ) -> Option<Option<Val>> {
        let input = self.entrance?;
        let (name, args) = match expr {
            Expr::Word(name) if name.starts_with('~') => (name.as_str(), &[][..]),
            Expr::Call(name, args) => (name.as_str(), args.as_slice()),
            _ => return None,
        };
        match name {
            // PlayerOps.P_FINDUID keeps protected access to the current
            // active player for its own uid (PlayerOps.ts:82-85).
            "p_finduid" => {
                Some(matches!(args, [Expr::Word(uid)] if uid == "uid").then_some(Val::Bool(true)))
            }
            "inv_getobj" => Some(self.inv_getobj_value(args, env)),
            "oc_category" => Some(self.oc_category_value(args, env)),
            "npc_find" => Some(
                input
                    .npc_queries
                    .iter()
                    .position(|query| query == expr)
                    .map(|index| Val::Bool(input.npc_mask & (1usize << index) != 0)),
            ),
            "loc_find" => Some(self.loc_find_value(input, expr, args, env)),
            name if name.starts_with('~')
                && !matches!(name, "~check_axis" | "~check_axis_locactive") =>
            {
                Some(self.entrance_tilde_value(name, args, env))
            }
            _ => None,
        }
    }

    fn inv_getobj_value(&mut self, args: &[Expr], env: &Env) -> Option<Val> {
        let [Expr::Word(inv), slot] = args else {
            return None;
        };
        if inv != "worn" {
            return None;
        }
        let Val::Int(slot) = self.value(slot, env)? else {
            return None;
        };
        Some(Val::WornSlot(slot))
    }

    fn oc_category_value(&mut self, args: &[Expr], env: &Env) -> Option<Val> {
        let [obj] = args else {
            return None;
        };
        let Val::WornSlot(slot) = self.value(obj, env)? else {
            return None;
        };
        Some(Val::WornCategory(slot))
    }

    fn loc_find_value(
        &mut self,
        input: Inputs<'a>,
        expr: &Expr,
        args: &[Expr],
        env: &Env,
    ) -> Option<Val> {
        if self.obstacle == Some(obstacles::Class::Wall) {
            let index = input
                .scenery_queries
                .iter()
                .position(|query| query == expr)?;
            if input.scenery_mask & (1usize << index) == 0 {
                return Some(Val::Bool(false));
            }
        }
        let [coord, Expr::Word(name)] = args else {
            return None;
        };
        let Val::Coord(coord) = self.value(coord, env)? else {
            return None;
        };
        let id = *self.base.src.ids.get(name)?;
        let mut matches = input
            .positions
            .get(&id)
            .into_iter()
            .flatten()
            .filter(|placement| placement_at(placement, &coord));
        let Some(placement) = matches.next() else {
            return Some(Val::Bool(false));
        };
        if matches.next().is_some() {
            return None;
        }
        self.base.at = coord;
        self.base.angle = placement.angle;
        self.loc_id = id;
        self.shape = placement.shape;
        self.loc_modified = false;
        self.facts = input.facts.locs.get(&id)?.as_ref()?;
        Some(Val::Bool(true))
    }

    fn entrance_proc_value(&mut self, name: &str, args: &[Expr], env: &Env) -> Option<Val> {
        let block = proc_block(self.base.src, &name[1..])?;
        if !self.base.src.proc_non_moving(&name[1..]) {
            return None;
        }
        let saved = self.returned.take();
        let value_query = std::mem::replace(&mut self.value_query, true);
        let end = self.invoke(block, args, env);
        self.value_query = value_query;
        let value = self.returned.take();
        self.returned = saved;
        (end != End::Refused).then_some(value).flatten()
    }

    fn entrance_tilde_value(&mut self, name: &str, args: &[Expr], env: &Env) -> Option<Val> {
        if self.obstacle == Some(obstacles::Class::Cart) {
            if let Some(value) = self.choice_proc_call(name, args, env) {
                return Some(value);
            }
        }
        self.entrance_proc_value(name, args, env)
    }

    pub(in super::super) fn entrance_compare(
        &mut self,
        op: CmpOp,
        lhs: &Expr,
        rhs: &Expr,
        env: &Env,
    ) -> Option<Cond> {
        let input = self.entrance?;
        if let Expr::Word(varp) = lhs {
            if let Some(quest_varp) = varp.strip_prefix('%') {
                if self.base.src.quest_complete.contains_key(quest_varp) {
                    return self.quest_compare(input, op, varp, quest_varp, rhs, env);
                }
            }
        }
        if let Expr::Call(name, args) = lhs {
            if name == "inv_total" {
                return self.inv_total_compare(input, op, args, rhs, env);
            }
        }
        let left = self.value(lhs, env)?;
        let right = self.value(rhs, env)?;
        match (left, right) {
            (Val::WornCategory(slot), Val::Name(category))
                if matches!(op, CmpOp::Eq | CmpOp::Ne) =>
            {
                let mut forbidden: Vec<_> = self
                    .base
                    .src
                    .worn_slots
                    .iter()
                    .filter_map(|(&id, &worn_slot)| {
                        if worn_slot != slot {
                            return None;
                        }
                        category_excluded(input.facts.categories.get(&id), op, &category)
                            .then_some(id)
                    })
                    .collect();
                forbidden.sort_unstable();
                Some(Cond {
                    value: Some(false),
                    needs: Needs {
                        forbidden_worn: forbidden,
                        ..Needs::default()
                    },
                })
            }
            (Val::WornSlot(_), Val::Name(name)) if name == "null" => Some(Cond::unknown()),
            _ => None,
        }
    }

    fn quest_compare(
        &mut self,
        input: Inputs<'_>,
        op: CmpOp,
        varp: &str,
        quest_varp: &str,
        rhs: &Expr,
        env: &Env,
    ) -> Option<Cond> {
        let Some((quest, complete)) = self.base.src.quest_complete.get(quest_varp) else {
            return Some(Cond::unknown());
        };
        if self.base.src.quest_signals.get(quest_varp) != Some(quest) {
            return Some(Cond::unknown());
        }
        let Some(Val::Int(threshold)) = self.value(rhs, env) else {
            return Some(Cond::unknown());
        };
        let quest_stage = self.base.src.quest_stage.get(quest_varp).copied();
        let colour_authoritative = quest_stage.is_some_and(|facts| facts.colour_authoritative);
        let stage_domain =
            quest_stage.and_then(|facts| authoritative_stage_domain(facts, *complete));
        let selected_stage = input
            .stage_ranges
            .and_then(|ranges| stage_partition(ranges, varp));
        let above = input
            .above_queries
            .iter()
            .position(|name| name == varp)
            .is_some_and(|index| input.above_mask & (1usize << index) != 0);
        let ctx = QuestContext {
            selected_stage,
            stage_domain,
            complete_input: input.complete,
            above,
            complete: *complete,
        };
        let Some((min, max)) = quest_stage_window(ctx)?.filter(|(min, max)| min <= max) else {
            return Some(Cond::unknown());
        };
        let value = comparison_value(op, min, max, threshold);
        Some(
            match quest_needs(QuestWindowArgs {
                op,
                value,
                threshold,
                quest,
                quest_varp,
                stage_domain,
                selected_stage,
                min,
                max,
                colour_authoritative,
                complete: *complete,
            }) {
                Some(needs) => Cond { value, needs },
                None => Cond::unknown(),
            },
        )
    }

    fn inv_total_compare(
        &mut self,
        input: Inputs<'_>,
        op: CmpOp,
        args: &[Expr],
        rhs: &Expr,
        env: &Env,
    ) -> Option<Cond> {
        let [Expr::Word(inv), Expr::Word(obj)] = args else {
            return Some(Cond::unknown());
        };
        let Some(&id) = self.base.src.objs.get(obj) else {
            return Some(Cond::unknown());
        };
        if !input.absent.contains(&id) {
            return None;
        }
        let Some(Val::Int(value)) = self.value(rhs, env) else {
            return Some(Cond::unknown());
        };
        let value = match op {
            CmpOp::Eq => value == 0,
            CmpOp::Ne => value != 0,
            CmpOp::Lt => 0 < value,
            CmpOp::Le => 0 <= value,
            CmpOp::Gt => 0 > value,
            CmpOp::Ge => 0 >= value,
        };
        let mut needs = Needs::default();
        match inv.as_str() {
            "inv" => needs.forbidden_held.push(id),
            "worn" => needs.forbidden_worn.push(id),
            _ => return Some(Cond::unknown()),
        }
        Some(Cond {
            value: Some(value),
            needs,
        })
    }

    pub(in super::super) fn entrance_call(
        &mut self,
        name: &str,
        args: &[Expr],
        env: &Env,
    ) -> Option<End> {
        if name == "npc_facesquare" {
            // NpcOps.ts:103-106 changes only the selected NPC's facing tile.
            return Some(
                if matches!(args, [coord] if matches!(self.value(coord, env), Some(Val::Coord(_))))
                {
                    End::Continue
                } else {
                    End::Refused
                },
            );
        }
        let proc = name.strip_prefix('~');
        if self.timer.is_some() && timer_sensitive_call(name, proc) {
            return Some(End::Refused);
        }
        if let Some(proc) = proc.filter(|name| is_open_proc(name)) {
            return Some(self.open_door_call(proc, args, env));
        }
        if name == "settimer" {
            return Some(self.settimer_call(args));
        }
        None
    }

    fn open_door_call(&mut self, proc: &str, args: &[Expr], env: &Env) -> End {
        self.base.stand = Some(self.here);
        let Flow::Crossed(Arrival::Door(_), _) = self.base.open(proc, args, env) else {
            return End::Refused;
        };
        let Some(dir) = door_dir(self.base.angle) else {
            return End::Refused;
        };
        let (dx, dz) = dir_delta(dir);
        let to = if self.here == self.base.at {
            WorldTile {
                x: self.base.at.x + dx,
                z: self.base.at.z + dz,
                level: self.base.at.level,
            }
        } else {
            self.base.at
        };
        if self.relocate(to).is_some() {
            self.moved = true;
            End::Continue
        } else {
            End::Refused
        }
    }

    fn settimer_call(&mut self, args: &[Expr]) -> End {
        let [Expr::Word(timer), delay] = args else {
            return End::Refused;
        };
        if !valid_timer_delay(delay) {
            return End::Refused;
        }
        if let Some(active) = self.timer {
            return if active == timer {
                End::Continue
            } else {
                End::Refused
            };
        }
        let Some((timer, _)) = self.base.src.timers.get_key_value(timer) else {
            return End::Refused;
        };
        let Lookup::Found(block) = Sources::one(&self.base.src.timers, timer) else {
            return End::Refused;
        };
        self.timer = Some(timer);
        let end = self.run(&block.body, &mut Env::new());
        self.timer = None;
        if end == End::Refused {
            end
        } else {
            End::Continue
        }
    }
}

fn placement_at(placement: &Placement, coord: &WorldTile) -> bool {
    placement.x == coord.x && placement.z == coord.z && placement.level == coord.level
}

fn quest_stage_window(ctx: QuestContext<'_>) -> Option<Option<(i32, i32)>> {
    if let Some(stage) = ctx.selected_stage {
        let (Some(min), Some(max)) = (stage.values.min, stage.values.max) else {
            return Some(None);
        };
        return Some(Some((min, max)));
    }
    match ctx.stage_domain {
        Some((domain_min, domain_max)) => {
            if !ctx.complete_input {
                return Some(Some((domain_min, ctx.complete.checked_sub(1)?)));
            }
            if ctx.above {
                return Some(Some((ctx.complete.checked_add(1)?, domain_max)));
            }
            Some(Some((ctx.complete, ctx.complete)))
        }
        None => window_without_domain(ctx).map(Some),
    }
}

fn quest_needs(ctx: QuestWindowArgs<'_>) -> Option<Needs> {
    let (domain_max, values) = if let Some((_, domain_max)) = ctx.stage_domain {
        let values = if let Some(stage) = ctx.selected_stage {
            stage.values
        } else {
            let branch_value = ctx.value?;
            let Some((domain_min, domain_max)) = ctx.stage_domain else {
                unreachable!("matched authoritative stage domain");
            };
            comparison_window(ctx.op, branch_value, ctx.threshold, domain_min, domain_max)?
        };
        (domain_max, values)
    } else {
        let branch_value = ctx.value?;
        let values = comparison_window(ctx.op, branch_value, ctx.threshold, i32::MIN, i32::MAX)
            .or_else(|| comparison_window(ctx.op, branch_value, ctx.threshold, ctx.min, ctx.max))?;
        (ctx.complete, values)
    };
    if ctx.stage_domain.is_some() {
        return Some(Needs {
            quests: vec![quest_gate(
                ctx.quest,
                ctx.quest_varp,
                values,
                ctx.complete,
                domain_max,
                ctx.colour_authoritative,
            )],
            ..Needs::default()
        });
    }
    let window = api_read::selected::StageWindow {
        quest: ctx.quest.clone(),
        signal: api_read::selected::FactKey::new(ctx.quest_varp),
        values,
    };
    Some(Needs {
        quests: vec![api_read::selected::QuestGate::Window(window)],
        ..Needs::default()
    })
}

fn timer_sensitive_call(name: &str, proc: Option<&str>) -> bool {
    matches!(
        name,
        "p_teleport"
            | "p_telejump"
            | "p_exactmove"
            | "~forcemove"
            | "~agility_exactmove"
            | "~agility_force_move"
    ) || proc.is_some_and(is_open_proc)
}

fn valid_timer_delay(delay: &Expr) -> bool {
    match delay {
        Expr::Num(delay) => *delay > 0,
        Expr::Call(name, args) if name == "~random_range" => {
            matches!(args.as_slice(), [Expr::Num(min), Expr::Num(max)] if *min > 0 && min <= max)
        }
        _ => false,
    }
}

fn category_excluded(actual: Option<&Option<String>>, op: CmpOp, category: &str) -> bool {
    match actual {
        Some(Some(actual)) => (actual.as_str() == category) == (op == CmpOp::Eq),
        Some(None) => true,
        None => op == CmpOp::Ne,
    }
}

struct QuestContext<'a> {
    selected_stage: Option<&'a StagePartition>,
    stage_domain: Option<(i32, i32)>,
    complete_input: bool,
    above: bool,
    complete: i32,
}

struct QuestWindowArgs<'a> {
    op: CmpOp,
    value: Option<bool>,
    threshold: i32,
    quest: &'a api_read::selected::FactKey,
    quest_varp: &'a str,
    stage_domain: Option<(i32, i32)>,
    selected_stage: Option<&'a StagePartition>,
    min: i32,
    max: i32,
    colour_authoritative: bool,
    complete: i32,
}

fn window_without_domain(ctx: QuestContext<'_>) -> Option<(i32, i32)> {
    if !ctx.complete_input {
        return Some((i32::MIN, ctx.complete.checked_sub(1)?));
    }
    if ctx.above {
        return Some((ctx.complete.checked_add(1)?, i32::MAX));
    }
    Some((ctx.complete, ctx.complete))
}
