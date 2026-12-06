use super::*;

/// Teleport edges (the any-tile layer): the seven spell teleports from
/// `skill_magic/configs/magic_spells.dbrow` plus the jewellery rub
/// teleports from `general/scripts/enchanted_jewellry/*.rs2`, all into
/// [`TransportGraph::teleports`] — never `edges`/`at`, so the default
/// [`nav_planner::router::find`] never sees them.
pub(super) fn teleport_edges(
    content_root: &Path,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
) {
    match load_wilderness_rules(content_root) {
        Ok(rules) => graph.wilderness = rules,
        Err(_) => {
            // Present-but-unparseable: do not emit an uncapped teleport layer.
            bump(skipped, SKIP_WILDERNESS_RULES, 1);
            return;
        }
    }
    let objs = obj_ids_by_name(content_root);
    match spell_teleport_cap(content_root) {
        Ok(spell_cap) => spell_teleports(content_root, &objs, graph, skipped, spell_cap),
        Err(_) => bump(skipped, SKIP_TELEPORT_WILDY_CAP, 1),
    }
    jewellery_teleports(content_root, &objs, graph, skipped);
}

/// The spell table every spell teleport is read from.
pub(super) const MAGIC_SPELLS_DBROW: &str = "scripts/skill_magic/configs/magic_spells.dbrow";

/// Spell teleports from `skill_magic/configs/magic_spells.dbrow`: each
/// `[magic_spell_teleport_*]` block declares `data=levelrequired,N`,
/// `data=runesrequired,<rune>,<count>[,<rune>,<count>]` (rune names
/// resolved through `pack/obj.pack`), `data=members,<bool>` and
/// `data=tele_coord,<coord>` (absolute). Requirement = the magic level
/// (`skill_req`) plus the runes (`consumed_req`), and a members world when the
/// row is `members,true` (`check_spell_requirements` refuses that column on
/// an F2P world). Ticks = [`SPELL_TELEPORT_TICKS`].
pub(super) fn spell_teleports(
    content_root: &Path,
    objs: &HashMap<String, i32>,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
    wildy_cap: Option<i32>,
) {
    let Ok(text) = fs::read_to_string(content_root.join(MAGIC_SPELLS_DBROW)) else {
        return;
    };
    let mut cur: Option<SpellTeleportBlock> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(name) = dbrow_block(line) {
            if let Some(block) = cur.take() {
                push_spell_teleport(objs, graph, skipped, block, wildy_cap);
            }
            cur = name
                .starts_with("magic_spell_teleport_")
                .then(SpellTeleportBlock::default);
            continue;
        }
        let Some(block) = &mut cur else {
            continue;
        };
        apply_spell_line(block, line);
    }
    if let Some(block) = cur.take() {
        push_spell_teleport(objs, graph, skipped, block, wildy_cap);
    }
}

/// Apply one trimmed `dbrow` line to its spell teleport block.
fn apply_spell_line(block: &mut SpellTeleportBlock, line: &str) {
    if let Some(rest) = line.strip_prefix("data=levelrequired,") {
        block.level = rest.trim().parse().ok();
    }
    if let Some(rest) = line.strip_prefix("data=runesrequired,") {
        block.runes = rune_pairs(rest);
    }
    if let Some(rest) = line.strip_prefix("data=members,") {
        block.members = rest.trim() == "true";
    }
    if let Some(rest) = line.strip_prefix("data=tele_coord,") {
        block.coord = Some(rest.trim().to_string());
    }
}

/// One `[magic_spell_teleport_*]` dbrow block as read so far.
#[derive(Debug, Default)]
pub(super) struct SpellTeleportBlock {
    pub(super) level: Option<i32>,
    pub(super) runes: Vec<(String, i32)>,
    pub(super) members: bool,
    pub(super) coord: Option<String>,
}

/// `[<name>]` dbrow section header → the block name.
pub(super) fn dbrow_block(line: &str) -> Option<&str> {
    let name = line.strip_prefix('[')?.strip_suffix(']')?;
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    Some(name)
}

/// `firerune,1,airrune,3,lawrune,1[,null,null]` → rune/count pairs; the
/// trailing `null,null` slot padding is dropped.
pub(super) fn rune_pairs(rest: &str) -> Vec<(String, i32)> {
    let toks: Vec<&str> = rest.split(',').map(|t| t.trim()).collect();
    let mut out = Vec::new();
    for pair in toks.chunks(2) {
        if pair.len() < 2 || pair[0] == "null" {
            continue;
        }
        if let Ok(count) = pair[1].parse::<i32>() {
            out.push((pair[0].to_string(), count));
        }
    }
    out
}

pub(super) fn push_spell_teleport(
    objs: &HashMap<String, i32>,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
    block: SpellTeleportBlock,
    wildy_cap: Option<i32>,
) {
    let Some(level) = block.level else {
        bump(skipped, SKIP_TELEPORT_BAD_DEST, 1);
        return;
    };
    let Some(coord) = block.coord.and_then(|c| coord_literal(&c)) else {
        bump(skipped, SKIP_TELEPORT_BAD_DEST, 1);
        return;
    };
    let mut consumed_req = Vec::with_capacity(block.runes.len());
    for (rune, count) in &block.runes {
        let Some(&id) = objs.get(rune) else {
            bump(skipped, SKIP_TELEPORT_UNRESOLVED_RUNE, 1);
            return;
        };
        if *count <= 0 {
            bump(skipped, SKIP_TELEPORT_BAD_DEST, 1);
            return;
        }
        consumed_req.push((id, *count));
    }
    graph.teleports.push(TransportEdge {
        extra: None,
        takeoff: None,
        worn_all_req: Vec::new(),
        forbidden_held: Vec::new(),
        forbidden_worn: Vec::new(),
        kind: TransportKind::Teleport,
        player_delta: None,
        at: TELEPORT_PLACEHOLDER_AT,
        to: WorldTile {
            x: coord.1,
            z: coord.2,
            level: coord.0,
        },
        loc_id: 0, // a spell button, not a loc/obj use
        option: 0,
        ticks: SPELL_TELEPORT_TICKS,
        dir: None,
        open_loc_id: None,
        skill_req: vec![(SKILL_MAGIC, level)],
        item_req: vec![],
        consumed_req,
        item_returns: vec![],
        quest_req: vec![],
        varp_req: vec![],
        worn_req: vec![],
        members_req: block.members,
        wildy_cap,
        quest_gates: None,
    });
}

/// Jewellery rub teleports from `general/scripts/enchanted_jewellry/*.rs2`:
/// `[opheld4,<name>]` blocks whose body — directly or through a forwarded
/// `@label` (the glory rubs share `@amulet_of_glory_interface`) — calls
/// `~player_teleport_normal(<coord>|map_findsquare(<coord>, …))`. The block
/// name is the charged obj's name, or a `_`-prefixed category the obj
/// config `skill_magic/configs/enchanted_jewelry.obj` resolves
/// (`category=…`); obj ids come from `pack/obj.pack`. The successful rub
/// consumes the current charged object and returns its content-declared
/// `next_obj_stage` variant, if any; `option` 4 is the Rub op (`opheld4`).
/// Ticks = [`JEWELLERY_TELEPORT_TICKS`].
pub(super) fn jewellery_teleports(
    content_root: &Path,
    objs: &HashMap<String, i32>,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
) {
    let cats = jewellery_categories(content_root);
    let next_stages = jewellery_next_stages(content_root);
    let dir = content_root
        .join("scripts")
        .join("general")
        .join("scripts")
        .join("enchanted_jewellry");
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    for ent in entries.flatten() {
        let path = ent.path();
        if path.extension().and_then(|s| s.to_str()) != Some("rs2") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let wildy_cap = wilderness_level_cap(&text);
        let scope = JewelleryScope {
            cats: &cats,
            next_stages: next_stages.as_ref(),
            objs,
            text: &text,
        };
        for (op, name, body) in jewellery_blocks(&text) {
            if op != "opheld4" {
                continue;
            }
            push_jewellery_block(graph, skipped, &scope, &name, &body, wildy_cap);
        }
    }
}

/// What every jewellery block of one script source resolves against.
struct JewelleryScope<'a> {
    cats: &'a HashMap<String, Vec<String>>,
    next_stages: Option<&'a HashMap<String, Option<String>>>,
    objs: &'a HashMap<String, i32>,
    text: &'a str,
}

/// The teleport edges of one `opheld4` jewellery block, one per item it names
/// and destination it reaches.
fn push_jewellery_block(
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
    scope: &JewelleryScope<'_>,
    name: &str,
    body: &str,
    wildy_cap: Option<i32>,
) {
    let dests = block_teleport_dests(body, scope.text);
    if dests.is_empty() {
        return;
    }
    let items: Vec<String> = match name.strip_prefix('_') {
        Some(cat) => scope.cats.get(cat).cloned().unwrap_or_default(),
        None => vec![name.to_string()],
    };
    for item in items {
        let Some(&obj_id) = scope.objs.get(&item) else {
            bump(skipped, SKIP_TELEPORT_UNRESOLVED_ITEM, 1);
            continue;
        };
        let Some(return_id) = scope.next_stages.and_then(|stages| {
            jewellery_item_return_id(body, scope.text, &item, stages, scope.objs)
        }) else {
            bump(skipped, SKIP_TELEPORT_UNPROVEN_CONSUMPTION, 1);
            continue;
        };
        for dest in &dests {
            graph.teleports.push(TransportEdge {
                extra: None,
                takeoff: None,
                worn_all_req: Vec::new(),
                forbidden_held: Vec::new(),
                forbidden_worn: Vec::new(),
                kind: TransportKind::Teleport,
                player_delta: None,
                at: TELEPORT_PLACEHOLDER_AT,
                to: *dest,
                loc_id: obj_id,
                option: 4, // Rub (opheld4)
                ticks: JEWELLERY_TELEPORT_TICKS,
                dir: None,
                open_loc_id: None,
                skill_req: vec![],
                item_req: vec![],
                consumed_req: vec![(obj_id, 1)],
                item_returns: return_id.map(|id| vec![(id, 1)]).unwrap_or_default(),
                quest_req: vec![],
                varp_req: vec![],
                worn_req: vec![],
                members_req: false,
                wildy_cap,
                quest_gates: None,
            });
        }
    }
}

/// `category=<cat>` → obj block names, from `skill_magic/configs/
/// enchanted_jewelry.obj` (the `_`-prefixed `opheld4` blocks dispatch on
/// these categories).
pub(super) fn jewellery_categories(content_root: &Path) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    let path = content_root
        .join("scripts")
        .join("skill_magic")
        .join("configs")
        .join("enchanted_jewelry.obj");
    let Ok(text) = fs::read_to_string(&path) else {
        return out;
    };
    let mut cur: Option<&str> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            cur = line.strip_prefix('[').and_then(|s| s.strip_suffix(']'));
            continue;
        }
        if let Some(cat) = line.strip_prefix("category=") {
            if let Some(name) = cur {
                out.entry(cat.trim().to_string())
                    .or_default()
                    .push(name.to_string());
            }
        }
    }
    out
}
/// Item-name to next-charge-stage data from `enchanted_jewelry.obj`.
/// Missing `next_obj_stage` means null only when the selected content's
/// parameter declaration proves that default.
fn jewellery_next_stages(content_root: &Path) -> Option<HashMap<String, Option<String>>> {
    let config = fs::read_to_string(
        content_root
            .join("scripts")
            .join("skill_magic")
            .join("configs")
            .join("enchanted_jewelry.obj"),
    )
    .ok()?;
    let params = fs::read_to_string(
        content_root
            .join("scripts")
            .join("player")
            .join("configs")
            .join("consumption")
            .join("consume.param"),
    )
    .ok()?;
    if !next_obj_stage_default_null(&params) {
        return None;
    }
    parse_next_obj_stages(&config)
}

/// Whether `consume.param`'s `[next_obj_stage]` block declares `default=null`.
fn next_obj_stage_default_null(params: &str) -> bool {
    let mut in_next_stage = false;
    let mut default_null = false;
    for raw in params.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_next_stage = line == "[next_obj_stage]";
        } else if in_next_stage && line == "default=null" {
            default_null = true;
        }
    }
    default_null
}

/// Item-name to next-charge-stage map from the `[item]` and
/// `param=next_obj_stage,` lines of `enchanted_jewelry.obj`; `None` when the
/// file is ambiguous.
fn parse_next_obj_stages(config: &str) -> Option<HashMap<String, Option<String>>> {
    let mut stages = HashMap::new();
    let mut explicit = HashSet::new();
    let mut current: Option<String> = None;
    for raw in config.lines() {
        let line = raw.split("//").next()?.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            let name = line.strip_prefix('[')?.strip_suffix(']')?;
            if name.is_empty() || stages.insert(name.to_string(), None).is_some() {
                return None;
            }
            current = Some(name.to_string());
        } else if let Some(value) = line.strip_prefix("param=next_obj_stage,") {
            let name = current.as_ref()?;
            if !explicit.insert(name.clone()) {
                return None;
            }
            let value = value.trim();
            if value.is_empty() {
                return None;
            }
            stages.insert(name.clone(), (value != "null").then(|| value.to_string()));
        }
    }
    Some(stages)
}

fn jewellery_block_source(body: &str, script_text: &str) -> String {
    let mut source = body.to_string();
    let mut pending = body_labels(body);
    let mut seen = HashSet::new();
    while let Some(label) = pending.pop() {
        if !seen.insert(label.clone()) {
            continue;
        }
        if let Some(label_body) = label_body_raw(script_text, &label) {
            pending.extend(body_labels(&label_body));
            source.push_str(&label_body);
        }
    }
    source
}

fn compact_rs2(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_whitespace()).collect()
}

fn jewellery_declared_var(lhs: &str) -> Option<String> {
    let lhs = compact_rs2(lhs);
    let var = ["def_namedobj", "def_obj", "def_int", "def_item"]
        .iter()
        .find_map(|prefix| lhs.strip_prefix(*prefix))?;
    let end = var
        .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '$'))
        .unwrap_or(var.len());
    let var = &var[..end];
    var.starts_with('$').then(|| var.to_string())
}

fn jewellery_aliases(source: &str, target: &str) -> HashSet<String> {
    let mut aliases = HashSet::new();
    for statement in source.split([';', '\n', '{', '}']) {
        let Some((lhs, rhs)) = statement.split_once('=') else {
            continue;
        };
        if compact_rs2(rhs) == target {
            if let Some(var) = jewellery_declared_var(lhs) {
                aliases.insert(var);
            }
        }
    }
    aliases
}

fn jewellery_is_item_ref(expr: &str, item_vars: &HashSet<String>) -> bool {
    let expr = compact_rs2(expr);
    expr == "last_item" || item_vars.contains(&expr)
}

fn jewellery_is_slot_ref(expr: &str, slot_vars: &HashSet<String>) -> bool {
    let expr = compact_rs2(expr);
    expr == "last_slot" || slot_vars.contains(&expr)
}

fn jewellery_is_next_stage(expr: &str, item_vars: &HashSet<String>) -> bool {
    let Some(args) = call_args(expr, "oc_param") else {
        return false;
    };
    args.len() == 2
        && compact_rs2(&args[1]) == "next_obj_stage"
        && jewellery_is_item_ref(&args[0], item_vars)
}

fn jewellery_item_return_id(
    body: &str,
    script_text: &str,
    item: &str,
    stages: &HashMap<String, Option<String>>,
    objs: &HashMap<String, i32>,
) -> Option<Option<i32>> {
    let next = stages.get(item)?;
    let source = jewellery_block_source(body, script_text);
    let teleport_at = source.find("~player_teleport_normal(")?;
    let effects = &source[teleport_at..];
    let item_vars = jewellery_aliases(&source, "last_item");
    let slot_vars = jewellery_aliases(&source, "last_slot");
    let stage_vars = jewellery_stage_vars(&source, &item_vars);
    let proven = match next {
        Some(_) => {
            setslot_effect(effects, &item_vars, &slot_vars, &stage_vars)
                || (add_stage_effect(effects, &item_vars, &stage_vars)
                    && delete_item_effect(effects, &item_vars))
        }
        None => {
            delete_item_effect(effects, &item_vars)
                || (delete_slot_effect(effects, &slot_vars)
                    && null_guard_effect(effects, &stage_vars))
        }
    };
    if !proven {
        return None;
    }
    match next {
        Some(name) => Some(Some(*objs.get(name)?)),
        None => Some(None),
    }
}

/// The variables a block assigns the next charge stage of its item to.
fn jewellery_stage_vars(source: &str, item_vars: &HashSet<String>) -> HashSet<String> {
    let mut stage_vars = HashSet::new();
    for statement in source.split([';', '\n', '{', '}']) {
        let Some((lhs, rhs)) = statement.split_once('=') else {
            continue;
        };
        if jewellery_is_next_stage(rhs, item_vars) {
            if let Some(var) = jewellery_declared_var(lhs) {
                stage_vars.insert(var);
            }
        }
    }
    stage_vars
}

/// `inv_setslot` writes the next charge stage into the slot the rub consumed.
fn setslot_effect(
    effects: &str,
    item_vars: &HashSet<String>,
    slot_vars: &HashSet<String>,
    stage_vars: &HashSet<String>,
) -> bool {
    call_args_all(effects, "inv_setslot").iter().any(|args| {
        args.len() == 4
            && args[0] == "inv"
            && jewellery_is_slot_ref(&args[1], slot_vars)
            && (jewellery_is_next_stage(&args[2], item_vars)
                || stage_vars.contains(&compact_rs2(&args[2])))
            && compact_rs2(&args[3]) == "1"
    })
}

/// `inv_add` adds the next charge stage to the inventory.
fn add_stage_effect(
    effects: &str,
    item_vars: &HashSet<String>,
    stage_vars: &HashSet<String>,
) -> bool {
    call_args_all(effects, "inv_add").iter().any(|args| {
        args.len() == 3
            && args[0] == "inv"
            && (jewellery_is_next_stage(&args[1], item_vars)
                || stage_vars.contains(&compact_rs2(&args[1])))
            && compact_rs2(&args[2]) == "1"
    })
}

/// `inv_del` removes the consumed item.
fn delete_item_effect(effects: &str, item_vars: &HashSet<String>) -> bool {
    call_args_all(effects, "inv_del").iter().any(|args| {
        args.len() == 3
            && args[0] == "inv"
            && jewellery_is_item_ref(&args[1], item_vars)
            && compact_rs2(&args[2]) == "1"
    })
}

/// `inv_delslot` removes the consumed slot.
fn delete_slot_effect(effects: &str, slot_vars: &HashSet<String>) -> bool {
    call_args_all(effects, "inv_delslot").iter().any(|args| {
        args.len() == 2 && args[0] == "inv" && jewellery_is_slot_ref(&args[1], slot_vars)
    })
}

/// The rub's stage variable is tested against `null` before the slot is cleared.
fn null_guard_effect(effects: &str, stage_vars: &HashSet<String>) -> bool {
    let compact_effects = compact_rs2(effects);
    stage_vars.iter().any(|var| {
        compact_effects.contains(&format!("if({var}=null)"))
            || compact_effects.contains(&format!("if(null={var})"))
    })
}

/// `(op, name, body)` blocks in an enchanted_jewellry file. The shared
/// header grammar admits same-line bodies and parameter lists here.
pub(super) fn jewellery_blocks(text: &str) -> Vec<(String, String, String)> {
    super::script_text::collect_script_blocks(text, |raw| {
        let before_comment = match raw.split_once("//") {
            Some((before, _)) => before,
            None => raw,
        };
        let line = before_comment.trim();
        if line.is_empty() {
            return super::script_text::ScriptBlockLine::Ignore;
        }
        let Some(header) = super::script_text::parse_script_header(
            line,
            super::script_text::ScriptHeaderStyle::Exact,
        ) else {
            return super::script_text::ScriptBlockLine::Body(line);
        };
        let tail = header.tail.trim();
        let inline_body = if tail.is_empty() || (tail.starts_with('(') && tail.ends_with(')')) {
            None
        } else {
            Some(tail)
        };
        super::script_text::ScriptBlockLine::Header {
            value: (header.kind.to_string(), header.name.to_string()),
            inline_body,
            inline_body_newline: true,
            keep: true,
        }
    })
    .into_iter()
    .map(|((kind, name), body)| (kind, name, body))
    .collect()
}

/// `[op,<name>](params)` block header → `((op, name), same-line body)`.
/// A complete parameter list has no same-line body.
pub(super) fn jewellery_header(line: &str) -> Option<((&str, &str), Option<&str>)> {
    let header = super::script_text::parse_script_header(
        line,
        super::script_text::ScriptHeaderStyle::Exact,
    )?;
    let tail = header.tail.trim();
    let body = if tail.is_empty() || (tail.starts_with('(') && tail.ends_with(')')) {
        None
    } else {
        Some(tail)
    };
    Some(((header.kind, header.name), body))
}

/// The body of `[label,<name>](…)` in the raw script text, from the header
/// line to the next block header line (params tolerated; the strict
/// [`script_header`] skips these headers).
pub(super) fn label_body_raw(text: &str, name: &str) -> Option<String> {
    let needle = format!("[label,{name}]");
    let mut in_label = false;
    let mut out = String::new();
    for raw in text.lines() {
        let line = match raw.find("//") {
            Some(i) => raw[..i].trim(),
            None => raw.trim(),
        };
        if line.is_empty() {
            continue;
        }
        if in_label {
            if jewellery_header(line).is_some() {
                break;
            }
            out.push_str(line);
            out.push('\n');
        } else if line.starts_with(&needle) {
            in_label = true;
        }
    }
    in_label.then_some(out)
}

/// The destinations an `opheld4` block can take the player to: direct
/// `~player_teleport_normal(...)` calls in the block, plus any such calls
/// in the `@label` bodies the block forwards to.
pub(super) fn block_teleport_dests(body: &str, script_text: &str) -> Vec<WorldTile> {
    let mut out = Vec::new();
    for args in call_args_all(body, "~player_teleport_normal") {
        if let Some(dest) = args.first().and_then(|a| teleport_dest(a)) {
            out.push(dest);
        }
    }
    for label in body_labels(body) {
        if let Some(lb) = label_body_raw(script_text, &label) {
            out.extend(block_teleport_dests(&lb, script_text));
        }
    }
    out
}

/// The landing of one `~player_teleport_normal(...)` arg: a 5-part coord
/// literal, or `map_findsquare(<coord>, …)` (the search square is the
/// literal's own tile).
pub(super) fn teleport_dest(arg: &str) -> Option<WorldTile> {
    let arg = arg.trim();
    let coord = if let Some(inner) = arg.strip_prefix("map_findsquare(") {
        inner.split(',').next()?.trim()
    } else {
        arg
    };
    coord_literal(coord).map(|(level, x, z)| WorldTile { x, z, level })
}
