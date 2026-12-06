//! Content tool selectors: the recognised skill/level/worn-or-carried
//! sequence a forced-move handler may gate on.
use super::*;

#[derive(Clone, Copy)]
pub struct Tool {
    pub(super) obj: i32,
    pub(super) skill: i32,
    pub(super) level: i32,
    pub(super) worn: bool,
}

/// Recognise a whole content tool selector, not its name: skill/slot locals,
/// a sequence of level AND (worn OR carried) returns, then return(null).
/// A selected object's identity remains opaque during motion evaluation:
/// owning a lower-priority tool does not prove which tool the script chooses.
pub(super) fn tool_selector(block: &Block, src: &Sources, facts: &Facts) -> Option<Vec<Tool>> {
    let (level_var, worn_var, skill, slot, branches) = selector_header(block, src)?;
    let vars = SelectorVars {
        level_var,
        worn_var,
        skill,
        slot,
    };
    let mut tools = Vec::new();
    let mut seen = HashSet::new();
    for stmt in branches {
        let branch = selector_branch(stmt, &vars, src, facts, &mut seen)?;
        match branch {
            SelectorBranch::Opaque => return None,
            SelectorBranch::Absent => continue,
            SelectorBranch::Tools(mut branch_tools) => tools.append(&mut branch_tools),
        }
    }
    (!tools.is_empty()).then_some(tools)
}

fn selector_header<'a>(
    block: &'a Block,
    src: &Sources,
) -> Option<(&'a str, &'a str, i32, i32, &'a [Stmt])> {
    let [Stmt::Def(level_var, Some(Expr::Call(stat, skill))), Stmt::Def(worn_var, Some(Expr::Call(getobj, slot))), rest @ ..] =
        block.body.as_slice()
    else {
        return None;
    };
    if !block.params.is_empty() || stat != "stat" || getobj != "inv_getobj" {
        return None;
    }
    let skill = stat_id(skill)?;
    let [Expr::Word(inv), Expr::Word(slot)] = slot.as_slice() else {
        return None;
    };
    if inv != "worn" {
        return None;
    }
    let slot = *src.constants.get(slot.strip_prefix('^')?)?;
    let (last, branches) = rest.split_last()?;
    if !matches!(last, Stmt::ReturnValue(Expr::Word(name)) if name == "null") || branches.is_empty()
    {
        return None;
    }
    Some((level_var, worn_var, skill, slot, branches))
}

struct SelectorVars<'a> {
    level_var: &'a str,
    worn_var: &'a str,
    skill: i32,
    slot: i32,
}

enum SelectorBranch {
    Opaque,
    Absent,
    Tools(Vec<Tool>),
}

fn selector_branch(
    stmt: &Stmt,
    vars: &SelectorVars<'_>,
    src: &Sources,
    facts: &Facts,
    seen: &mut HashSet<i32>,
) -> Option<SelectorBranch> {
    let Some(shape) = branch_shape(stmt, vars.level_var, vars.worn_var) else {
        return Some(SelectorBranch::Opaque);
    };
    let id = *src.objs.get(shape.obj)?;
    if !seen.insert(id) {
        return Some(SelectorBranch::Opaque);
    }
    let Some(Some(Val::Int(level))) = facts.objects.get(&(id, shape.level_param.to_owned())) else {
        return Some(SelectorBranch::Absent);
    };
    if !(0..=99).contains(level) {
        return Some(SelectorBranch::Absent);
    }
    Some(SelectorBranch::Tools(branch_tools(
        id, vars.skill, vars.slot, *level, src,
    )))
}

struct BranchShape<'a> {
    obj: &'a str,
    level_param: &'a str,
}

fn branch_shape<'a>(stmt: &'a Stmt, level_var: &str, worn_var: &str) -> Option<BranchShape<'a>> {
    let (level_test, possession, body) = if_shape(stmt)?;
    let parts = cmp_parts(level_test, possession)?;
    let [Expr::Word(obj), Expr::Word(level_param)] = parts.args else {
        return None;
    };
    if !matches!(parts.lhs, Expr::Word(name) if name == level_var)
        || parts.param != "oc_param"
        || !worn_or_carried_matches(parts.worn, parts.carried, worn_var, obj)
        || !matches!(body, [Stmt::ReturnValue(Expr::Word(name))] if name == obj)
    {
        return None;
    }
    Some(BranchShape { obj, level_param })
}

fn if_shape(stmt: &Stmt) -> Option<(&Expr, &Expr, &[Stmt])> {
    let Stmt::If(arms, None) = stmt else {
        return None;
    };
    let [(Expr::And(level_test, possession), body)] = arms.as_slice() else {
        return None;
    };
    Some((level_test, possession, body))
}

struct CmpParts<'a> {
    lhs: &'a Expr,
    worn: &'a Expr,
    carried: &'a Expr,
    param: &'a str,
    args: &'a [Expr],
}

fn cmp_parts<'a>(level_test: &'a Expr, possession: &'a Expr) -> Option<CmpParts<'a>> {
    let Expr::Cmp(CmpOp::Ge, lhs, rhs) = level_test else {
        return None;
    };
    let Expr::Call(param, args) = &**rhs else {
        return None;
    };
    let Expr::Or(worn, carried) = possession else {
        return None;
    };
    Some(CmpParts {
        lhs: lhs.as_ref(),
        worn: worn.as_ref(),
        carried: carried.as_ref(),
        param,
        args,
    })
}

fn branch_tools(id: i32, skill: i32, slot: i32, level: i32, src: &Sources) -> Vec<Tool> {
    let mut tools = vec![Tool {
        obj: id,
        skill,
        level,
        worn: false,
    }];
    if src.worn_slots.get(&id) == Some(&slot) {
        tools.push(Tool {
            obj: id,
            skill,
            level,
            worn: true,
        });
    }
    tools
}

fn worn_or_carried_matches(worn: &Expr, carried: &Expr, worn_var: &str, obj: &str) -> bool {
    if !matches!(worn, Expr::Cmp(CmpOp::Eq, a, b)
        if matches!(a.as_ref(), Expr::Word(name) if name == worn_var)
        && matches!(b.as_ref(), Expr::Word(name) if name == obj))
    {
        return false;
    }
    matches!(carried, Expr::Cmp(CmpOp::Gt, a, b)
        if matches!(a.as_ref(), Expr::Call(name, args) if name == "inv_total"
            && matches!(args.as_slice(), [Expr::Word(inv), Expr::Word(name)] if inv == "inv" && name == obj))
        && matches!(b.as_ref(), Expr::Num(0)))
}
