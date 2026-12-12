//! Bounded static reads of handler content: the item, NPC, scenery and
//! quest-stage reads a handler performs, and the progress-write predicate
//! that keeps a completion stage provable.
use super::stages::stage_scalar;
use super::*;

#[derive(Default)]
pub(super) struct Reads {
    pub(super) items: Vec<i32>,
    pub(super) npc: Vec<Expr>,
    pub(super) scenery: Vec<Expr>,
    pub(super) quests: HashSet<String>,
    pub(super) stage_thresholds: HashMap<String, HashSet<i32>>,
    pub(super) stage_partitionable: bool,
    pub(super) skip_rolls: bool,
    pub(super) skip_dialogue_guards: bool,
    pub(super) seen: HashSet<String>,
    pub(super) valid: bool,
}

impl Reads {
    fn expression(&mut self, expr: &Expr, src: &Sources) {
        match expr {
            Expr::Word(name) if name.starts_with('%') => {
                if src.quest_complete.contains_key(&name[1..])
                    || src.quest_signals.contains_key(&name[1..])
                {
                    self.quests.insert(name.clone());
                    self.stage_partitionable = false;
                }
            }
            Expr::Word(name) if name.starts_with('~') => self.procedure(&name[1..], src),
            Expr::Call(name, args) => self.call_read(name, args, expr, src),
            Expr::Cmp(_, a, b) => self.cmp_read(a, b, src),
            Expr::And(a, b) | Expr::Or(a, b) | Expr::Arithmetic(_, a, b) => {
                self.expression(a, src);
                self.expression(b, src);
            }
            _ => {}
        }
    }

    fn call_read(&mut self, name: &str, args: &[Expr], expr: &Expr, src: &Sources) {
        if name == "inv_total" {
            self.inv_total(args, src);
        }
        if name == "npc_find" && !self.npc.contains(expr) {
            self.npc.push(expr.clone());
        }
        if name == "loc_find" && !self.scenery.contains(expr) {
            self.scenery.push(expr.clone());
        }
        if let Some(name) = name.strip_prefix('~') {
            self.procedure(name, src);
        }
        for arg in args {
            self.expression(arg, src);
        }
    }

    fn cmp_read(&mut self, a: &Expr, b: &Expr, src: &Sources) {
        let stage_varp = match a {
            Expr::Word(varp)
                if varp.starts_with('%') && src.quest_complete.contains_key(&varp[1..]) =>
            {
                Some(varp.clone())
            }
            _ => None,
        };
        if let Some(varp) = stage_varp {
            self.quests.insert(varp.clone());
            if let Some(threshold) = stage_scalar(b, src) {
                self.valid &= !self.threshold_overflow(&varp, threshold);
            } else {
                self.stage_partitionable = false;
            }
            self.expression(b, src);
        } else {
            self.expression(a, src);
            self.expression(b, src);
        }
    }

    fn inv_total(&mut self, args: &[Expr], src: &Sources) {
        let [Expr::Word(inv), Expr::Word(obj)] = args else {
            return;
        };
        if !matches!(inv.as_str(), "inv" | "worn") {
            return;
        }
        if let Some(&id) = src.objs.get(obj) {
            self.items.push(id);
        }
    }

    fn threshold_overflow(&mut self, varp: &str, threshold: i32) -> bool {
        let thresholds = self.stage_thresholds.entry(varp.to_string()).or_default();
        if thresholds.contains(&threshold) {
            return false;
        }
        if thresholds.len() >= MAX_ALTERNATIVES / 2 {
            return true;
        }
        thresholds.insert(threshold);
        false
    }

    fn procedure(&mut self, name: &str, src: &Sources) {
        if !self.seen.insert(format!("~{name}")) {
            return;
        }
        if self.seen.len() > MAX_READ_BLOCKS {
            self.valid = false;
            return;
        }
        if let Some(block) = proc_block(src, name) {
            self.body(&block.body, src);
        }
    }

    pub(super) fn body(&mut self, body: &[Stmt], src: &Sources) {
        for stmt in body {
            self.stmt_reads(stmt, src);
        }
    }

    fn stmt_reads(&mut self, stmt: &Stmt, src: &Sources) {
        match stmt {
            Stmt::If(..)
                if self.skip_rolls
                    && (obstacles::failure(stmt) || obstacles::chance_failure(stmt)) => {}
            Stmt::If(..) if self.skip_dialogue_guards && obstacles::dialogue_guard(stmt) => {}
            Stmt::If(arms, other) => self.if_reads(arms, other, src),
            Stmt::Block(body) => self.body(body, src),
            Stmt::While(test, body) => {
                self.expression(test, src);
                self.body(body, src);
            }
            Stmt::Switch(test, arms) => {
                self.expression(test, src);
                for (keys, body) in arms {
                    for key in keys {
                        self.expression(key, src);
                    }
                    self.body(body, src);
                }
            }
            Stmt::Def(_, Some(value)) | Stmt::Assign(_, value) | Stmt::ReturnValue(value) => {
                self.expression(value, src)
            }
            Stmt::Jump(name, args) => {
                for arg in args {
                    self.expression(arg, src);
                }
                self.jump(name, src);
            }
            Stmt::Call(name, args) => self.call_stmt_reads(name, args, src),
            _ => {}
        }
    }

    fn if_reads(&mut self, arms: &[(Expr, Vec<Stmt>)], other: &Option<Vec<Stmt>>, src: &Sources) {
        for (test, body) in arms {
            self.expression(test, src);
            self.body(body, src);
        }
        if let Some(body) = other {
            self.body(body, src);
        }
    }

    fn call_stmt_reads(&mut self, name: &str, args: &[Expr], src: &Sources) {
        if let Some(name) = name.strip_prefix('~') {
            self.procedure(name, src);
        }
        for arg in args {
            self.expression(arg, src);
        }
        if name == "settimer" {
            self.timer(args, src);
        }
    }

    fn jump(&mut self, name: &str, src: &Sources) {
        if !self.seen.insert(format!("@{name}")) {
            return;
        }
        if self.seen.len() > MAX_READ_BLOCKS {
            self.valid = false;
            return;
        }
        if let Lookup::Found(block) = Sources::one(&src.labels, name) {
            self.body(&block.body, src);
        }
    }

    fn timer(&mut self, args: &[Expr], src: &Sources) {
        let Some(Expr::Word(timer)) = args.first() else {
            return;
        };
        if !self.seen.insert(format!("timer:{timer}")) {
            return;
        }
        if let Lookup::Found(block) = Sources::one(&src.timers, timer) {
            self.body(&block.body, src);
        }
    }
}

/// A progress-only write below completion preserves every supported quest
/// predicate. Other stage predicates are deliberately not interpreted here.
pub(in super::super) fn preserves_completion(stmt: &Stmt, src: &Sources) -> bool {
    let Stmt::If(arms, None) = stmt else {
        return false;
    };
    let [(Expr::Cmp(CmpOp::Eq, test, before), body)] = arms.as_slice() else {
        return false;
    };
    let Expr::Word(varp) = test.as_ref() else {
        return false;
    };
    let Some((_, complete)) = varp
        .strip_prefix('%')
        .and_then(|name| src.quest_complete.get(name))
    else {
        return false;
    };
    if !stage_scalar(before, src).is_some_and(|before| before < *complete) {
        return false;
    }
    !body.is_empty()
        && body
            .iter()
            .all(|stmt| progress_assign(stmt, varp, *complete, src))
}

fn progress_assign(stmt: &Stmt, varp: &str, complete: i32, src: &Sources) -> bool {
    matches!(stmt, Stmt::Assign(names, value)
        if names.as_slice() == [varp] && stage_scalar(value, src).is_some_and(|after| after < complete))
}

/// An idempotent one-way non-quest flag write (`if (%flag = ^false) %flag = ^true;`),
/// which changes no movement outcome and is not a quest-stage transition.
pub(in super::super) fn is_idempotent_flag_write(stmt: &Stmt, src: &Sources) -> bool {
    let Stmt::If(arms, None) = stmt else {
        return false;
    };
    let [(Expr::Cmp(CmpOp::Eq, test, expected), body)] = arms.as_slice() else {
        return false;
    };
    let Expr::Word(varp) = test.as_ref() else {
        return false;
    };
    let Some(name) = varp.strip_prefix('%') else {
        return false;
    };
    if src.quest_complete.contains_key(name) || src.quest_signals.contains_key(name) {
        return false;
    }
    stage_scalar(expected, src) == Some(0)
        && matches!(
            body.as_slice(),
            [Stmt::Assign(names, value)]
                if names.as_slice() == [varp.as_str()] && stage_scalar(value, src) == Some(1)
        )
}
