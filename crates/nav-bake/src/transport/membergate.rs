use super::*;

// ---------------------------------------------------------------------------
// Canonical membergate family (membergatel / membergater).
// ---------------------------------------------------------------------------

pub(super) const MEMBERGATE_LEFT: &str = "membergatel";
pub(super) const MEMBERGATE_RIGHT: &str = "membergater";
pub(super) const MEMBERGATE_LEFT_CLOSED: &str = "door_left_closed";
pub(super) const MEMBERGATE_RIGHT_CLOSED: &str = "door_right_closed";
pub(super) const MEMBERGATE_LEFT_OPENED: &str = "door_left_opened";
pub(super) const MEMBERGATE_RIGHT_OPENED: &str = "door_right_opened";

/// Closed membergate block as read from `doubledoors.loc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct MembergateDef {
    left: bool,
    pub(super) op_open: bool,
    pub(super) category_ok: bool,
    pub(super) open: Option<i32>,
}

/// Open-leaf provenance for `loc_1560` / `loc_1561`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct MembergateOpenLeaf {
    left: bool,
    op_close: bool,
    category_ok: bool,
}

/// A placed loc's `(x, z, level)` tile key.
type Xyz = (i32, i32, i32);

/// Dedicated `membergatel`/`membergater` crossings. Not `parse_door_config`,
/// not fence-gate inheritance, not a generic double-door interpreter.
/// Both directions, `members_req`, `open_double_doors_*` morph.
pub(super) fn membergate_edges(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
    collision: &WorldCollision,
) {
    let (Some(&left_id), Some(&right_id)) = (ids.get(MEMBERGATE_LEFT), ids.get(MEMBERGATE_RIGHT))
    else {
        return;
    };
    let handlers = membergate_handlers(content_root);
    let (defs, open_leaves, conflicted) = membergate_loc_defs(content_root, ids);
    let positions = loc_positions(content_root);
    let tables = Admission {
        handlers: &handlers,
        defs: &defs,
        open_leaves: &open_leaves,
        conflicted: &conflicted,
    };

    let mut admitted: HashMap<i32, i32> = HashMap::new();
    for (id, left) in [(left_id, true), (right_id, false)] {
        match tables.admit(id, left) {
            Ok(open) => {
                admitted.insert(id, open);
            }
            Err(reason) => bump(skipped, reason, 1),
        }
    }
    if admitted.len() != 2 {
        return;
    }

    let pairs = Pairs::new(&positions, &admitted, left_id, collision);
    for (&id, &open) in &admitted {
        for p in pairs.positions_of(id) {
            pairs.place(id, open, p, graph, skipped);
        }
    }
}

/// Both halves of a membergate pair must pass every gate to be admitted.
struct Admission<'a> {
    handlers: &'a HashMap<bool, MembergateHandler>,
    defs: &'a HashMap<i32, MembergateDef>,
    open_leaves: &'a HashMap<i32, MembergateOpenLeaf>,
    conflicted: &'a HashSet<i32>,
}

impl Admission<'_> {
    /// The loc's open leaf id when it passes every gate, else the skip reason.
    fn admit(&self, id: i32, left: bool) -> Result<i32, &'static str> {
        self.handler_gate(id, left)?;
        self.shape_gate(id, left)
    }

    fn handler_gate(&self, id: i32, left: bool) -> Result<(), &'static str> {
        if self.conflicted.contains(&id) {
            return Err(SKIP_MEMBERGATE_CONFLICT);
        }
        match self.handlers.get(&left) {
            Some(MembergateHandler::Ok) => Ok(()),
            Some(MembergateHandler::Conflict) => Err(SKIP_MEMBERGATE_CONFLICT),
            None => Err(SKIP_MEMBERGATE_HANDLER),
        }
    }

    fn shape_gate(&self, id: i32, left: bool) -> Result<i32, &'static str> {
        let def = self.defs.get(&id).ok_or(SKIP_MEMBERGATE_SHAPE)?;
        if def.left != left || !def.op_open || !def.category_ok {
            return Err(SKIP_MEMBERGATE_SHAPE);
        }
        let open = def.open.ok_or(SKIP_MEMBERGATE_STAGE)?;
        let leaf = self.open_leaves.get(&open).ok_or(SKIP_MEMBERGATE_STAGE)?;
        if leaf.left != left || !leaf.op_close || !leaf.category_ok {
            return Err(SKIP_MEMBERGATE_STAGE);
        }
        Ok(open)
    }
}

/// The admitted pair's placed tiles, indexed for partner lookup.
struct Pairs<'a> {
    positions: &'a HashMap<i32, Vec<Placement>>,
    admitted: &'a HashMap<i32, i32>,
    placed: HashMap<Xyz, Vec<(i32, i32, i32)>>,
    left_id: i32,
    collision: &'a WorldCollision,
}

impl<'a> Pairs<'a> {
    fn new(
        positions: &'a HashMap<i32, Vec<Placement>>,
        admitted: &'a HashMap<i32, i32>,
        left_id: i32,
        collision: &'a WorldCollision,
    ) -> Self {
        let mut placed: HashMap<Xyz, Vec<(i32, i32, i32)>> = HashMap::new();
        for &id in admitted.keys() {
            for p in positions.get(&id).map_or(&[][..], Vec::as_slice) {
                placed
                    .entry((p.x, p.z, p.level))
                    .or_default()
                    .push((id, p.shape, p.angle));
            }
        }
        Self {
            positions,
            admitted,
            placed,
            left_id,
            collision,
        }
    }

    fn positions_of(&self, id: i32) -> &'a [Placement] {
        self.positions.get(&id).map_or(&[], Vec::as_slice)
    }

    /// Emit the two-way door edges of one ground-level, shape-0 placement
    /// whose counterpart tile holds the partner half.
    fn place(
        &self,
        id: i32,
        open: i32,
        p: &Placement,
        graph: &mut TransportGraph,
        skipped: &mut HashMap<&'static str, usize>,
    ) {
        if p.level != 0 || p.shape != 0 {
            return;
        }
        let Some(angle_dir) = door_dir(p.angle) else {
            return;
        };
        let at = WorldTile {
            x: p.x,
            z: p.z,
            level: p.level,
        };
        let pair = membergate_pair_tile(at, angle_dir, self.left_id != id);
        if !self.has_partner(id, pair, p.angle) {
            bump(skipped, SKIP_MEMBERGATE_PAIR, 1);
            return;
        }
        for dir in [angle_dir, opposite(angle_dir)] {
            let Some(to) = straight_door_landing(at, angle_dir, dir, self.collision) else {
                continue;
            };
            graph.edges.push(membergate_edge(at, to, id, dir, open));
        }
    }

    /// Whether an admitted other half of this pair stands on `pair` facing `angle`.
    fn has_partner(&self, id: i32, pair: WorldTile, angle: i32) -> bool {
        let Some(rows) = self.placed.get(&(pair.x, pair.z, pair.level)) else {
            return false;
        };
        rows.iter().any(|&(oid, shape, row_angle)| {
            oid != id && self.admitted.contains_key(&oid) && shape == 0 && row_angle == angle
        })
    }
}

/// One door traversal edge of an admitted membergate.
fn membergate_edge(
    at: WorldTile,
    to: WorldTile,
    id: i32,
    dir: DoorDir,
    open: i32,
) -> TransportEdge {
    TransportEdge {
        extra: None,
        takeoff: None,
        worn_all_req: Vec::new(),
        forbidden_held: Vec::new(),
        forbidden_worn: Vec::new(),
        kind: TransportKind::Door,
        player_delta: None,
        at,
        to,
        loc_id: id,
        option: 1,
        ticks: 1,
        dir: Some(dir),
        open_loc_id: Some(open),
        skill_req: vec![],
        item_req: vec![],
        consumed_req: vec![],
        item_returns: vec![],
        quest_req: vec![],
        varp_req: vec![],
        worn_req: vec![],
        members_req: true,
        wildy_cap: None,
        quest_gates: None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MembergateHandler {
    Ok,
    Conflict,
}

/// Loc-specific `[oploc1,membergatel|membergater]` blocks under `scripts`.
/// Same-line and next-line forms. The handler's members refusal and
/// double-door open are modelled by name: exactly one declaration is `Ok`,
/// and a second declaration, equal or different, is a conflict.
pub(super) fn membergate_handlers(content_root: &Path) -> HashMap<bool, MembergateHandler> {
    let mut declared: HashMap<bool, usize> = HashMap::new();
    visit_rs2(&content_root.join("scripts"), &mut |text| {
        for (left, _) in membergate_oploc_handlers(text) {
            *declared.entry(left).or_default() += 1;
        }
    });
    let mut out = HashMap::new();
    for (left, name) in [(true, MEMBERGATE_LEFT), (false, MEMBERGATE_RIGHT)] {
        let count = declared.get(&left).copied().unwrap_or(0);
        if declared_once(&format!("[oploc1,{name}]"), count) {
            out.insert(left, MembergateHandler::Ok);
        } else if count > 1 {
            out.insert(left, MembergateHandler::Conflict);
        }
    }
    out
}

/// A header inside a `/* */` comment is not a declaration.
pub(super) fn membergate_oploc_handlers(text: &str) -> Vec<(bool, String)> {
    let text = super::rs2_syntax::strip_block_comments(text);
    let mut out = Vec::new();
    let mut cur: Option<(bool, String)> = None;
    for raw in text.lines() {
        let line = match raw.find("//") {
            Some(i) => &raw[..i],
            None => raw,
        };
        let line = line.trim();
        if let Some((header, body)) = line.strip_prefix('[').and_then(|l| l.split_once(']')) {
            out.extend(cur.take());
            if let Some(left) = handler_side(header) {
                cur = Some((left, body.to_string()));
            }
        } else if let Some((_, body)) = cur.as_mut() {
            body.push('\n');
            body.push_str(line);
        }
    }
    out.extend(cur);
    out
}

/// `true` for `membergatel`, `false` for `membergater`, on an `oploc1` header.
fn handler_side(header: &str) -> Option<bool> {
    let (op, name) = header.split_once(',')?;
    if op.trim() != "oploc1" {
        return None;
    }
    match name.trim() {
        MEMBERGATE_LEFT => Some(true),
        MEMBERGATE_RIGHT => Some(false),
        _ => None,
    }
}

/// The per-loc closed defs, open leaves and ids with conflicting declarations.
pub(super) fn membergate_loc_defs(
    content_root: &Path,
    ids: &HashMap<String, i32>,
) -> (
    HashMap<i32, MembergateDef>,
    HashMap<i32, MembergateOpenLeaf>,
    HashSet<i32>,
) {
    let path = content_root
        .join("scripts")
        .join("doors")
        .join("configs")
        .join("doubledoors.loc");
    let mut tables = MembergateTables::default();
    if let Ok(text) = fs::read_to_string(&path) {
        tables.read(&text, ids);
    }
    (tables.defs, tables.open_leaves, tables.conflicted)
}

/// The tables built from one `doubledoors.loc` text.
#[derive(Default)]
struct MembergateTables {
    defs: HashMap<i32, MembergateDef>,
    open_leaves: HashMap<i32, MembergateOpenLeaf>,
    conflicted: HashSet<i32>,
}

/// One `[config]` block of `doubledoors.loc` and the fields it sets.
#[derive(Default)]
struct LocBlock {
    name: String,
    op1: Option<String>,
    category: Option<String>,
    open: Option<Option<i32>>,
    fields_conflicted: bool,
}

impl LocBlock {
    fn apply_field(&mut self, line: &str, ids: &HashMap<String, i32>) {
        if let Some(value) = line.strip_prefix("op1=") {
            set_once(
                &mut self.op1,
                value.trim().to_string(),
                &mut self.fields_conflicted,
            );
        } else if let Some(value) = line.strip_prefix("category=") {
            set_once(
                &mut self.category,
                value.trim().to_string(),
                &mut self.fields_conflicted,
            );
        } else if let Some(rest) = line.strip_prefix("param=") {
            if let Some(("next_loc_stage", value)) =
                rest.split_once(',').map(|(k, v)| (k.trim(), v))
            {
                let value = stage_open_loc_id(value.trim(), ids);
                set_once(&mut self.open, value, &mut self.fields_conflicted);
            }
        }
    }
}

/// Store a field's first value; a later, different value conflicts the block.
fn set_once<T: PartialEq>(slot: &mut Option<T>, value: T, conflicted: &mut bool) {
    if slot.as_ref().is_some_and(|previous| *previous != value) {
        *conflicted = true;
    } else {
        *slot = Some(value);
    }
}

impl MembergateTables {
    fn read(&mut self, text: &str, ids: &HashMap<String, i32>) {
        let mut current: Option<LocBlock> = None;
        for raw in text.lines() {
            let line = raw.trim();
            if let Some(name) = config_header(line) {
                if let Some(prev) = current.take() {
                    self.flush(&prev, ids);
                }
                current = Some(LocBlock {
                    name: name.to_string(),
                    ..LocBlock::default()
                });
                continue;
            }
            if let Some(block) = current.as_mut() {
                block.apply_field(line, ids);
            }
        }
        if let Some(prev) = current {
            self.flush(&prev, ids);
        }
    }

    /// Record a finished block as a closed def or an open leaf, when it names
    /// one of the membergate locs.
    fn flush(&mut self, block: &LocBlock, ids: &HashMap<String, i32>) {
        let Some(id) = loc_pack_id(&block.name, ids) else {
            return;
        };
        let closed = [
            ids.get(MEMBERGATE_LEFT).copied() == Some(id),
            ids.get(MEMBERGATE_RIGHT).copied() == Some(id),
        ];
        let opened = [
            loc_pack_id("loc_1560", ids) == Some(id),
            loc_pack_id("loc_1561", ids) == Some(id),
        ];
        if closed.contains(&true) {
            self.flush_closed(id, closed, block);
        } else if opened.contains(&true) {
            self.flush_opened(id, opened, block);
        }
    }

    fn flush_closed(&mut self, id: i32, [closed_left, closed_right]: [bool; 2], block: &LocBlock) {
        if closed_left == closed_right {
            self.conflicted.insert(id);
            self.defs.remove(&id);
            return;
        }
        let left = closed_left;
        let want = if left {
            MEMBERGATE_LEFT_CLOSED
        } else {
            MEMBERGATE_RIGHT_CLOSED
        };
        let fields_ok = !block.fields_conflicted;
        let def = MembergateDef {
            left,
            op_open: fields_ok && block.op1.as_deref() == Some("Open"),
            category_ok: fields_ok && block.category.as_deref() == Some(want),
            open: fields_ok.then_some(block.open).flatten().flatten(),
        };
        match self.defs.get(&id) {
            Some(prev) if *prev != def => {
                self.defs.remove(&id);
                self.conflicted.insert(id);
            }
            Some(_) => {}
            None if self.conflicted.contains(&id) => {}
            None => {
                self.defs.insert(id, def);
            }
        }
    }

    fn flush_opened(&mut self, id: i32, [open_left, open_right]: [bool; 2], block: &LocBlock) {
        if open_left == open_right {
            self.conflicted.insert(id);
            self.open_leaves.remove(&id);
            return;
        }
        let left = open_left;
        let want = if left {
            MEMBERGATE_LEFT_OPENED
        } else {
            MEMBERGATE_RIGHT_OPENED
        };
        let fields_ok = !block.fields_conflicted;
        let leaf = MembergateOpenLeaf {
            left,
            op_close: fields_ok && block.op1.as_deref() == Some("Close"),
            category_ok: fields_ok && block.category.as_deref() == Some(want),
        };
        match self.open_leaves.get(&id) {
            Some(prev) if *prev != leaf => {
                self.open_leaves.remove(&id);
                self.conflicted.insert(id);
            }
            Some(_) => {}
            None if self.conflicted.contains(&id) => {}
            None => {
                self.open_leaves.insert(id, leaf);
            }
        }
    }
}

/// Paired counterpart tile from `door_close` for `wall_straight`.
/// Left uses `door_close`; right uses the negated offset.
pub(super) fn membergate_pair_tile(at: WorldTile, angle_dir: DoorDir, right: bool) -> WorldTile {
    let (dx, dz) = match angle_dir {
        DoorDir::W => (0, 1),
        DoorDir::N => (1, 0),
        DoorDir::E => (0, -1),
        DoorDir::S => (-1, 0),
    };
    let sign = if right { -1 } else { 1 };
    WorldTile {
        x: at.x + sign * dx,
        z: at.z + sign * dz,
        level: at.level,
    }
}
