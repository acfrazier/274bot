//! Dialogue analysis: which procs open a provably-safe dialogue interface,
//! and which IF_CLOSE handlers those procs need before motion may continue.
use super::super::super::rs2_syntax::ArithmeticOp;
use super::*;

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

fn record_interface(name: &str, effects: &mut DialogueEffects) -> bool {
    let valid = !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    if valid {
        effects.interfaces.insert(name.to_owned());
    }
    valid
}

fn dialogue_interface(arg: &Expr, locals: &DialogueLocals, effects: &mut DialogueEffects) -> bool {
    match arg {
        Expr::Word(name) if name.starts_with('$') => {
            if locals.dynamic.contains(name) {
                return false;
            }
            let Some(values) = locals.values.get(name) else {
                return false;
            };
            !values.is_empty() && values.iter().all(|value| record_interface(value, effects))
        }
        Expr::Word(name) if name != "null" => record_interface(name, effects),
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
        let locals = block_dialogue_locals(block);
        let mut scan = DialogueScan {
            src,
            locals: &locals,
            cache,
            visiting,
            depth,
            effects: &mut effects,
            split_initialized: false,
            zero_pages: HashSet::new(),
            page_counts: HashSet::new(),
            loops: 0,
        };
        scan.run(&block.body)
    });
    visiting.remove(name);
    let result = valid.then_some(effects);
    cache.insert(name.to_owned(), result.clone());
    result
}

fn block_dialogue_locals(block: &Block) -> DialogueLocals {
    let mut locals = DialogueLocals::default();
    for param in &block.params {
        if param.starts_with('$') {
            locals.dynamic.insert(param.clone());
        }
    }
    collect_dialogue_locals(&block.body, &mut locals);
    locals
}

struct DialogueScan<'a> {
    src: &'a Sources,
    locals: &'a DialogueLocals,
    cache: &'a mut HashMap<String, Option<DialogueEffects>>,
    visiting: &'a mut HashSet<String>,
    depth: usize,
    effects: &'a mut DialogueEffects,
    split_initialized: bool,
    zero_pages: HashSet<String>,
    page_counts: HashSet<String>,
    loops: usize,
}

impl DialogueScan<'_> {
    fn statement(&mut self, stmt: &Stmt) -> bool {
        let mut walk = DialogueWalk {
            src: self.src,
            locals: self.locals,
            cache: self.cache,
            visiting: self.visiting,
            depth: self.depth,
            effects: self.effects,
        };
        walk.statement(stmt)
    }

    fn run(&mut self, body: &[Stmt]) -> bool {
        for stmt in body {
            if !self.statement_step(stmt) {
                return false;
            }
        }
        true
    }

    fn statement_step(&mut self, stmt: &Stmt) -> bool {
        match stmt {
            Stmt::Call(name, _) if name == "split_init" => {
                if !self.statement(stmt) {
                    return false;
                }
                self.split_initialized = true;
                true
            }
            Stmt::Def(name, Some(Expr::Num(0))) => {
                self.zero_pages.insert(name.clone());
                true
            }
            Stmt::Def(name, Some(Expr::Word(value))) if value == "split_pagecount" => {
                self.page_counts.insert(name.clone());
                true
            }
            Stmt::Def(name, Some(Expr::Call(call, args)))
                if call == "split_pagecount" && args.is_empty() =>
            {
                self.page_counts.insert(name.clone());
                true
            }
            Stmt::While(test, body) => self.page_body(body, test),
            _ => self.statement(stmt),
        }
    }

    fn page_body(&mut self, body: &[Stmt], test: &Expr) -> bool {
        self.loops += 1;
        let Some((page, total)) = dialogue_page_loop(test, body) else {
            return false;
        };
        if self.loops != 1
            || !self.split_initialized
            || !self.zero_pages.contains(page.as_str())
            || !self.page_counts.contains(total.as_str())
        {
            return false;
        }
        let (opened, paused) = (self.effects.opened, self.effects.paused);
        for stmt in body {
            if !self.statement(stmt) {
                return false;
            }
        }
        self.effects.opened != opened && self.effects.paused != paused
    }
}

fn dialogue_page_loop(test: &Expr, body: &[Stmt]) -> Option<(String, String)> {
    let (page, total) = page_loop_names(test)?;
    let [prefix @ .., Stmt::Assign(names, Expr::Call(calc, args))] = body else {
        return None;
    };
    let [Expr::Arithmetic(ArithmeticOp::Add, current, increment)] = args.as_slice() else {
        return None;
    };
    let vars = LoopVars { page, total };
    if !page_loop_increment_ok(
        names.as_slice(),
        &vars,
        calc,
        current.as_ref(),
        increment.as_ref(),
        prefix,
    ) {
        return None;
    }
    Some((page.to_owned(), total.to_owned()))
}

fn page_loop_names(test: &Expr) -> Option<(&str, &str)> {
    let Expr::Cmp(CmpOp::Lt, page, total) = test else {
        return None;
    };
    let (Expr::Word(page), Expr::Word(total)) = (page.as_ref(), total.as_ref()) else {
        return None;
    };
    if !page.starts_with('$') || !total.starts_with('$') || page == total {
        return None;
    }
    Some((page, total))
}

struct LoopVars<'a> {
    page: &'a str,
    total: &'a str,
}

fn page_loop_increment_ok(
    names: &[String],
    vars: &LoopVars<'_>,
    calc: &str,
    current: &Expr,
    increment: &Expr,
    prefix: &[Stmt],
) -> bool {
    matches!(names, [name] if name == vars.page)
        && calc == "calc"
        && matches!(current, Expr::Word(name) if name == vars.page)
        && matches!(increment, Expr::Num(1))
        && !prefix.iter().any(|stmt| {
            writes_dialogue_local(stmt, vars.page) || writes_dialogue_local(stmt, vars.total)
        })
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

struct DialogueWalk<'a> {
    src: &'a Sources,
    locals: &'a DialogueLocals,
    cache: &'a mut HashMap<String, Option<DialogueEffects>>,
    visiting: &'a mut HashSet<String>,
    depth: usize,
    effects: &'a mut DialogueEffects,
}

impl DialogueWalk<'_> {
    fn expr(&mut self, expr: &Expr) -> bool {
        dialogue_expr(
            self.src,
            expr,
            self.cache,
            self.visiting,
            self.depth,
            self.effects,
        )
    }

    fn call_reference(&mut self, call: &str) -> bool {
        dialogue_call_reference(
            self.src,
            call,
            self.cache,
            self.visiting,
            self.depth,
            self.effects,
        )
    }

    fn all_exprs(&mut self, args: &[Expr]) -> bool {
        args.iter().all(|arg| self.expr(arg))
    }

    fn all_statements(&mut self, body: &[Stmt]) -> bool {
        body.iter().all(|stmt| self.statement(stmt))
    }

    fn statement(&mut self, stmt: &Stmt) -> bool {
        match stmt {
            Stmt::If(arms, other) => self.if_statement(arms, other),
            Stmt::Block(body) => self.all_statements(body),
            Stmt::Return(calls) => calls.is_empty(),
            Stmt::ReturnValue(value) => self.expr(value),
            Stmt::Def(name, value) => {
                name.starts_with('$') && value.as_ref().is_none_or(|value| self.expr(value))
            }
            Stmt::Assign(names, value) => {
                !names.is_empty()
                    && names.iter().all(|name| name.starts_with('$'))
                    && self.expr(value)
            }
            Stmt::Call(name, args) => self.call_arm(name, args),
            _ => false,
        }
    }

    fn call_arm(&mut self, name: &str, args: &[Expr]) -> bool {
        if name.starts_with('~') {
            return self.all_exprs(args) && self.call_reference(name);
        }
        match name {
            "if_openchat" => self.openchat(args),
            "p_pausebutton" if args.is_empty() => {
                self.effects.paused = self.effects.paused.saturating_add(1);
                true
            }
            "split_init" if args.len() == 4 => self.all_exprs(args),
            "if_setnpchead" | "if_setanim" | "if_settext" if !args.is_empty() => {
                self.all_exprs(args)
            }
            "facesquare" => matches!(args, [Expr::Word(name)] if name == "npc_coord"),
            "npc_setmode" => {
                matches!(args, [Expr::Word(name)] if name == "playerfaceclose")
            }
            _ => false,
        }
    }

    fn if_statement(&mut self, arms: &[(Expr, Vec<Stmt>)], other: &Option<Vec<Stmt>>) -> bool {
        arms.iter()
            .all(|(test, body)| self.expr(test) && self.all_statements(body))
            && other
                .as_deref()
                .is_none_or(|body| self.all_statements(body))
    }

    fn openchat(&mut self, args: &[Expr]) -> bool {
        let [arg] = args else {
            return false;
        };
        if !dialogue_interface(arg, self.locals, self.effects) {
            return false;
        }
        self.effects.opened = self.effects.opened.saturating_add(1);
        true
    }
}

fn dialogue_candidate(body: &[Stmt]) -> bool {
    body.iter().any(candidate_stmt)
}

fn candidate_stmt(stmt: &Stmt) -> bool {
    match stmt {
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
    }
}

pub(super) fn dialogue_close_procs(root: &Path, src: &Sources) -> HashSet<String> {
    let (close_handlers, global_close, parseable) = scan_close_handlers(root);
    if !parseable {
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
        if global_close || !close_supported(&effects, &close_handlers) {
            continue;
        }
        supported.insert(name.clone());
    }
    supported
}

struct CloseScan {
    handlers: HashSet<String>,
    global_close: bool,
    parseable: bool,
}

impl CloseScan {
    fn new() -> Self {
        Self {
            handlers: HashSet::new(),
            global_close: false,
            parseable: true,
        }
    }

    fn text(&mut self, text: &str) {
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
            self.parseable = false;
        }
        for (kind, name, _, _) in blocks {
            if kind.eq_ignore_ascii_case("if_close") {
                if name.is_empty() {
                    self.global_close = true;
                }
                self.handlers.insert(name);
            }
        }
    }
}

fn scan_close_handlers(root: &Path) -> (HashSet<String>, bool, bool) {
    let mut scan = CloseScan::new();
    let complete = visit_rs2(&root.join("scripts"), &mut |text| scan.text(text));
    if !complete {
        scan.parseable = false;
    }
    (scan.handlers, scan.global_close, scan.parseable)
}

fn close_supported(effects: &DialogueEffects, close_handlers: &HashSet<String>) -> bool {
    effects.opened != 0
        && effects.paused != 0
        && !effects.interfaces.is_empty()
        && !effects
            .interfaces
            .iter()
            .any(|interface| handler_conflicts(interface, close_handlers))
}

fn handler_conflicts(interface: &String, close_handlers: &HashSet<String>) -> bool {
    close_handlers.iter().any(|handler| {
        handler == interface
            || handler.as_str().contains(interface.as_str())
            || interface.as_str().contains(handler.as_str())
    })
}
