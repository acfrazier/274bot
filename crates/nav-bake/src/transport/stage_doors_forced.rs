//! Deterministic loc motion: requirement-gated, or ungated when the forced
//! walk crosses a barrier the router cannot. The statement parser and gate
//! interpreter are shared with stage doors; no loc-name geometry table exists.
use super::super::rs2_syntax::ArithmeticOp;
use super::*;
use api::query::loc_approach::LocApproach;

#[path = "stage_doors_entrances.rs"]
mod entrances;
#[path = "stage_doors_obstacles.rs"]
pub(super) mod obstacles;

const SKIP_FORCED_CONFLICT: &str =
    "forced-move loc handler or configuration is ambiguous or unparsed";
const SKIP_FORCED_UNPROVEN: &str =
    "forced-move loc has no deterministic observable requirement-gated or barrier-crossing trajectory";
const SKIP_FORCED_UNOBSERVABLE: &str = "forced-move trajectory reads an unobservable varp gate";

#[derive(Default)]
struct Facts {
    locs: HashMap<i32, Option<LocFacts>>,
    objects: HashMap<(i32, String), Option<Val>>,
    categories: HashMap<i32, Option<String>>,
}

#[derive(Default, PartialEq, Eq)]
struct LocFacts {
    category: Option<String>,
    params: HashMap<String, Option<Val>>,
}

fn scalar(text: &str, src: &Sources) -> Option<Val> {
    let text = text.trim();
    if let Ok(number) = text.parse() {
        return Some(Val::Int(number));
    }
    if let Some(constant) = text.strip_prefix('^') {
        return src.constants.get(constant).copied().map(Val::Int);
    }
    if let Some((level, x, z)) = coord_literal(text) {
        return Some(Val::Coord(WorldTile { level, x, z }));
    }
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Some(Val::Name(text.to_owned()));
    }
    None
}

fn insert_fact<K: Eq + std::hash::Hash, V: Eq>(
    map: &mut HashMap<K, Option<V>>,
    key: K,
    value: Option<V>,
) {
    match map.entry(key) {
        std::collections::hash_map::Entry::Vacant(entry) => {
            entry.insert(value);
        }
        std::collections::hash_map::Entry::Occupied(mut entry) => {
            if entry.get() != &value {
                entry.insert(None);
            }
        }
    }
}

impl Facts {
    fn read(root: &Path, src: &Sources) -> Self {
        let mut facts = Self::default();
        visit_configs(&root.join("scripts"), "loc", &mut |text| {
            let mut row: Option<(i32, LocFacts)> = None;
            let mut flush = |row: &mut Option<(i32, LocFacts)>| {
                if let Some((id, value)) = row.take() {
                    insert_fact(&mut facts.locs, id, Some(value));
                }
            };
            for raw in text.lines() {
                let line = raw.split("//").next().unwrap_or("").trim();
                if let Some(name) = config_header(line) {
                    flush(&mut row);
                    row = src.ids.get(name).map(|&id| (id, LocFacts::default()));
                } else if let Some((_, row)) = &mut row {
                    if let Some(value) = line.strip_prefix("category=") {
                        let value = value.trim();
                        if row.category.as_deref().is_some_and(|old| old != value) {
                            // An unusable category cannot accidentally match a fallback handler.
                            row.category = Some(String::new());
                        } else {
                            row.category = Some(value.to_owned());
                        }
                    } else if let Some((key, value)) =
                        line.strip_prefix("param=").and_then(|p| p.split_once(','))
                    {
                        insert_fact(&mut row.params, key.trim().to_owned(), scalar(value, src));
                    }
                }
            }
            flush(&mut row);
        });
        visit_configs(&root.join("scripts"), "obj", &mut |text| {
            let mut id = None;
            for raw in text.lines() {
                let line = raw.split("//").next().unwrap_or("").trim();
                if let Some(name) = config_header(line) {
                    id = src.objs.get(name).copied();
                } else if let (Some(id), Some(category)) = (id, line.strip_prefix("category=")) {
                    insert_fact(&mut facts.categories, id, Some(category.trim().to_owned()));
                } else if let (Some(id), Some((key, value))) = (
                    id,
                    line.strip_prefix("param=").and_then(|p| p.split_once(',')),
                ) {
                    insert_fact(
                        &mut facts.objects,
                        (id, key.trim().to_owned()),
                        scalar(value, src),
                    );
                }
            }
        });
        facts
    }
}

#[derive(Clone, Copy)]
struct Tool {
    obj: i32,
    skill: i32,
    level: i32,
    worn: bool,
}

/// Recognise a whole content tool selector, not its name: skill/slot locals,
/// a sequence of level AND (worn OR carried) returns, then return(null).
/// A selected object's identity remains opaque during motion evaluation:
/// owning a lower-priority tool does not prove which tool the script chooses.
fn tool_selector(block: &Block, src: &Sources, facts: &Facts) -> Option<Vec<Tool>> {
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
    let mut tools = Vec::new();
    let mut seen = HashSet::new();
    for stmt in branches {
        let Stmt::If(arms, None) = stmt else {
            return None;
        };
        let [(Expr::And(level_test, possession), body)] = arms.as_slice() else {
            return None;
        };
        let Expr::Cmp(CmpOp::Ge, lhs, rhs) = level_test.as_ref() else {
            return None;
        };
        if !matches!(lhs.as_ref(), Expr::Word(name) if name == level_var) {
            return None;
        }
        let Expr::Call(param, args) = rhs.as_ref() else {
            return None;
        };
        let [Expr::Word(obj), Expr::Word(level_param)] = args.as_slice() else {
            return None;
        };
        if param != "oc_param" {
            return None;
        }
        let Expr::Or(worn, carried) = possession.as_ref() else {
            return None;
        };
        if !matches!(worn.as_ref(), Expr::Cmp(CmpOp::Eq, a, b)
            if matches!(a.as_ref(), Expr::Word(name) if name == worn_var)
            && matches!(b.as_ref(), Expr::Word(name) if name == obj))
        {
            return None;
        }
        if !matches!(carried.as_ref(), Expr::Cmp(CmpOp::Gt, a, b)
            if matches!(a.as_ref(), Expr::Call(name, args) if name == "inv_total"
                && matches!(args.as_slice(), [Expr::Word(inv), Expr::Word(name)] if inv == "inv" && name == obj))
            && matches!(b.as_ref(), Expr::Num(0)))
        {
            return None;
        }
        if !matches!(body.as_slice(), [Stmt::ReturnValue(Expr::Word(name))] if name == obj) {
            return None;
        }
        let id = *src.objs.get(obj)?;
        if !seen.insert(id) {
            return None;
        }
        let Some(Some(Val::Int(level))) = facts.objects.get(&(id, level_param.clone())) else {
            continue;
        };
        if !(0..=99).contains(level) {
            continue;
        }
        tools.push(Tool {
            obj: id,
            skill,
            level: *level,
            worn: false,
        });
        if src.worn_slots.get(&id) == Some(&slot) {
            tools.push(Tool {
                obj: id,
                skill,
                level: *level,
                worn: true,
            });
        }
    }
    (!tools.is_empty()).then_some(tools)
}

/// Movement primitives the interpreter models by name. A primitive is used
/// when the content defines it, and the helpers it relies on, exactly once.
/// The gate's `playerwalk` also matches its reviewed body, which proves its
/// destination and distance-based wait.
fn movement_proofs(src: &Sources) -> HashSet<String> {
    static PLAYERWALK_BODY: std::sync::LazyLock<Vec<Stmt>> = std::sync::LazyLock::new(|| {
        let (_, _, _, body) = header_blocks(include_str!("engine_obstacle_procs.rs2"))
            .into_iter()
            .find(|(kind, name, _, _)| kind == "proc" && name == "playerwalk")
            .expect("reviewed playerwalk procedure");
        parse_body(&body).expect("reviewed playerwalk syntax")
    });
    let matches = |name: &str| matches!(src.procs.get(name).map(Vec::as_slice), Some([_]));
    let mut proofs = HashSet::new();
    if matches("forcemove") && matches("agility_walk") {
        proofs.insert("forcemove".to_owned());
    }
    if matches("agility_force_move") && matches("agility_walk") {
        proofs.insert("agility_force_move".to_owned());
    }
    if matches("agility_exactmove") {
        proofs.insert("agility_exactmove".to_owned());
    }
    if matches("agility_climb_up") {
        proofs.insert("agility_climb_up".to_owned());
    }
    if proc_block(src, "playerwalk").is_some_and(|block| {
        matches!(block.params.as_slice(), [param] if param == "$coord")
            && block.body.as_slice() == PLAYERWALK_BODY.as_slice()
    }) {
        proofs.insert("playerwalk".to_owned());
    }
    if [
        "set_forcemove_bas",
        "set_walkbas",
        "set_readywalk_bas",
        "set_readywalkturn_bas",
        "bas_set",
        "update_bas",
        "inzone_coord_pair_table",
    ]
    .into_iter()
    .all(matches)
    {
        proofs.insert("obstacle_appearance".to_owned());
    }
    proofs
}

fn proc_block<'a>(src: &'a Sources, name: &str) -> Option<&'a Block> {
    match src.procs.get(name)?.as_slice() {
        [proc] => proc.block.as_ref(),
        _ => None,
    }
}

const DIALOGUE_VALUE_CALLS: &[&str] = &[
    "add",
    "calc",
    "divide",
    "max",
    "min",
    "mod",
    "multiply",
    "split_get",
    "split_getanim",
    "split_linecount",
    "split_pagecount",
    "sub",
];

#[derive(Clone, Default)]
struct DialogueEffects {
    interfaces: HashSet<String>,
    opened: usize,
    paused: usize,
}

impl DialogueEffects {
    fn merge(&mut self, other: Self) {
        self.interfaces.extend(other.interfaces);
        self.opened = self.opened.saturating_add(other.opened);
        self.paused = self.paused.saturating_add(other.paused);
    }
}

#[derive(Default)]
struct DialogueLocals {
    values: HashMap<String, HashSet<String>>,
    dynamic: HashSet<String>,
}

fn record_dialogue_local(name: &str, value: Option<&Expr>, locals: &mut DialogueLocals) {
    if !name.starts_with('$') {
        return;
    }
    match value {
        Some(Expr::Word(value)) if value == "null" => {}
        Some(Expr::Word(value))
            if !value.starts_with('$')
                && !value.starts_with('~')
                && !value.starts_with('@')
                && !value.starts_with('%')
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_') =>
        {
            locals
                .values
                .entry(name.to_owned())
                .or_default()
                .insert(value.clone());
        }
        _ => {
            locals.dynamic.insert(name.to_owned());
        }
    }
}

fn collect_dialogue_locals(body: &[Stmt], locals: &mut DialogueLocals) {
    for stmt in body {
        match stmt {
            Stmt::If(arms, other) => {
                for (_, body) in arms {
                    collect_dialogue_locals(body, locals);
                }
                if let Some(body) = other {
                    collect_dialogue_locals(body, locals);
                }
            }
            Stmt::Block(body) | Stmt::While(_, body) => {
                collect_dialogue_locals(body, locals);
            }
            Stmt::Switch(_, arms) => {
                for (_, body) in arms {
                    collect_dialogue_locals(body, locals);
                }
            }
            Stmt::Def(name, value) => record_dialogue_local(name, value.as_ref(), locals),
            Stmt::Assign(names, value) => {
                for name in names {
                    record_dialogue_local(name, Some(value), locals);
                }
            }
            _ => {}
        }
    }
}

fn dialogue_interface(arg: &Expr, locals: &DialogueLocals, effects: &mut DialogueEffects) -> bool {
    let mut add = |name: &str| {
        let valid = !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
        if valid {
            effects.interfaces.insert(name.to_owned());
        }
        valid
    };
    match arg {
        Expr::Word(name) if name.starts_with('$') => {
            if locals.dynamic.contains(name) {
                return false;
            }
            let Some(values) = locals.values.get(name) else {
                return false;
            };
            !values.is_empty() && values.iter().all(|value| add(value))
        }
        Expr::Word(name) if name != "null" => add(name),
        _ => false,
    }
}

fn dialogue_proc_effects(
    src: &Sources,
    name: &str,
    cache: &mut HashMap<String, Option<DialogueEffects>>,
    visiting: &mut HashSet<String>,
    depth: usize,
) -> Option<DialogueEffects> {
    if let Some(cached) = cache.get(name) {
        return cached.clone();
    }
    if depth >= MAX_JUMPS || !visiting.insert(name.to_owned()) {
        return None;
    }
    let mut effects = DialogueEffects::default();
    let valid = proc_block(src, name).is_some_and(|block| {
        let mut locals = DialogueLocals::default();
        for param in &block.params {
            if param.starts_with('$') {
                locals.dynamic.insert(param.clone());
            }
        }
        collect_dialogue_locals(&block.body, &mut locals);
        dialogue_proc_body(src, block, &locals, cache, visiting, depth, &mut effects)
    });
    visiting.remove(name);
    let result = valid.then_some(effects);
    cache.insert(name.to_owned(), result.clone());
    result
}

fn dialogue_proc_body(
    src: &Sources,
    block: &Block,
    locals: &DialogueLocals,
    cache: &mut HashMap<String, Option<DialogueEffects>>,
    visiting: &mut HashSet<String>,
    depth: usize,
    effects: &mut DialogueEffects,
) -> bool {
    let mut split_initialized = false;
    let mut zero_pages = HashSet::new();
    let mut page_counts = HashSet::new();
    let mut loops = 0;
    for stmt in &block.body {
        match stmt {
            Stmt::Call(name, _) if name == "split_init" => {
                if !dialogue_statement(src, stmt, locals, cache, visiting, depth, effects) {
                    return false;
                }
                split_initialized = true;
            }
            Stmt::Def(name, Some(Expr::Num(0))) => {
                zero_pages.insert(name.as_str());
            }
            Stmt::Def(name, Some(Expr::Word(value))) if value == "split_pagecount" => {
                page_counts.insert(name.as_str());
            }
            Stmt::Def(name, Some(Expr::Call(call, args)))
                if call == "split_pagecount" && args.is_empty() =>
            {
                page_counts.insert(name.as_str());
            }
            Stmt::While(test, body) => {
                loops += 1;
                let Some((page, total)) = dialogue_page_loop(test, body) else {
                    return false;
                };
                if loops != 1
                    || !split_initialized
                    || !zero_pages.contains(page.as_str())
                    || !page_counts.contains(total.as_str())
                {
                    return false;
                }
                let (opened, paused) = (effects.opened, effects.paused);
                for stmt in body {
                    if !dialogue_statement(src, stmt, locals, cache, visiting, depth, effects) {
                        return false;
                    }
                }
                if effects.opened == opened || effects.paused == paused {
                    return false;
                }
            }
            _ => {
                if !dialogue_statement(src, stmt, locals, cache, visiting, depth, effects) {
                    return false;
                }
            }
        }
    }
    true
}

fn dialogue_page_loop(test: &Expr, body: &[Stmt]) -> Option<(String, String)> {
    let Expr::Cmp(CmpOp::Lt, page, total) = test else {
        return None;
    };
    let (Expr::Word(page), Expr::Word(total)) = (page.as_ref(), total.as_ref()) else {
        return None;
    };
    if !page.starts_with('$') || !total.starts_with('$') || page == total {
        return None;
    }
    let [prefix @ .., Stmt::Assign(names, Expr::Call(calc, args))] = body else {
        return None;
    };
    let [Expr::Arithmetic(ArithmeticOp::Add, current, increment)] = args.as_slice() else {
        return None;
    };
    if !matches!(names.as_slice(), [name] if name == page)
        || calc != "calc"
        || !matches!(current.as_ref(), Expr::Word(name) if name == page)
        || !matches!(increment.as_ref(), Expr::Num(1))
        || prefix
            .iter()
            .any(|stmt| writes_dialogue_local(stmt, page) || writes_dialogue_local(stmt, total))
    {
        return None;
    }
    Some((page.clone(), total.clone()))
}

fn writes_dialogue_local(stmt: &Stmt, name: &str) -> bool {
    match stmt {
        Stmt::If(arms, other) => {
            arms.iter()
                .flat_map(|(_, body)| body)
                .any(|stmt| writes_dialogue_local(stmt, name))
                || other
                    .iter()
                    .flatten()
                    .any(|stmt| writes_dialogue_local(stmt, name))
        }
        Stmt::Block(body) | Stmt::While(_, body) => {
            body.iter().any(|stmt| writes_dialogue_local(stmt, name))
        }
        Stmt::Switch(_, arms) => arms
            .iter()
            .flat_map(|(_, body)| body)
            .any(|stmt| writes_dialogue_local(stmt, name)),
        Stmt::Def(target, _) => target == name,
        Stmt::Assign(targets, _) => targets.iter().any(|target| target == name),
        _ => false,
    }
}

fn dialogue_call_reference(
    src: &Sources,
    call: &str,
    cache: &mut HashMap<String, Option<DialogueEffects>>,
    visiting: &mut HashSet<String>,
    depth: usize,
    effects: &mut DialogueEffects,
) -> bool {
    if let Some(name) = call.strip_prefix('~') {
        let Some(child) = dialogue_proc_effects(src, name, cache, visiting, depth + 1) else {
            return false;
        };
        effects.merge(child);
        true
    } else {
        !call.starts_with('@')
            && (PURE_OPAQUE.contains(&call) || DIALOGUE_VALUE_CALLS.contains(&call))
    }
}

fn dialogue_expr(
    src: &Sources,
    expr: &Expr,
    cache: &mut HashMap<String, Option<DialogueEffects>>,
    visiting: &mut HashSet<String>,
    depth: usize,
    effects: &mut DialogueEffects,
) -> bool {
    match expr {
        Expr::Num(_) => true,
        Expr::Word(name) => {
            if let Some(name) = name.strip_prefix('~') {
                dialogue_call_reference(src, &format!("~{name}"), cache, visiting, depth, effects)
            } else {
                !name.starts_with('@')
            }
        }
        Expr::Str(calls) | Expr::Other(calls) => calls
            .iter()
            .all(|call| dialogue_call_reference(src, call, cache, visiting, depth, effects)),
        Expr::Call(name, args) if name.starts_with('~') => {
            args.iter()
                .all(|arg| dialogue_expr(src, arg, cache, visiting, depth, effects))
                && dialogue_call_reference(src, name, cache, visiting, depth, effects)
        }
        Expr::Call(name, args) => {
            DIALOGUE_VALUE_CALLS.contains(&name.as_str())
                && args
                    .iter()
                    .all(|arg| dialogue_expr(src, arg, cache, visiting, depth, effects))
        }
        Expr::Cmp(_, left, right)
        | Expr::And(left, right)
        | Expr::Or(left, right)
        | Expr::Arithmetic(_, left, right) => {
            dialogue_expr(src, left, cache, visiting, depth, effects)
                && dialogue_expr(src, right, cache, visiting, depth, effects)
        }
    }
}

fn dialogue_statement(
    src: &Sources,
    stmt: &Stmt,
    locals: &DialogueLocals,
    cache: &mut HashMap<String, Option<DialogueEffects>>,
    visiting: &mut HashSet<String>,
    depth: usize,
    effects: &mut DialogueEffects,
) -> bool {
    match stmt {
        Stmt::If(arms, other) => {
            arms.iter().all(|(test, body)| {
                dialogue_expr(src, test, cache, visiting, depth, effects)
                    && body.iter().all(|stmt| {
                        dialogue_statement(src, stmt, locals, cache, visiting, depth, effects)
                    })
            }) && other.as_deref().is_none_or(|body| {
                body.iter().all(|stmt| {
                    dialogue_statement(src, stmt, locals, cache, visiting, depth, effects)
                })
            })
        }
        Stmt::Block(body) => body
            .iter()
            .all(|stmt| dialogue_statement(src, stmt, locals, cache, visiting, depth, effects)),
        Stmt::Return(calls) => calls.is_empty(),
        Stmt::ReturnValue(value) => dialogue_expr(src, value, cache, visiting, depth, effects),
        Stmt::Def(name, value) => {
            name.starts_with('$')
                && value
                    .as_ref()
                    .is_none_or(|value| dialogue_expr(src, value, cache, visiting, depth, effects))
        }
        Stmt::Assign(names, value) => {
            !names.is_empty()
                && names.iter().all(|name| name.starts_with('$'))
                && dialogue_expr(src, value, cache, visiting, depth, effects)
        }
        Stmt::Call(name, args) if name.starts_with('~') => {
            args.iter()
                .all(|arg| dialogue_expr(src, arg, cache, visiting, depth, effects))
                && dialogue_call_reference(src, name, cache, visiting, depth, effects)
        }
        Stmt::Call(name, args) if name == "if_openchat" => {
            let [arg] = args.as_slice() else {
                return false;
            };
            if !dialogue_interface(arg, locals, effects) {
                return false;
            }
            effects.opened = effects.opened.saturating_add(1);
            true
        }
        Stmt::Call(name, args) if name == "p_pausebutton" && args.is_empty() => {
            effects.paused = effects.paused.saturating_add(1);
            true
        }
        Stmt::Call(name, args) if name == "split_init" && args.len() == 4 => args
            .iter()
            .all(|arg| dialogue_expr(src, arg, cache, visiting, depth, effects)),
        Stmt::Call(name, args)
            if matches!(name.as_str(), "if_setnpchead" | "if_setanim" | "if_settext") =>
        {
            !args.is_empty()
                && args
                    .iter()
                    .all(|arg| dialogue_expr(src, arg, cache, visiting, depth, effects))
        }
        Stmt::Call(name, args) if name == "facesquare" => {
            matches!(args.as_slice(), [Expr::Word(name)] if name == "npc_coord")
        }
        Stmt::Call(name, args) if name == "npc_setmode" => {
            matches!(args.as_slice(), [Expr::Word(name)] if name == "playerfaceclose")
        }
        _ => false,
    }
}

fn dialogue_candidate(body: &[Stmt]) -> bool {
    body.iter().any(|stmt| match stmt {
        Stmt::Call(name, _) => matches!(name.as_str(), "if_openchat" | "p_pausebutton"),
        Stmt::If(arms, other) => {
            arms.iter().any(|(_, body)| dialogue_candidate(body))
                || other.as_ref().is_some_and(|body| dialogue_candidate(body))
        }
        Stmt::Block(body) | Stmt::While(_, body) => dialogue_candidate(body),
        Stmt::Switch(_, arms) => arms.iter().any(|(_, body)| dialogue_candidate(body)),
        Stmt::Other(calls) => calls
            .iter()
            .any(|name| matches!(name.as_str(), "if_openchat" | "p_pausebutton")),
        _ => false,
    })
}

fn dialogue_close_procs(root: &Path, src: &Sources) -> HashSet<String> {
    let mut close_handlers = HashSet::new();
    let mut global_close = false;
    let mut parseable = true;
    let complete = visit_rs2(&root.join("scripts"), &mut |text| {
        let blocks = header_blocks(text);
        let parsed = blocks
            .iter()
            .filter(|(kind, _, _, _)| kind.eq_ignore_ascii_case("if_close"))
            .count();
        let declared = text
            .lines()
            .filter(|line| line.trim_start().starts_with("[if_close"))
            .count();
        if parsed != declared {
            parseable = false;
        }
        for (kind, name, _, _) in blocks {
            if kind.eq_ignore_ascii_case("if_close") {
                if name.is_empty() {
                    global_close = true;
                }
                close_handlers.insert(name);
            }
        }
    });
    if !complete || !parseable {
        return HashSet::new();
    }
    let mut cache = HashMap::new();
    let mut visiting = HashSet::new();
    let mut supported = HashSet::new();
    for name in src.procs.keys() {
        let Some(block) = proc_block(src, name) else {
            continue;
        };
        if !dialogue_candidate(&block.body) {
            continue;
        }
        let Some(effects) = dialogue_proc_effects(src, name, &mut cache, &mut visiting, 0) else {
            continue;
        };
        if global_close
            || effects.opened == 0
            || effects.paused == 0
            || effects.interfaces.is_empty()
            || effects.interfaces.iter().any(|interface| {
                close_handlers.iter().any(|handler| {
                    handler == interface
                        || handler.as_str().contains(interface.as_str())
                        || interface.as_str().contains(handler.as_str())
                })
            })
        {
            continue;
        }
        supported.insert(name.clone());
    }
    supported
}

/// Parsed call-closure discovery is independent of evaluation and does not
/// admit anything. Ambiguity, unknown control flow and every gate are checked
/// again on the selected path before an edge can be emitted.
pub(super) fn reachable_calls(block: &Block, src: &Sources) -> HashSet<String> {
    let mut calls = Vec::new();
    block.body.iter().for_each(|stmt| stmt.calls(&mut calls));
    let mut seen = HashSet::new();
    while let Some(call) = calls.pop() {
        if !seen.insert(call.clone()) {
            continue;
        }
        let body = if let Some(name) = call.strip_prefix('~') {
            proc_block(src, name)
        } else if let Some(name) = call.strip_prefix('@') {
            match Sources::one(&src.labels, name) {
                Lookup::Found(block) => Some(block),
                _ => None,
            }
        } else {
            None
        };
        if let Some(body) = body {
            body.body.iter().for_each(|stmt| stmt.calls(&mut calls));
        }
    }
    seen
}

#[derive(PartialEq, Eq)]
enum End {
    Continue,
    Return,
    Refused,
}

fn has_requirement(needs: &Needs) -> bool {
    needs.members
        || !needs.quests.is_empty()
        || !needs.forbidden_held.is_empty()
        || !needs.forbidden_worn.is_empty()
        || needs
            .skills
            .iter()
            .chain(&needs.items)
            .chain(&needs.worn)
            .chain(&needs.varps)
            .any(|(_, minimum)| *minimum > 0)
}

fn tool_needs(tool: Tool) -> Needs {
    let mut needs = Needs {
        skills: vec![(tool.skill, tool.level)],
        ..Needs::default()
    };
    if tool.worn {
        needs.worn.push((tool.obj, 1));
    } else {
        needs.items.push((tool.obj, 1));
    }
    needs
}

struct Motion<'a> {
    base: Eval<'a>,
    facts: &'a LocFacts,
    proofs: &'a HashSet<String>,
    selectors: &'a HashMap<String, Vec<Tool>>,
    dialogue_procs: &'a HashSet<String>,
    tool: Option<(&'a str, Tool)>,
    here: WorldTile,
    loc_id: i32,
    loc_modified: bool,
    shape: i32,
    moved: bool,
    ticks: i32,
    gate_read: bool,
    /// The forced walk's bounded one-tile path, as (tile, delta) pairs.
    steps: Vec<(WorldTile, (i32, i32))>,
    /// OpLoc closes any preexisting modal before starting this handler.
    /// Pure reads and branches preserve this fact; commands clear it.
    entry_modal_closed: bool,
    /// A proven dialogue must be followed immediately by its safe close.
    dialogue_close_pending: bool,
    dialogue_close_allowed: bool,
    entrance: Option<entrances::Inputs<'a>>,
    returned: Option<Val>,
    value_query: bool,
    timer: Option<&'a str>,
    obstacle: Option<obstacles::Class>,
}
impl Motion<'_> {
    fn run(&mut self, body: &[Stmt], env: &mut Env) -> End {
        for (index, stmt) in body.iter().enumerate() {
            let closing_dialogue = self.dialogue_close_pending;
            self.dialogue_close_pending = false;
            self.dialogue_close_allowed = false;
            if closing_dialogue {
                if !matches!(stmt, Stmt::Call(name, args) if name == "if_close" && args.is_empty())
                {
                    return End::Refused;
                }
                self.dialogue_close_allowed = true;
            }
            if self.entrance.is_some()
                && self.moved
                && !self.value_query
                && entrances::scenery_tail(&body[index..], self.base.src)
            {
                return if self.price(1).is_some() {
                    End::Continue
                } else {
                    End::Refused
                };
            }
            if self.entrance.is_some()
                && self.moved
                && !self.value_query
                && self.obstacle != Some(obstacles::Class::Gate)
                && matches!(stmt, Stmt::If(..) | Stmt::Assign(..))
                && body[index..]
                    .iter()
                    .all(|stmt| self.base.src.certified(stmt))
            {
                return End::Continue;
            }
            let end = self.statement(stmt, env);
            self.dialogue_close_allowed = false;
            if end != End::Continue {
                return end;
            }
        }
        End::Continue
    }
    fn statement(&mut self, stmt: &Stmt, env: &mut Env) -> End {
        if matches!(
            self.obstacle,
            Some(obstacles::Class::Rocks | obstacles::Class::Log)
        ) && obstacles::failure(stmt)
        {
            return End::Continue;
        }
        if let Some(end) = self.obstacle_assignment(stmt, env) {
            return end;
        }
        if self.obstacle == Some(obstacles::Class::Gate) && obstacles::dialogue_guard(stmt) {
            return End::Continue;
        }
        match stmt {
            Stmt::Block(body) => self.run(body, env),
            Stmt::Return(calls) if calls.is_empty() => End::Return,
            Stmt::ReturnValue(value) => {
                if let Some(value) = self.value(value, env) {
                    self.returned = Some(value);
                    End::Return
                } else {
                    End::Refused
                }
            }
            Stmt::Def(name, Some(value)) => match self.value(value, env) {
                Some(value) => {
                    env.insert(name.clone(), value);
                    End::Continue
                }
                None => End::Refused,
            },
            Stmt::Def(name, None) => {
                env.remove(name);
                End::Continue
            }
            Stmt::Assign(names, value) if matches!(names.as_slice(), [name] if name.starts_with('$')) => {
                match self.value(value, env) {
                    Some(value) => {
                        env.insert(names[0].clone(), value);
                        End::Continue
                    }
                    None => End::Refused,
                }
            }
            Stmt::If(arms, other) => {
                if self.entrance.is_some() && entrances::preserves_completion(stmt, self.base.src) {
                    return End::Continue;
                }
                // Cosmetic-only branches cannot gate the trajectory, provided
                // evaluating the whole statement, conditions included, cannot
                // move the player or hand control elsewhere.
                if arms
                    .iter()
                    .all(|(_, body)| body.iter().all(|s| self.presentation(s)))
                    && other
                        .as_deref()
                        .is_none_or(|body| body.iter().all(|s| self.presentation(s)))
                    && self.base.src.certified(stmt)
                {
                    self.entry_modal_closed = false;
                    return End::Continue;
                }
                for (test, body) in arms {
                    let cond = self.condition(test, env);
                    self.gate_read |= has_requirement(&cond.needs);
                    self.base.needs.merge(cond.needs);
                    match cond.value {
                        Some(true) => return self.run(body, env),
                        Some(false) => {}
                        None if self.timer.is_some()
                            && body.iter().all(
                                |stmt| matches!(stmt, Stmt::Return(calls) if calls.is_empty()),
                            )
                            && self.base.src.certified(stmt) => {}
                        None => return End::Refused,
                    }
                }
                other
                    .as_deref()
                    .map_or(End::Continue, |body| self.run(body, env))
            }
            Stmt::Switch(on, arms) if self.obstacle == Some(obstacles::Class::Ladder) => {
                let Some(Val::Int(value)) = self.value(on, env) else {
                    return End::Refused;
                };
                let mut default = None;
                for (keys, body) in arms {
                    for key in keys {
                        if matches!(key, Expr::Word(word) if word == "default") {
                            default = Some(body);
                        } else if matches!(self.value(key, env), Some(Val::Int(case)) if case == value)
                        {
                            return self.run(body, env);
                        }
                    }
                }
                default.map_or(End::Refused, |body| self.run(body, env))
            }
            Stmt::Jump(name, args) => {
                let Lookup::Found(block) = Sources::one(&self.base.src.labels, name) else {
                    return End::Refused;
                };
                let end = self.invoke(block, args, env);
                if end == End::Refused {
                    end
                } else {
                    End::Return
                }
            }
            Stmt::Call(_, _) if self.presentation(stmt) => {
                self.entry_modal_closed = false;
                End::Continue
            }
            Stmt::Call(name, args) => self.call(name, args, env),
            _ => End::Refused,
        }
    }

    fn invoke(&mut self, block: &Block, args: &[Expr], env: &Env) -> End {
        if self.base.jumps >= MAX_JUMPS || block.params.len() != args.len() {
            return End::Refused;
        }
        self.base.jumps += 1;
        let mut frame = Env::new();
        for (name, value) in block.params.iter().zip(args) {
            let Some(value) = self.value(value, env) else {
                return End::Refused;
            };
            frame.insert(name.clone(), value);
        }
        self.run(&block.body, &mut frame)
    }

    fn price(&mut self, ticks: i32) -> Option<()> {
        if ticks < 0 {
            return None;
        }
        self.ticks = self.ticks.checked_add(ticks)?;
        Some(())
    }

    fn relocate(&mut self, to: WorldTile) -> Option<()> {
        if !in_world_box(&to) {
            return None;
        }
        self.here = to;
        Some(())
    }

    fn price_and_relocate_chebyshev(&mut self, to: WorldTile) -> Option<()> {
        if to.level != self.here.level {
            return None;
        }
        let distance =
            to.x.checked_sub(self.here.x)?
                .checked_abs()?
                .max(to.z.checked_sub(self.here.z)?.checked_abs()?);
        self.price(distance)?;
        let from = self.here;
        self.relocate(to)?;
        // agility_walk moves one tile at a time, along both axes that still
        // have distance left. The destination is bounded by the world box.
        let mut at = from;
        while at != to {
            let delta = ((to.x - at.x).signum(), (to.z - at.z).signum());
            self.steps.push((at, delta));
            at = WorldTile {
                x: at.x + delta.0,
                z: at.z + delta.1,
                level: at.level,
            };
        }
        self.moved = true;
        Some(())
    }

    fn call(&mut self, name: &str, args: &[Expr], env: &Env) -> End {
        let entry_modal_closed = std::mem::replace(&mut self.entry_modal_closed, false);
        let dialogue_close_allowed = std::mem::replace(&mut self.dialogue_close_allowed, false);
        if name == "if_close" {
            // OpLoc closes modals before starting the handler. A later close is
            // admitted only immediately after structurally proven dialogue
            // whose opened interfaces have no IF_CLOSE script.
            return if self.entrance.is_some()
                && (entry_modal_closed && self.ticks == 1 || dialogue_close_allowed)
                && !self.value_query
                && self.timer.is_none()
                && args.is_empty()
            {
                End::Continue
            } else {
                End::Refused
            };
        }
        if let Some(proc_name) = name.strip_prefix('~') {
            if self.entrance.is_some() && self.dialogue_procs.contains(proc_name) {
                let Some(block) = proc_block(self.base.src, proc_name) else {
                    return End::Refused;
                };
                if block.params.len() != args.len()
                    || args.iter().any(|arg| self.value(arg, env).is_none())
                {
                    return End::Refused;
                }
                self.dialogue_close_pending = true;
                return End::Continue;
            }
        }
        if self.entrance.is_some() {
            if let Some(end) = self.entrance_call(name, args, env) {
                return end;
            }
        }
        if let Some(end) = self.obstacle_call(name, args, env) {
            return end;
        }
        let result = match name {
            "~forcemove" if self.proofs.contains("forcemove") => match args {
                [dest] => self.value(dest, env).and_then(|value| match value {
                    Val::Coord(to) => self.price_and_relocate_chebyshev(to),
                    _ => None,
                }),
                _ => None,
            },
            "~agility_force_move" if self.proofs.contains("agility_force_move") => match args {
                [xp, animation, dest] => {
                    if !matches!(self.value(xp, env), Some(Val::Int(n)) if n >= 0)
                        || self.value(animation, env).is_none()
                    {
                        return End::Refused;
                    }
                    self.value(dest, env).and_then(|value| match value {
                        Val::Coord(to) => self.price_and_relocate_chebyshev(to),
                        _ => None,
                    })
                }
                _ => None,
            },
            "~agility_exactmove" if self.proofs.contains("agility_exactmove") => match args {
                [animation, animation_delay, delay, start, end, cycle0, cycle1, direction, merge] =>
                {
                    if self.value(animation, env).is_none()
                        || !matches!(self.value(animation_delay, env), Some(Val::Int(n)) if n >= 0)
                    {
                        return End::Refused;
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
                _ => None,
            },
            "~forcemove" | "~agility_exactmove" | "~agility_force_move" => None,
            // The reviewed gate follows `playerwalk` with a same-target
            // teleport if the walk did not settle at its destination.
            "~playerwalk"
                if self.proofs.contains("playerwalk")
                    && self.obstacle == Some(obstacles::Class::Gate) =>
            {
                match args {
                    [dest] => self.value(dest, env).and_then(|value| match value {
                        Val::Coord(to) => self.price_and_relocate_chebyshev(to),
                        _ => None,
                    }),
                    _ => None,
                }
            }
            "p_exactmove" => match args {
                [start, end, cycle0, cycle1, direction] => {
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
                _ => None,
            },
            "p_teleport" | "p_telejump" => match args {
                [dest] => self.value(dest, env).and_then(|value| match value {
                    Val::Coord(to) => self.relocate(to).map(|()| self.moved = true),
                    _ => None,
                }),
                _ => None,
            },
            "p_delay" => match args {
                [delay] => self.value(delay, env).and_then(|value| match value {
                    Val::Int(delay) if delay >= 0 => {
                        delay.checked_add(1).and_then(|n| self.price(n))
                    }
                    _ => None,
                }),
                _ => None,
            },
            "p_arrivedelay" if args.is_empty() => self.price(1),
            // Temporary loc replacements are part of the interaction, not an
            // open-door settle token or permission to walk through scenery.
            "loc_change" => match args {
                [loc, duration] => match (self.value(loc, env), self.value(duration, env)) {
                    (Some(Val::Name(loc)), Some(Val::Int(n)))
                        if n >= 0 && self.base.src.ids.contains_key(&loc) =>
                    {
                        self.loc_modified = true;
                        Some(())
                    }
                    _ => None,
                },
                _ => None,
            },
            _ if name.starts_with('~') => {
                let Some(block) = proc_block(self.base.src, &name[1..]) else {
                    return End::Refused;
                };
                return match self.invoke(block, args, env) {
                    End::Refused => End::Refused,
                    _ => End::Continue,
                };
            }
            _ => None,
        };
        if result.is_some() {
            End::Continue
        } else {
            End::Refused
        }
    }

    fn presentation(&self, stmt: &Stmt) -> bool {
        if let Stmt::Call(name, args) = stmt {
            if name == "stat_advance" {
                return matches!(args.as_slice(), [Expr::Word(skill), Expr::Num(xp)]
                    if STATS.contains(&skill.as_str()) && *xp >= 0);
            }
        }
        matches!(stmt, Stmt::Call(name, _) if matches!(name.as_str(),
            "mes" | "say" | "npc_say" | "anim" | "sound_synth" | "facesquare" | "loc_anim" |
            "spotanim" | "spotanim_map" | "stat_advance" | "p_stopaction")
            && self.base.src.certified(stmt))
    }

    /// Only deterministic handlers with cosmetic branches can be treated as
    /// a single forced trajectory, independent of the operator's interaction.
    fn straight_line(&self, body: &[Stmt]) -> bool {
        body.iter().all(|stmt| match stmt {
            Stmt::Call(name, _) => {
                matches!(
                    name.as_str(),
                    "p_delay" | "loc_change" | "~forcemove" | "~agility_force_move"
                ) || self.presentation(stmt)
            }
            Stmt::If(arms, other) => {
                arms.iter()
                    .all(|(_, body)| body.iter().all(|stmt| self.presentation(stmt)))
                    && other
                        .as_deref()
                        .is_none_or(|body| body.iter().all(|stmt| self.presentation(stmt)))
                    && self.base.src.certified(stmt)
            }
            _ => false,
        })
    }

    fn select_tool(&mut self, name: &str) -> Option<Val> {
        let (selector, tool) = self.tool?;
        if selector != name {
            return None;
        }
        self.base.needs.merge(tool_needs(tool));
        Some(Val::Tool)
    }

    fn value(&mut self, expr: &Expr, env: &Env) -> Option<Val> {
        if self.entrance.is_some() {
            if let Some(value) = self.entrance_value(expr, env) {
                return value;
            }
        }
        match expr {
            Expr::Arithmetic(op, a, b) => {
                let (Val::Int(a), Val::Int(b)) = (self.value(a, env)?, self.value(b, env)?) else {
                    return None;
                };
                let value = match op {
                    ArithmeticOp::Add => a.checked_add(b),
                    ArithmeticOp::Subtract => a.checked_sub(b),
                    ArithmeticOp::Multiply => a.checked_mul(b),
                    ArithmeticOp::Divide => a.checked_div(b),
                    ArithmeticOp::Modulo => a.checked_rem(b),
                }?;
                Some(Val::Int(value))
            }
            Expr::Word(name) if name == "coord" => Some(Val::Coord(self.here)),
            Expr::Word(name) if name == "loc_shape" => Some(Val::Int(self.shape)),
            Expr::Word(name) if name == "null" => Some(Val::Name("null".to_owned())),
            Expr::Word(name) if name == "loc_type" => {
                (!self.loc_modified).then_some(Val::Loc(LocRef::Itself))
            }
            Expr::Word(name)
                if name.starts_with('~') && self.selectors.contains_key(&name[1..]) =>
            {
                self.select_tool(&name[1..])
            }
            Expr::Call(name, args)
                if args.is_empty()
                    && matches!(
                        name.as_str(),
                        "coord" | "loc_coord" | "loc_angle" | "loc_shape" | "loc_type"
                    ) =>
            {
                match name.as_str() {
                    "coord" => Some(Val::Coord(self.here)),
                    "loc_coord" => Some(Val::Coord(self.base.at)),
                    "loc_angle" => Some(Val::Int(self.base.angle)),
                    "loc_shape" => Some(Val::Int(self.shape)),
                    _ => (!self.loc_modified).then_some(Val::Loc(LocRef::Itself)),
                }
            }
            Expr::Call(name, args)
                if name.starts_with('~') && self.selectors.contains_key(&name[1..]) =>
            {
                if !args.is_empty() {
                    return None;
                }
                self.select_tool(&name[1..])
            }
            Expr::Call(name, args) if name == "calc" => {
                let [value] = args.as_slice() else {
                    return None;
                };
                self.value(value, env)
            }
            Expr::Call(name, args)
                if matches!(
                    name.as_str(),
                    "multiply" | "add" | "sub" | "divide" | "mod" | "min" | "max"
                ) =>
            {
                let [a, b] = args.as_slice() else {
                    return None;
                };
                let (Val::Int(a), Val::Int(b)) = (self.value(a, env)?, self.value(b, env)?) else {
                    return None;
                };
                let value = match name.as_str() {
                    "multiply" => a.checked_mul(b),
                    "add" => a.checked_add(b),
                    "sub" => a.checked_sub(b),
                    "divide" => a.checked_div(b),
                    "mod" => a.checked_rem(b),
                    "min" => Some(a.min(b)),
                    _ => Some(a.max(b)),
                }?;
                Some(Val::Int(value))
            }
            Expr::Call(name, args) if name == "movecoord" => {
                let [coord, dx, dy, dz] = args.as_slice() else {
                    return None;
                };
                let (Val::Coord(coord), Val::Int(dx), Val::Int(dy), Val::Int(dz)) = (
                    self.value(coord, env)?,
                    self.value(dx, env)?,
                    self.value(dy, env)?,
                    self.value(dz, env)?,
                ) else {
                    return None;
                };
                Some(Val::Coord(WorldTile {
                    x: coord.x.checked_add(dx)?,
                    z: coord.z.checked_add(dz)?,
                    level: coord.level.checked_add(dy)?,
                }))
            }
            Expr::Call(name, args) if matches!(name.as_str(), "coordx" | "coordy" | "coordz") => {
                let [coord] = args.as_slice() else {
                    return None;
                };
                let Val::Coord(coord) = self.value(coord, env)? else {
                    return None;
                };
                Some(Val::Int(match name.as_str() {
                    "coordx" => coord.x,
                    "coordy" => coord.level,
                    _ => coord.z,
                }))
            }
            Expr::Call(name, args) if name == "loc_param" && !self.loc_modified => {
                let [Expr::Word(param)] = args.as_slice() else {
                    return None;
                };
                self.facts.params.get(param)?.clone()
            }
            Expr::Call(name, args) if name == "~check_axis" => {
                if !self.base.supported.contains("check_axis") {
                    return None;
                }
                let [coord, loc, angle] = args.as_slice() else {
                    return None;
                };
                let (Val::Coord(coord), Val::Coord(loc), Val::Int(angle)) = (
                    self.value(coord, env)?,
                    self.value(loc, env)?,
                    self.value(angle, env)?,
                ) else {
                    return None;
                };
                Some(Val::Bool(check_axis(coord, loc, angle)))
            }
            Expr::Call(name, args) if name == "~check_axis_locactive" => {
                if !self.base.supported.contains("check_axis_locactive") {
                    return None;
                }
                let [coord] = args.as_slice() else {
                    return None;
                };
                let Val::Coord(coord) = self.value(coord, env)? else {
                    return None;
                };
                Some(Val::Bool(check_axis(coord, self.base.at, self.base.angle)))
            }
            _ => self.base.value(expr, env),
        }
    }

    fn condition(&mut self, expr: &Expr, env: &Env) -> Cond {
        match expr {
            Expr::Or(a, b) | Expr::And(a, b) => {
                let (a, b) = (self.condition(a, env), self.condition(b, env));
                if matches!(expr, Expr::Or(..)) {
                    match (a.value, b.value) {
                        (Some(true), Some(true)) => cheaper(a, b),
                        (Some(true), _) => a,
                        (_, Some(true)) => b,
                        (Some(false), Some(false)) => both(false, a, b),
                        _ => Cond::unknown(),
                    }
                } else {
                    match (a.value, b.value) {
                        (Some(false), Some(false)) => cheaper(a, b),
                        (Some(false), _) => a,
                        (_, Some(false)) => b,
                        (Some(true), Some(true)) => both(true, a, b),
                        _ => Cond::unknown(),
                    }
                }
            }
            Expr::Cmp(op, lhs, rhs) => {
                if self.entrance.is_some() {
                    if let Some(condition) = self.entrance_compare(*op, lhs, rhs, env) {
                        return condition;
                    }
                }
                let Some(right) = self.value(rhs, env) else {
                    return Cond::unknown();
                };
                let rewritten = match &right {
                    Val::Int(number) => Some(Expr::Num(*number)),
                    Val::Name(name) => Some(Expr::Word(name.clone())),
                    _ => None,
                };
                let gate = matches!(lhs.as_ref(), Expr::Word(name) if name.starts_with('%') || name == "map_members")
                    || matches!(lhs.as_ref(), Expr::Call(name, _) if matches!(name.as_str(), "stat" | "inv_total" | "inv_getobj"));
                if gate {
                    return rewritten
                        .map_or_else(Cond::unknown, |rhs| self.base.compare(*op, lhs, &rhs, env));
                }
                let Some(left) = self.value(lhs, env) else {
                    return Cond::unknown();
                };
                let value = match (&left, &right) {
                    (Val::Int(a), Val::Int(b)) => match op {
                        CmpOp::Eq => a == b,
                        CmpOp::Ne => a != b,
                        CmpOp::Lt => a < b,
                        CmpOp::Le => a <= b,
                        CmpOp::Gt => a > b,
                        CmpOp::Ge => a >= b,
                    },
                    (Val::Tool, Val::Name(name)) | (Val::Name(name), Val::Tool)
                        if name == "null" =>
                    {
                        let value = match op {
                            CmpOp::Eq => false,
                            CmpOp::Ne => true,
                            _ => return Cond::unknown(),
                        };
                        let Some((_, tool)) = self.tool else {
                            return Cond::unknown();
                        };
                        return Cond {
                            value: Some(value),
                            needs: tool_needs(tool),
                        };
                    }
                    (Val::Coord(a), Val::Coord(b)) => match op {
                        CmpOp::Eq => a == b,
                        CmpOp::Ne => a != b,
                        _ => return Cond::unknown(),
                    },
                    (Val::Bool(a), Val::Bool(b)) => match op {
                        CmpOp::Eq => a == b,
                        CmpOp::Ne => a != b,
                        _ => return Cond::unknown(),
                    },
                    (Val::Name(a), Val::Name(b)) => match op {
                        CmpOp::Eq => a == b,
                        CmpOp::Ne => a != b,
                        _ => return Cond::unknown(),
                    },
                    (Val::Loc(LocRef::Itself), Val::Name(name))
                    | (Val::Name(name), Val::Loc(LocRef::Itself)) => {
                        let Some(&id) = self.base.src.ids.get(name) else {
                            return Cond::unknown();
                        };
                        match op {
                            CmpOp::Eq => self.loc_id == id,
                            CmpOp::Ne => self.loc_id != id,
                            _ => return Cond::unknown(),
                        }
                    }
                    _ => return Cond::unknown(),
                };
                Cond::known(value)
            }
            _ => match self.value(expr, env) {
                Some(Val::Bool(value)) => Cond::known(value),
                _ => Cond::unknown(),
            },
        }
    }
}
pub(super) struct EntranceArgs<'a> {
    pub(super) src: &'a Sources,
    pub(super) positions: &'a HashMap<i32, Vec<Placement>>,
    pub(super) defs: &'a LocDefs,
    pub(super) graph: &'a mut TransportGraph,
    pub(super) collision: &'a WorldCollision,
    pub(super) skipped: &'a mut HashMap<&'static str, usize>,
    pub(super) observable: &'a ObservableGates,
    pub(super) audit: &'a mut VarpGateAudit,
}

/// Whether a forced walk takes a step the router refuses: into a loc
/// footprint or across a wall face.
fn forced_walk_crosses_barrier(
    collision: &WorldCollision,
    steps: &[(WorldTile, (i32, i32))],
) -> bool {
    steps
        .iter()
        .any(|&(from, delta)| !nav_planner::movement::step_ok(collision, from, delta))
}

struct EntranceInputs<'a> {
    args: EntranceArgs<'a>,
    facts: &'a Facts,
    proofs: &'a HashSet<String>,
    supported: &'a HashSet<String>,
    selectors: &'a HashMap<String, Vec<Tool>>,
    dialogue_procs: &'a HashSet<String>,
}

pub(super) struct MotionFacts {
    facts: Facts,
    proofs: HashSet<String>,
    supported: HashSet<String>,
    selectors: HashMap<String, Vec<Tool>>,
    dialogue_procs: HashSet<String>,
}

impl MotionFacts {
    pub(super) fn entrances(&self, args: EntranceArgs<'_>) {
        entrances::edges(EntranceInputs {
            args,
            facts: &self.facts,
            proofs: &self.proofs,
            supported: &self.supported,
            selectors: &self.selectors,
            dialogue_procs: &self.dialogue_procs,
        });
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Derivation needs movement sources, content indexes, collision, and audit outputs."
)]
pub(super) fn forced_move_edges(
    root: &Path,
    src: &Sources,
    ids: &HashMap<String, i32>,
    positions: &HashMap<i32, Vec<Placement>>,
    defs: &LocDefs,
    graph: &mut TransportGraph,
    collision: &WorldCollision,
    skipped: &mut HashMap<&'static str, usize>,
    observable: &ObservableGates,
    audit: &mut VarpGateAudit,
) -> MotionFacts {
    let facts = Facts::read(root, src);
    let proofs = movement_proofs(src);
    let supported = src.supported_procs();
    let dialogue_procs = dialogue_close_procs(root, src);
    let selectors: HashMap<_, _> = src
        .procs
        .iter()
        .filter_map(|(name, definitions)| {
            let [definition] = definitions.as_slice() else {
                return None;
            };
            Some((
                name.clone(),
                tool_selector(definition.block.as_ref()?, src, &facts)?,
            ))
        })
        .collect();
    let mut names: HashMap<i32, Vec<&str>> = HashMap::new();
    for (name, &id) in ids {
        names.entry(id).or_default().push(name);
    }
    let mut locs: Vec<_> = positions.keys().copied().collect();
    locs.sort_unstable();
    // Existing dedicated producers retain their explicitly supported classes.
    // Their edges are not duplicated by the newly inferred class producer.
    let covered: HashSet<_> = graph
        .edges
        .iter()
        .filter(|edge| edge.kind == TransportKind::AgilityShortcut)
        .map(|edge| (edge.loc_id, edge.option))
        .collect();
    for id in locs {
        let Some(Some(loc_facts)) = facts.locs.get(&id) else {
            continue;
        };
        let Some(def) = defs.loc(id) else {
            continue;
        };
        for option in 1..=5 {
            if covered.contains(&(id, option)) {
                continue;
            }
            let handlers: Vec<_> = names
                .get(&id)
                .into_iter()
                .flatten()
                .map(|name| Sources::one(&src.oplocs[(option - 1) as usize], name))
                .filter(|handler| !matches!(handler, Lookup::Missing))
                .collect();
            let handler = match handlers.as_slice() {
                [Lookup::Found(block)] => *block,
                [] => match loc_facts.category.as_ref().map(|category| {
                    Sources::one(&src.oplocs[(option - 1) as usize], &format!("_{category}"))
                }) {
                    Some(Lookup::Found(block)) => block,
                    Some(Lookup::Unusable) => {
                        bump(skipped, SKIP_FORCED_CONFLICT, 1);
                        continue;
                    }
                    _ => continue,
                },
                _ => {
                    bump(skipped, SKIP_FORCED_CONFLICT, 1);
                    continue;
                }
            };
            let calls = reachable_calls(handler, src);
            let member_path = src.has_member_reads(handler);
            if !calls.iter().any(|call| {
                matches!(
                    call.as_str(),
                    "~forcemove" | "~agility_exactmove" | "~agility_force_move" | "p_exactmove"
                )
            }) {
                continue;
            }
            let selector_names: Vec<_> = selectors
                .keys()
                .filter(|name| calls.contains(&format!("~{name}")))
                .collect();
            if selector_names.len() > 1 {
                bump(skipped, SKIP_FORCED_UNPROVEN, 1);
                continue;
            }
            let choices: Vec<_> = match selector_names.as_slice() {
                [name] => selectors[*name]
                    .iter()
                    .map(|&tool| Some((name.as_str(), tool)))
                    .collect(),
                _ => vec![None],
            };
            let before = graph.edges.len();
            let mut proven = false;
            for placement in &positions[&id] {
                if !matches!(placement.shape, 10 | 11 | 22) {
                    continue;
                }
                let at = WorldTile {
                    x: placement.x,
                    z: placement.z,
                    level: placement.level,
                };
                let Some(approach) = LocApproach::from_loc_def(
                    def.width,
                    def.length,
                    placement.angle,
                    def.force_approach,
                ) else {
                    continue;
                };
                for x in at.x - 1..=at.x + i32::from(approach.width) {
                    for z in at.z - 1..=at.z + i32::from(approach.length) {
                        let stand = WorldTile {
                            x,
                            z,
                            level: at.level,
                        };
                        if !collision.standable(stand)
                            || !approach.can_operate(
                                at,
                                stand,
                                collision.walkable_word(x, z, stand.level) as i32,
                            )
                        {
                            continue;
                        }
                        for &tool in &choices {
                            let mut motion = Motion {
                                base: Eval {
                                    src,
                                    supported: &supported,
                                    at,
                                    stand: Some(stand),
                                    angle: placement.angle,
                                    needs: Needs::default(),
                                    relative_landing_safe: false,
                                    jumps: 0,
                                },
                                facts: loc_facts,
                                proofs: &proofs,
                                selectors: &selectors,
                                dialogue_procs: &dialogue_procs,
                                tool,
                                here: stand,
                                loc_id: id,
                                loc_modified: false,
                                shape: placement.shape,
                                moved: false,
                                ticks: 1,
                                gate_read: false,
                                entry_modal_closed: false,
                                dialogue_close_pending: false,
                                dialogue_close_allowed: false,
                                entrance: None,
                                returned: None,
                                value_query: false,
                                timer: None,
                                obstacle: None,
                                steps: Vec::new(),
                            };
                            let mut env = Env::new();
                            if motion.run(&handler.body, &mut env) == End::Refused
                                || !motion.moved
                                || motion.here == stand
                                || !collision.standable(motion.here)
                            {
                                continue;
                            }
                            let gated = motion.gate_read && has_requirement(&motion.base.needs);
                            // Ungated evidence is useful only when a supported,
                            // straight-line forced walk crosses a barrier that
                            // ordinary route expansion cannot cross.
                            if !gated
                                && (tool.is_some()
                                    || !motion.straight_line(&handler.body)
                                    || !forced_walk_crosses_barrier(collision, &motion.steps))
                            {
                                continue;
                            }
                            let needs = motion.base.needs;
                            let mut edge = gated_edge(
                                TransportKind::AgilityShortcut,
                                id,
                                at,
                                motion.here,
                                needs,
                            );
                            edge.takeoff = Some(stand);
                            edge.option = option;
                            edge.ticks = motion.ticks;
                            proven = true;
                            if observable.admit_edge(graph, edge, audit) && member_path {
                                audit
                                    .record_member_path(graph.edges.last().expect("admitted edge"));
                            }
                        }
                    }
                }
            }
            if !proven {
                bump(skipped, SKIP_FORCED_UNPROVEN, 1);
            } else if graph.edges.len() == before {
                bump(skipped, SKIP_FORCED_UNOBSERVABLE, 1);
            }
        }
    }
    MotionFacts {
        facts,
        proofs,
        supported,
        selectors,
        dialogue_procs,
    }
}
