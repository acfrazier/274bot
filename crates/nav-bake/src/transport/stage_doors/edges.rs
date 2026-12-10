//! The stage-door producer: per-loc opener evaluation, the wall and ladder
//! crossings it proves, and the edges it emits into the transport graph.
use super::*;

/// Everything the producer reads and writes.
pub(in crate::transport) struct StageDoorArgs<'a> {
    pub(in crate::transport) content: DoorContent<'a>,
    pub(in crate::transport) gates: DoorGates<'a>,
    pub(in crate::transport) graph: &'a mut TransportGraph,
    pub(in crate::transport) skipped: &'a mut HashMap<&'static str, usize>,
    pub(in crate::transport) audit: &'a mut VarpGateAudit,
    pub(in crate::transport) quests: Option<&'a QuestSource<'a>>,
    pub(in crate::transport) shadow: Option<&'a mut super::nav_shadow::NavShadow>,
}

/// A resolved loc opener: its handler and the ownership facts its
/// placements' crossings read.
struct ResolvedOpener<'b> {
    handler: &'b Block,
    member_path: bool,
    stage_owned: bool,
    /// A vertical rule names the loc: the ladder and stair producer owns its
    /// placements, and one it left without an edge (a `switch_coord` case
    /// that jumps to a quest label) is climbed here.
    vertical: bool,
    stage: Option<i32>,
}

/// One loc's evaluation context while its placements are walked.
struct LocOpener<'b> {
    src: &'b Sources,
    supported: &'b HashSet<String>,
    handler: &'b Block,
    member_path: bool,
    stage_owned: bool,
    stage: Option<i32>,
    id: i32,
    graph: &'b mut TransportGraph,
    collision: &'b WorldCollision,
    observable: &'b ObservableGates,
    skipped: &'b mut HashMap<&'static str, usize>,
    audit: &'b mut VarpGateAudit,
    legacy_handler: Option<String>,
}

impl LocOpener<'_> {
    /// One placement's evaluation from `stand`; the proved crossing's
    /// arrival, requirements and relative-landing safety.
    fn eval(
        &self,
        stand: Option<WorldTile>,
        p: &Placement,
        at: WorldTile,
    ) -> Option<(Arrival, Needs, bool)> {
        let mut eval = Eval {
            src: self.src,
            supported: self.supported,
            at,
            stand,
            angle: p.angle,
            needs: Needs::default(),
            relative_landing_safe: true,
            jumps: 0,
            vertical_handoff: !self.stage_owned,
        };
        match eval.run(&self.handler.body, &mut Env::new()) {
            Flow::Crossed(arrival, _) => Some((arrival, eval.needs, eval.relative_landing_safe)),
            _ => None,
        }
    }

    fn edges_len(&self) -> usize {
        self.graph.edges.len()
    }

    /// Admit one emitted edge and record the member path it carries.
    fn admit_edge(&mut self, edge: TransportEdge) -> bool {
        let admitted = self.observable.admit_edge(self.graph, edge, self.audit);
        if admitted && self.member_path {
            self.audit
                .record_member_path(self.graph.edges.last().expect("admitted edge"));
        }
        admitted
    }
}

/// Stage-door crossings and guarded ladder climbs for every loc no earlier
/// producer covered (see the module comment): straight-wall placements
/// get a Door edge per proven crossing, centre-shaped ones a Ladder edge
/// per proven climb. The loc's own named `[oploc1]` block wins over its
/// category's; a loc whose opener never names a crossing proc or a climb
/// is not an opener and is not counted. A handler declared twice, a loc
/// whose names carry more than one block, or an opener that crosses
/// nowhere is counted and left out.
pub(in crate::transport) fn stage_door_edges(args: StageDoorArgs<'_>) {
    let StageDoorArgs {
        content,
        gates,
        graph,
        skipped,
        audit,
        quests,
        mut shadow,
    } = args;
    let src = Sources::read(content.content_root, content.ids, quests);
    let motion_facts = forced::forced_move_edges(content, &src, gates, graph, skipped, audit);
    let supported = src.supported_procs();
    if !OPEN_PROCS.iter().any(|p| supported.contains(p.name)) {
        bump(skipped, SKIP_STAGE_DOOR_PROCS, 1);
        motion_facts.entrances(forced::EntranceArgs {
            src: &src,
            positions: content.positions,
            defs: content.loc_defs,
            graph,
            collision: gates.collision,
            skipped,
            observable: gates.observable,
            audit,
        });
        if let Some(shadow) = shadow.as_deref_mut() {
            shadow.run_auxiliary_entries(content.content_root, gates.collision, gates.observable);
        }
        return;
    }
    let setup = door_setup(content.content_root, content.ids, content.positions, graph);
    let lookups = OpenerLookups {
        names: &setup.names,
        facts: &setup.facts,
        vertical: &setup.vertical,
    };
    emit_loc_edges(
        &LocEmitCtx {
            src: &src,
            supported: &supported,
            positions: content.positions,
            loc_ids: &setup.loc_ids,
            covered: &setup.covered,
            placed: &setup.placed,
            lookups: &lookups,
            collision: gates.collision,
            observable: gates.observable,
        },
        graph,
        skipped,
        audit,
        &mut shadow,
    );
    keys::key_use_edges(
        &src,
        content.positions,
        graph,
        gates.collision,
        gates.observable,
        audit,
    );
    motion_facts.entrances(forced::EntranceArgs {
        src: &src,
        positions: content.positions,
        defs: content.loc_defs,
        graph,
        collision: gates.collision,
        skipped,
        observable: gates.observable,
        audit,
    });
    if let Some(shadow) = shadow {
        shadow.run_auxiliary_entries(content.content_root, gates.collision, gates.observable);
    }
}

/// The per-loc lookup tables and the covered/placed/ordered-loc lists the
/// opener loop reads.
struct DoorSetup<'a> {
    covered: HashSet<i32>,
    placed: HashSet<(i32, WorldTile)>,
    loc_ids: Vec<i32>,
    names: HashMap<i32, Vec<&'a str>>,
    facts: HashMap<i32, (Option<String>, Option<i32>)>,
    vertical: HashSet<String>,
}

/// Builds the opener lookup tables: the loc-backed kinds already covered by
/// the graph, the placements that already have an edge, the sorted loc ids,
/// the per-loc names, the category facts and the vertical-rule names.
fn door_setup<'a>(
    content_root: &Path,
    ids: &'a HashMap<String, i32>,
    positions: &HashMap<i32, Vec<Placement>>,
    graph: &TransportGraph,
) -> DoorSetup<'a> {
    let covered: HashSet<i32> = graph
        .edges
        .iter()
        .filter(|e| {
            matches!(
                e.kind,
                TransportKind::Door
                    | TransportKind::Ladder
                    | TransportKind::Stairs
                    | TransportKind::AgilityShortcut
                    | TransportKind::SpiritTree
            )
        })
        .map(|e| e.loc_id)
        .collect();
    let placed = graph.edges.iter().map(|e| (e.loc_id, e.at)).collect();
    let vertical = vertical_rule_names(content_root);
    let mut names: HashMap<i32, Vec<&'a str>> = HashMap::new();
    for (name, &id) in ids {
        names.entry(id).or_default().push(name.as_str());
    }
    let facts = loc_config_facts(content_root, ids);
    let mut loc_ids: Vec<i32> = positions.keys().copied().collect();
    loc_ids.sort_unstable();
    DoorSetup {
        covered,
        placed,
        loc_ids,
        names,
        facts,
        vertical,
    }
}

/// The immutable per-loc context the opener loop reads.
struct LocEmitCtx<'a> {
    src: &'a Sources,
    supported: &'a HashSet<String>,
    positions: &'a HashMap<i32, Vec<Placement>>,
    loc_ids: &'a [i32],
    covered: &'a HashSet<i32>,
    /// `(loc id, loc tile)` of every placement an earlier producer gave an edge.
    placed: &'a HashSet<(i32, WorldTile)>,
    lookups: &'a OpenerLookups<'a>,
    collision: &'a WorldCollision,
    observable: &'a ObservableGates,
}

/// Walks every loc, resolves its opener and emits the proved crossings.
fn emit_loc_edges(
    ctx: &LocEmitCtx<'_>,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
    audit: &mut VarpGateAudit,
    shadow: &mut Option<&mut super::nav_shadow::NavShadow>,
) {
    for id in ctx.loc_ids {
        let Some(resolved) = resolve_opener(
            *id,
            ctx.lookups,
            ctx.src,
            ctx.positions,
            ctx.covered.contains(id),
            skipped,
        ) else {
            continue;
        };
        let emitted = graph.edges.len();
        let legacy_handler = shadow.as_ref().map(|_| {
            format!(
                "stage-door text evaluator ({} statements)",
                resolved.handler.body.len()
            )
        });
        let mut opener = LocOpener {
            src: ctx.src,
            supported: ctx.supported,
            handler: resolved.handler,
            member_path: resolved.member_path,
            stage_owned: resolved.stage_owned,
            stage: resolved.stage,
            id: *id,
            graph: &mut *graph,
            collision: ctx.collision,
            observable: ctx.observable,
            skipped: &mut *skipped,
            audit: &mut *audit,
            legacy_handler,
        };
        let mut proven = false;
        for p in &ctx.positions[id] {
            let at = WorldTile {
                x: p.x,
                z: p.z,
                level: p.level,
            };
            match placement_role(p) {
                Some(Role::Wall(angle_dir)) => {
                    proven |= cross_wall(&mut opener, p, at, angle_dir, shadow.as_deref_mut());
                }
                Some(Role::Ladder) => {
                    let owned = opener.stage_owned
                        || (resolved.vertical && !ctx.placed.contains(&(*id, at)));
                    proven |=
                        climb_ladder_placement(&mut opener, p, at, owned, shadow.as_deref_mut());
                }
                None => {}
            }
        }
        if !opener.stage_owned {
            continue;
        }
        if !proven {
            bump(opener.skipped, SKIP_STAGE_DOOR_UNPROVEN, 1);
        } else if opener.graph.edges.len() == emitted {
            bump(opener.skipped, SKIP_STAGE_DOOR_UNOBSERVABLE, 1);
        }
    }
}

/// The per-loc lookup tables opener resolution reads: loc names, the
/// category/`next_loc_stage` facts, and vertical-rule names.
struct OpenerLookups<'a> {
    names: &'a HashMap<i32, Vec<&'a str>>,
    facts: &'a HashMap<i32, (Option<String>, Option<i32>)>,
    vertical: &'a HashSet<String>,
}

/// The loc's opener handler and ownership facts, or `None` when the loc is
/// not an opener (counted and left out on a handler conflict).
fn resolve_opener<'a>(
    id: i32,
    lookups: &OpenerLookups<'_>,
    src: &'a Sources,
    positions: &HashMap<i32, Vec<Placement>>,
    covered: bool,
    skipped: &mut HashMap<&'static str, usize>,
) -> Option<ResolvedOpener<'a>> {
    let machine_only = machine_only_name(lookups.names, id);
    let vertical = !machine_only && has_vertical_name(lookups, id);
    let stage_owned = !covered && !machine_only && !vertical;
    let placements = &positions[&id];
    if !placements.iter().any(|p| placement_role(p).is_some()) {
        return None;
    }
    let (category, stage) = lookups.facts.get(&id).cloned().unwrap_or((None, None));
    let own: Vec<Lookup> = lookups
        .names
        .get(&id)
        .into_iter()
        .flatten()
        .map(|n| Sources::one(&src.oplocs[0], n))
        .filter(|l| !matches!(l, Lookup::Missing))
        .collect();
    let handler = match own.as_slice() {
        [Lookup::Found(block)] => *block,
        [] => match category.map(|c| Sources::one(&src.oplocs[0], &format!("_{c}"))) {
            Some(Lookup::Found(block)) => block,
            Some(Lookup::Unusable) => {
                bump(skipped, SKIP_STAGE_DOOR_CONFLICT, 1);
                return None;
            }
            _ => return None,
        },
        _ => {
            bump(skipped, SKIP_STAGE_DOOR_CONFLICT, 1);
            return None;
        }
    };
    if !names_terminal(src, handler) {
        return None;
    }
    let member_path = src.has_member_reads(handler);
    Some(ResolvedOpener {
        handler,
        member_path,
        stage_owned,
        vertical,
        stage,
    })
}

/// Whether the loc's names include a machine-only scripted door name.
fn machine_only_name(names: &HashMap<i32, Vec<&str>>, id: i32) -> bool {
    let Some(loc_names) = names.get(&id) else {
        return false;
    };
    loc_names.iter().any(|name| is_machine_only_candidate(name))
}

/// Whether one name matches a machine-only scripted door name.
fn is_machine_only_candidate(name: &str) -> bool {
    super::nav_shadow::MACHINE_ONLY_SCRIPTED_DOOR_NAMES
        .iter()
        .any(|candidate| name.eq_ignore_ascii_case(candidate))
}

/// Whether any of the loc's names carries a vertical-rule name.
fn has_vertical_name(lookups: &OpenerLookups<'_>, id: i32) -> bool {
    let Some(ns) = lookups.names.get(&id) else {
        return false;
    };
    ns.iter().any(|name| lookups.vertical.contains(*name))
}

/// One wall placement's two directions: each proven crossing emits a Door
/// edge, and each direction still runs its shadow candidate.
fn cross_wall(
    opener: &mut LocOpener<'_>,
    p: &Placement,
    at: WorldTile,
    angle_dir: DoorDir,
    mut shadow: Option<&mut super::nav_shadow::NavShadow>,
) -> bool {
    let mut proven = false;
    for dir in [angle_dir, opposite(angle_dir)] {
        let stand = if dir == angle_dir {
            at
        } else {
            let (dx, dz) = dir_delta(angle_dir);
            WorldTile {
                x: at.x + dx,
                z: at.z + dz,
                level: at.level,
            }
        };
        let stand_edge_start = opener.edges_len();
        if opener.stage_owned {
            if let Some((Arrival::Door(leaf), needs, _)) = opener.eval(Some(stand), p, at) {
                proven |= admit_door_edge(opener, at, angle_dir, dir, leaf, needs);
            }
        }
        run_wall_candidate(
            opener,
            p,
            dir,
            stand,
            stand_edge_start,
            shadow.as_deref_mut(),
        );
    }
    proven
}

/// The wall crossing's edge: the leaf's loc id, the stage's `next_loc_stage`
/// or nothing, emitted only onto a straight landing.
fn admit_door_edge(
    opener: &mut LocOpener<'_>,
    at: WorldTile,
    angle_dir: DoorDir,
    dir: DoorDir,
    leaf: LocRef,
    needs: Needs,
) -> bool {
    let leaf = match leaf {
        LocRef::Id(leaf) => Some(leaf),
        LocRef::NextStage => opener.stage,
        LocRef::Itself => None,
    }
    .filter(|&leaf| leaf != opener.id);
    let Some(to) = straight_door_landing(at, angle_dir, dir, opener.collision) else {
        return false;
    };
    let mut edge = gated_edge(TransportKind::Door, opener.id, at, to, needs);
    edge.dir = Some(dir);
    edge.open_loc_id = leaf;
    opener.admit_edge(edge);
    true
}

/// One ladder placement: a proven climb emits a Ladder edge when the
/// placement is `owned`, and the shadow candidate still runs.
fn climb_ladder_placement(
    opener: &mut LocOpener<'_>,
    p: &Placement,
    at: WorldTile,
    owned: bool,
    shadow: Option<&mut super::nav_shadow::NavShadow>,
) -> bool {
    let stand_edge_start = opener.edges_len();
    let mut proven = false;
    if owned {
        if let Some((Arrival::Climb { to, player_delta }, needs, relative_landing_safe)) =
            opener.eval(None, p, at)
        {
            proven |= admit_ladder_edge(opener, at, to, needs, player_delta, relative_landing_safe);
        }
    }
    run_ladder_candidate(opener, p, stand_edge_start, shadow);
    proven
}

/// The ladder climb's edge: priced ticks and a world-box landing; the
/// player-relative delta only when the path needs nothing else.
fn admit_ladder_edge(
    opener: &mut LocOpener<'_>,
    at: WorldTile,
    to: WorldTile,
    needs: Needs,
    player_delta: Option<WorldTile>,
    relative_landing_safe: bool,
) -> bool {
    let Some(ticks) = extra_ticks("ladder_cellar").and_then(edge_ticks) else {
        return false;
    };
    if !in_world_box(&to) {
        return false;
    }
    let relative = if needs == Needs::default() && relative_landing_safe {
        player_delta
    } else {
        None
    };
    let mut edge = gated_edge(TransportKind::Ladder, opener.id, at, to, needs);
    edge.player_delta = relative;
    edge.ticks = ticks;
    opener.admit_edge(edge);
    true
}

/// The wall direction's shadow candidate: the edges this direction added
/// since its start, or none when the legacy producer does not own the loc.
fn run_wall_candidate(
    opener: &LocOpener<'_>,
    p: &Placement,
    dir: DoorDir,
    stand: WorldTile,
    stand_edge_start: usize,
    shadow: Option<&mut super::nav_shadow::NavShadow>,
) {
    let Some(shadow) = shadow else {
        return;
    };
    let baseline = if opener.stage_owned {
        &opener.graph.edges[stand_edge_start..]
    } else {
        &[]
    };
    shadow.run_candidate(
        super::nav_shadow::CandidateEntry {
            loc_type: opener.id,
            placement: p,
            role_name: "wall",
            direction: Some(dir),
            stand: Some(stand),
            stage_owned: opener.stage_owned,
            legacy_handler: opener
                .legacy_handler
                .as_deref()
                .expect("shadow handler label is initialized"),
            baseline,
        },
        opener.collision,
        opener.observable,
    );
}

/// The ladder placement's shadow candidate, with the same baseline rule.
fn run_ladder_candidate(
    opener: &LocOpener<'_>,
    p: &Placement,
    stand_edge_start: usize,
    shadow: Option<&mut super::nav_shadow::NavShadow>,
) {
    let Some(shadow) = shadow else {
        return;
    };
    let baseline = if opener.stage_owned {
        &opener.graph.edges[stand_edge_start..]
    } else {
        &[]
    };
    shadow.run_candidate(
        super::nav_shadow::CandidateEntry {
            loc_type: opener.id,
            placement: p,
            role_name: "ladder",
            direction: None,
            stand: None,
            stage_owned: opener.stage_owned,
            legacy_handler: opener
                .legacy_handler
                .as_deref()
                .expect("shadow handler label is initialized"),
            baseline,
        },
        opener.collision,
        opener.observable,
    );
}

/// An edge carrying the evaluated requirements (option 1, one tick; the
/// caller fills `dir`/`open_loc_id`/`ticks`). Every worn condition on this
/// path is conjunctive, separate from the graph's any-blade worn gates.
pub(in crate::transport) fn gated_edge(
    kind: TransportKind,
    id: i32,
    at: WorldTile,
    to: WorldTile,
    needs: Needs,
) -> TransportEdge {
    let worn = max_per_key(&needs.worn);
    let quest_gates = (!needs.quests.is_empty()).then(|| {
        nav_planner::quest_gates::QuestGates::new(needs.quests)
            .expect("content-derived complete gates")
    });
    TransportEdge {
        extra: None,
        kind,
        player_delta: None,
        at,
        to,
        takeoff: None,
        loc_id: id,
        option: 1,
        ticks: 1,
        dir: None,
        open_loc_id: None,
        skill_req: max_per_key(&needs.skills),
        item_req: max_per_key(&needs.items),
        consumed_req: vec![],
        item_returns: vec![],
        quest_req: vec![],
        varp_req: max_per_key(&needs.varps),
        worn_req: vec![],
        worn_all_req: worn
            .into_iter()
            .filter(|(_, count)| *count > 0)
            .map(|(obj, _)| obj)
            .collect(),
        forbidden_held: needs.forbidden_held,
        forbidden_worn: needs.forbidden_worn,
        members_req: needs.members,
        wildy_cap: None,
        quest_gates,
    }
}
