//! WORLD membership (`map_members`) gates read from the content handler
//! each packed edge runs.
//!
//! Every loc, NPC and held-obj edge names the op it uses (`kind`, `loc_id`,
//! `option`). The engine runs the first of `[<op>,<name>]`,
//! `[<op>,_<category>]` and the global `[<op>,_]` that exists
//! (`ScriptProvider.getByTrigger`: type, category, global), and that
//! handler is the edge's source. Its *leading path* is its first statement,
//! followed through the label when that statement is an unconditional
//! `@label` jump, and so on. [`apply_members_guards`] sets `members_req` on
//! every edge whose leading path is the F2P refusal
//! `if (map_members = ^false …) { …; return; }`. A refusal anywhere else (a
//! `@multiN` option, a queue, a label inside a conditional, a later
//! statement) does not gate every use of the op, so the pass leaves it to
//! the check. Producers whose gate has another shape (a positive
//! `map_members = ^true` arm, a stage-door path, the spell table's
//! `members` column) set the flag themselves.
//!
//! [`require_members_guards`] is the bake's two-way check. A free edge
//! whose source (with every label, choice and queue it may continue into)
//! reads `map_members` fails, unless that handler is listed in
//! [`NON_GATE_READS`]. A members edge whose leading path does not refuse
//! fails too, unless its source path carries a read in a handler listed in
//! [`MEMBERS_ARMS`].

use super::*;

/// Handlers whose `map_members` reads do not gate the transport an edge
/// takes: `(op, handler, why)`.
const NON_GATE_READS: &[(&str, &str, &str)] = &[
    (
        "opnpc1",
        "_sailor",
        "Captain Tobias' clue-scroll reward; the Karamja sail dialogue follows on every world",
    ),
    (
        "oploc1",
        "whistledoor",
        "spawns magic whistles; the door opens on every world",
    ),
    (
        "oploc1",
        "guidordoor",
        "refuses entering only; leaving returns through the door before this check",
    ),
];

/// Handlers with a members gate that is not their edge's leading refusal,
/// set by the producer that reads them: `(op, handler, why)`. A members edge
/// whose leading path does not refuse passes the check only when one of
/// these handlers reads `map_members` on its source path.
const MEMBERS_ARMS: &[(&str, &str, &str)] = &[
    (
        "opnpc1",
        "gnomepilot",
        "only this members arm opens the glider menu (gliders.rs)",
    ),
    (
        "oploc1",
        "zanarisdoor",
        "only this members arm teleports into Zanaris (zanaris.rs)",
    ),
    (
        "label",
        "spirit_tree_tele",
        "every spirit-tree ride jumps here after its quest check and menu (spirit_trees.rs)",
    ),
];

/// Calls whose first argument names the `[queue,<name>]` block they run.
const QUEUE_CALLS: [&str; 4] = ["queue(", "longqueue(", "strongqueue(", "weakqueue("];

/// The `map_members` facts of one handler block.
#[derive(Debug, Default)]
struct Handler {
    /// The first statement refuses every F2P player and returns.
    refuses_f2p: bool,
    /// The first statement is the unconditional jump `@<label>…;`.
    lead_jump: Option<String>,
    /// Normalized statements that read `map_members`.
    reads: Vec<String>,
    /// Every `[label,…]` / `[queue,…]` block this body may continue into.
    jumps: Vec<(&'static str, String)>,
}

/// Every content handler, with the names and categories the engine resolves
/// an edge's op through.
pub(super) struct MembersGuards {
    handlers: HashMap<(String, String), Handler>,
    locs: HashMap<i32, String>,
    npcs: HashMap<i32, String>,
    objs: HashMap<i32, String>,
    categories: HashMap<(&'static str, String), String>,
}

impl MembersGuards {
    pub(super) fn from_content(content_root: &Path) -> Self {
        let mut handlers: HashMap<(String, String), Handler> = HashMap::new();
        visit_rs2(&content_root.join("scripts"), &mut |text| {
            for (op, name, body) in handler_blocks(text) {
                let facts = handler_facts(&body);
                let slot = handlers.entry((op, name)).or_default();
                slot.refuses_f2p |= facts.refuses_f2p;
                slot.lead_jump = slot.lead_jump.take().or(facts.lead_jump);
                slot.reads.extend(facts.reads);
                slot.jumps.extend(facts.jumps);
            }
        });
        let mut categories = HashMap::new();
        for ext in ["loc", "npc", "obj"] {
            visit_configs(&content_root.join("scripts"), ext, &mut |text| {
                Self::collect_config_categories(text, ext, &mut categories);
            });
        }
        Self {
            handlers,
            locs: Self::invert_pack(content_root, "loc.pack"),
            npcs: Self::invert_pack(content_root, "npc.pack"),
            objs: Self::invert_pack(content_root, "obj.pack"),
            categories,
        }
    }

    /// A pack's `name → id` rows inverted to `id → name`.
    fn invert_pack(content_root: &Path, file: &str) -> HashMap<i32, String> {
        pack_ids_by_name(content_root, file)
            .into_iter()
            .map(|(name, id)| (id, name))
            .collect()
    }

    /// Record each config block's `category=` value under its `(ext, name)` key;
    /// the first value a block declares wins.
    fn collect_config_categories(
        text: &str,
        ext: &'static str,
        categories: &mut HashMap<(&'static str, String), String>,
    ) {
        let mut cur: Option<&str> = None;
        for line in text.lines() {
            if let Some(name) = config_header(line.trim()) {
                cur = Some(name);
            } else if let (Some(name), Some(cat)) = (cur, line.trim().strip_prefix("category=")) {
                categories
                    .entry((ext, name.to_string()))
                    .or_insert_with(|| cat.trim().to_string());
            }
        }
    }

    /// The handler keys the engine tries for `edge`'s op, as `(op, name)`,
    /// in `ScriptProvider.getByTrigger` order: the type (its pack name,
    /// then the `loc_N`/`npc_N`/`obj_N` spelling of the same id), the
    /// category `_<category>`, then the global `_`. `None` for a spell
    /// teleport (the spell table, not a handler) and the never-packed
    /// essence exit.
    fn candidates(&self, edge: &TransportEdge) -> Option<Vec<(String, String)>> {
        let (config, op, id_names, alias) = match edge.kind {
            TransportKind::Boat | TransportKind::Npc | TransportKind::Glider => (
                "npc",
                format!("opnpc{}", edge.option),
                &self.npcs,
                format!("npc_{}", edge.loc_id),
            ),
            TransportKind::Teleport if edge.loc_id == 0 => return None,
            TransportKind::Teleport => (
                "obj",
                format!("opheld{}", edge.option),
                &self.objs,
                format!("obj_{}", edge.loc_id),
            ),
            TransportKind::EssenceExit => return None,
            _ => (
                "loc",
                if edge.option == 0 {
                    "oplocu".to_string()
                } else {
                    format!("oploc{}", edge.option)
                },
                &self.locs,
                format!("loc_{}", edge.loc_id),
            ),
        };
        let names: Vec<&str> = id_names
            .get(&edge.loc_id)
            .map(String::as_str)
            .into_iter()
            .chain([alias.as_str()])
            .collect();
        let category = names
            .iter()
            .find_map(|name| self.categories.get(&(config, name.to_string())))
            .map(|cat| format!("_{cat}"));
        Some(
            names
                .into_iter()
                .map(str::to_string)
                .chain(category)
                .chain(["_".to_string()])
                .map(|name| (op.clone(), name))
                .collect(),
        )
    }

    /// The first of `candidates` that exists: the handler the engine runs.
    fn resolve(&self, candidates: &[(String, String)]) -> Option<(String, String)> {
        candidates
            .iter()
            .find(|key| self.handlers.contains_key(*key))
            .cloned()
    }

    /// The handler and every label/queue block it may continue into, on
    /// any branch: the completeness scan's reach.
    fn reached(&self, source: (String, String)) -> Vec<(&(String, String), &Handler)> {
        let mut seen = HashSet::new();
        let mut pending = vec![source];
        let mut out = Vec::new();
        while let Some(key) = pending.pop() {
            let Some((key, handler)) = self.handlers.get_key_value(&key) else {
                continue;
            };
            if !seen.insert(key) {
                continue;
            }
            pending.extend(
                handler
                    .jumps
                    .iter()
                    .map(|(op, name)| (op.to_string(), name.clone())),
            );
            out.push((key, handler));
        }
        out
    }

    /// Whether the leading path from `source` (its first statement, through
    /// a chain of unconditional leading `@label` jumps) is the F2P refusal.
    fn leading_refusal(&self, source: &(String, String)) -> bool {
        let mut seen = HashSet::new();
        let mut key = source.clone();
        while let Some(handler) = self.handlers.get(&key) {
            if handler.refuses_f2p {
                return true;
            }
            let Some(label) = &handler.lead_jump else {
                return false;
            };
            if !seen.insert(key) {
                return false;
            }
            key = ("label".to_string(), label.clone());
        }
        false
    }

    /// Whether the edge's source refuses every F2P player before it moves.
    fn refuses_f2p(&self, edge: &TransportEdge) -> bool {
        self.candidates(edge)
            .and_then(|candidates| self.resolve(&candidates))
            .is_some_and(|source| self.leading_refusal(&source))
    }
}

/// Set `members_req` on every edge (and held-obj teleport) whose source
/// handler's leading path is the F2P refusal.
pub(super) fn apply_members_guards(guards: &MembersGuards, graph: &mut TransportGraph) {
    for edge in graph.edges.iter_mut().chain(graph.teleports.iter_mut()) {
        if !edge.members_req && guards.refuses_f2p(edge) {
            edge.members_req = true;
        }
    }
}

/// Bake-time check of every packed edge's `members_req` against its
/// source. A free edge whose source handler (or any label/choice/queue it
/// may continue into) reads `map_members` fails, unless the handler is a
/// [`NON_GATE_READS`] entry. A members edge whose leading path does not
/// refuse F2P fails, unless a [`MEMBERS_ARMS`] handler read lies on its
/// source path. Every members spell in `magic_spells.dbrow` must pack
/// `members_req`, and every loc, NPC and held-obj edge must resolve to a
/// handler.
pub(crate) fn require_members_guards(
    content_root: &Path,
    graph: &TransportGraph,
    audit: &VarpGateAudit,
) -> Result<(), String> {
    let guards = MembersGuards::from_content(content_root);
    let mut errors = Vec::new();
    for edge in graph.edges.iter().chain(&graph.teleports) {
        let Some(candidates) = guards.candidates(edge) else {
            continue;
        };
        let Some(source) = guards.resolve(&candidates) else {
            errors.push(unresolved_source_error(edge, &candidates));
            continue;
        };
        // The shared source interpreter proves directional paths as well as
        // leading guards. Its witness is exact-edge-bound and was recorded
        // only after observable gate conversion, never guessed from an op name.
        if audit.proves_member_path(edge) {
            continue;
        }
        if edge.members_req {
            errors.extend(members_edge_error(&guards, edge, &source));
        } else {
            errors.extend(free_edge_errors(&guards, edge, &source));
        }
    }
    for to in members_spell_landings(content_root) {
        if graph
            .teleports
            .iter()
            .any(|e| e.loc_id == 0 && e.to == to && !e.members_req)
        {
            errors.push(format!(
                "members spell teleport to {to:?} packs members_req=false"
            ));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} transport edge(s) ignore their source map_members guard:\n  {}",
            errors.len(),
            errors.join("\n  ")
        ))
    }
}

/// The error for an edge whose candidate handler keys resolve to no source.
fn unresolved_source_error(edge: &TransportEdge, candidates: &[(String, String)]) -> String {
    let tried: Vec<String> = candidates
        .iter()
        .map(|(op, name)| format!("[{op},{name}]"))
        .collect();
    format!(
        "{:?} {} op{} at {:?} has no source handler (tried {})",
        edge.kind,
        edge.loc_id,
        edge.option,
        edge.at,
        tried.join(", ")
    )
}

/// The error for a members edge whose leading path does not refuse F2P, unless a
/// members-arm handler read lies on its source path.
fn members_edge_error(
    guards: &MembersGuards,
    edge: &TransportEdge,
    source: &(String, String),
) -> Option<String> {
    let reached = guards.reached(source.clone());
    let members_arm = reached
        .iter()
        .any(|((op, name), handler)| reads_members_arm(op, name, handler));
    if members_arm || guards.leading_refusal(source) {
        return None;
    }
    Some(format!(
        "{:?} {} op{} at {:?} packs members_req=true but the leading path of [{},{}] does not refuse F2P",
        edge.kind, edge.loc_id, edge.option, edge.at, source.0, source.1
    ))
}

/// Whether a handler reads `map_members` and is one of the [`MEMBERS_ARMS`].
fn reads_members_arm(op: &str, name: &str, handler: &Handler) -> bool {
    !handler.reads.is_empty() && MEMBERS_ARMS.iter().any(|(o, n, _)| *o == op && *n == name)
}

/// The errors for a free edge whose source path reaches a `map_members` read or
/// an F2P refusal, unless the handler is a [`NON_GATE_READS`] entry.
fn free_edge_errors(
    guards: &MembersGuards,
    edge: &TransportEdge,
    source: &(String, String),
) -> Vec<String> {
    let mut errors = Vec::new();
    for ((op, name), handler) in guards.reached(source.clone()) {
        let gate = handler.refuses_f2p.then_some("an F2P refusal");
        let exempt = NON_GATE_READS.iter().any(|(o, n, _)| o == op && n == name);
        let read = if exempt { None } else { handler.reads.first() };
        if let Some(what) = gate.or(read.map(String::as_str)) {
            errors.push(format!(
                "{:?} {} op{} at {:?} packs members_req=false but [{},{}] (via [{},{}]) reads map_members: {what}",
                edge.kind, edge.loc_id, edge.option, edge.at, op, name, source.0, source.1
            ));
        }
    }
    errors
}

/// Landings of the `magic_spell_teleport_*` rows declaring
/// `data=members,true` (the column `check_spell_requirements` refuses on an
/// F2P world).
pub(super) fn members_spell_landings(content_root: &Path) -> Vec<WorldTile> {
    let Ok(text) = fs::read_to_string(content_root.join(MAGIC_SPELLS_DBROW)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut cur: Option<(bool, Option<WorldTile>)> = None;
    let mut flush = |cur: Option<(bool, Option<WorldTile>)>| {
        if let Some((true, Some(to))) = cur {
            out.push(to);
        }
    };
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(name) = dbrow_block(line) {
            flush(cur.take());
            cur = name
                .starts_with("magic_spell_teleport_")
                .then_some((false, None));
            continue;
        }
        let Some((members, to)) = &mut cur else {
            continue;
        };
        if let Some(rest) = line.strip_prefix("data=members,") {
            *members = rest.trim() == "true";
        } else if let Some(rest) = line.strip_prefix("data=tele_coord,") {
            *to = coord_literal(rest.trim()).map(|(level, x, z)| WorldTile { x, z, level });
        }
    }
    flush(cur);
    out
}

/// `[<op>,<name>]` blocks of a script text → `(op, name, body)`. Unlike
/// [`script_blocks`], a header may carry a same-line body
/// (`[opheld4,amulet_of_glory_4] @amulet_of_glory_interface(…);`) or a
/// parameter list (`[proc,name](int $x)`), and every header ends the
/// previous block.
fn handler_blocks(text: &str) -> Vec<(String, String, String)> {
    super::script_text::collect_script_blocks(text, |raw| {
        let line = raw.trim();
        let Some(header) = super::script_text::parse_script_header(
            line,
            super::script_text::ScriptHeaderStyle::Exact,
        ) else {
            return super::script_text::ScriptBlockLine::Body(line);
        };
        let inline = if header.tail.trim_start().starts_with('(') {
            ""
        } else {
            header.tail
        };
        super::script_text::ScriptBlockLine::Header {
            value: (header.kind.to_string(), header.name.to_string()),
            inline_body: Some(inline),
            inline_body_newline: true,
            keep: true,
        }
    })
    .into_iter()
    .map(|((kind, name), body)| (kind, name, body))
    .collect()
}

fn is_word(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn handler_facts(body: &str) -> Handler {
    let code = super::rs2_syntax::strip_block_comments(body);
    let statements = top_level_statements(&code);
    let first = statements.first().map(String::as_str);
    let refuses_f2p = first
        .and_then(if_head_and_arm)
        .is_some_and(|(head, arm)| refusal_head(&head) && refusal_arm(&arm));
    let lead_jump = first.and_then(label_jump);
    let reads = code
        .lines()
        .map(strip_line_comment)
        .filter(|line| line.contains("map_members"))
        .map(without_whitespace)
        .collect();
    let calls = strip_strings(&code);
    let mut jumps: Vec<(&'static str, String)> = body_labels(&calls)
        .into_iter()
        .map(|name| ("label", name))
        .collect();
    jumps.extend(multi_choice_labels(&calls));
    jumps.extend(queue_jumps(&calls));
    Handler {
        refuses_f2p,
        lead_jump,
        reads,
        jumps,
    }
}

/// The line with all whitespace removed.
fn without_whitespace(line: &str) -> String {
    line.chars().filter(|c| !c.is_whitespace()).collect()
}

/// The code of one source line before any `//` comment.
fn strip_line_comment(raw: &str) -> &str {
    match raw.split_once("//") {
        Some((code, _)) => code,
        None => raw,
    }
}

/// Whether a string starts with an ASCII letter.
fn starts_alphabetic(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
}

/// The `("label", name)` jumps of every `@multi…(…)` choice's bare label
/// arguments: `@multi2("…", label_a, "…", label_b)` continues at each label.
fn multi_choice_labels(calls: &str) -> Vec<(&'static str, String)> {
    let mut jumps = Vec::new();
    for (at, _) in calls.match_indices("@multi") {
        let Some(open) = calls[at..].find('(').map(|i| at + i + 1) else {
            continue;
        };
        let args = calls[open..].split(')').next().unwrap_or("");
        jumps.extend(
            args.split(',')
                .map(str::trim)
                .filter(|arg| is_word(arg) && starts_alphabetic(arg))
                .map(|arg| ("label", arg.to_string())),
        );
    }
    jumps
}

/// The `("queue", name)` jumps of every queue call not preceded by a word
/// character.
fn queue_jumps(calls: &str) -> Vec<(&'static str, String)> {
    let mut jumps = Vec::new();
    for call in QUEUE_CALLS {
        for (at, _) in calls.match_indices(call) {
            let preceded_by_word = calls[..at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            let name: String = calls[at + call.len()..]
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !preceded_by_word && !name.is_empty() {
                jumps.push(("queue", name));
            }
        }
    }
    jumps
}

/// `@name;` or `@name(…);` as a whole statement → `name`.
fn label_jump(stmt: &str) -> Option<String> {
    let rest = stmt.strip_prefix('@')?;
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let (name, args) = rest.split_at(end);
    let args = args.trim_start();
    (!name.is_empty() && (args == ";" || (args.starts_with('(') && args.ends_with(");"))))
        .then(|| name.to_string())
}

/// `map_members = ^false`, alone or OR-joined with other terms: every F2P
/// player takes the arm.
fn refusal_head(head: &str) -> bool {
    let flat: String = head.chars().filter(|c| !c.is_whitespace()).collect();
    let mut depth = 0i32;
    let mut terms = vec![String::new()];
    for c in flat.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            '&' if depth == 0 => return false,
            '|' if depth == 0 => {
                terms.push(String::new());
                continue;
            }
            _ => {}
        }
        terms.last_mut().expect("one term").push(c);
    }
    terms.iter().any(|term| term == "map_members=^false")
}

/// The arm ends the handler: its last statement is `return;`.
fn refusal_arm(arm: &str) -> bool {
    normalized_body(arm).ends_with("return;}")
}

/// Code with `"…"` string literals blanked, so colour tags such as
/// `@blu@` are not read as label jumps.
fn strip_strings(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut escaped = false;
    for c in text.chars() {
        if in_string {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_string = false,
                (false, _) => {}
            }
            continue;
        }
        if c == '"' {
            in_string = true;
        }
        out.push(c);
    }
    out
}
