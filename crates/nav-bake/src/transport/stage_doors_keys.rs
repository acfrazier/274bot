//! Item-on-loc openers use the same certified door interpreter as ordinary
//! operations. The selected item is a carried requirement, never a free op.
use super::*;

fn selected_items(body: &[Stmt], out: &mut HashSet<String>) {
    fn condition(expr: &Expr, out: &mut HashSet<String>) {
        match expr {
            Expr::Cmp(CmpOp::Eq | CmpOp::Ne, a, b) => {
                if let (Expr::Word(a), Expr::Word(b)) = (a.as_ref(), b.as_ref()) {
                    if a == "last_useitem" {
                        out.insert(b.clone());
                    }
                    if b == "last_useitem" {
                        out.insert(a.clone());
                    }
                }
            }
            Expr::And(a, b) | Expr::Or(a, b) => {
                condition(a, out);
                condition(b, out);
            }
            _ => {}
        }
    }
    for stmt in body {
        match stmt {
            Stmt::If(arms, other) => {
                for (test, body) in arms {
                    condition(test, out);
                    selected_items(body, out);
                }
                if let Some(body) = other {
                    selected_items(body, out);
                }
            }
            Stmt::Block(body) => selected_items(body, out),
            _ => {}
        }
    }
}

pub(super) fn key_use_edges(
    src: &Sources,
    positions: &HashMap<i32, Vec<Placement>>,
    graph: &mut TransportGraph,
    collision: &WorldCollision,
    observable: &ObservableGates,
    audit: &mut VarpGateAudit,
) {
    let supported = src.supported_procs();
    let mut ids: Vec<_> = src.oplocu.keys().collect();
    ids.sort_unstable();
    for name in ids {
        let (Some(&id), Lookup::Found(handler)) =
            (src.ids.get(name), Sources::one(&src.oplocu, name))
        else {
            continue;
        };
        if !names_terminal(src, handler) {
            continue;
        }
        let mut found = HashSet::new();
        selected_items(&handler.body, &mut found);
        let mut items: Vec<_> = found.into_iter().collect();
        items.sort_unstable();
        let mut ctx = KeyCtx {
            src,
            supported: &supported,
            handler,
            id,
            positions,
            graph: &mut *graph,
            collision,
            observable,
            audit: &mut *audit,
        };
        for item in items {
            key_item(&mut ctx, item);
        }
    }
}

/// The shared state one loc's item-opener evaluation reads and writes.
struct KeyCtx<'a> {
    src: &'a Sources,
    supported: &'a HashSet<String>,
    handler: &'a Block,
    id: i32,
    positions: &'a HashMap<i32, Vec<Placement>>,
    graph: &'a mut TransportGraph,
    collision: &'a WorldCollision,
    observable: &'a ObservableGates,
    audit: &'a mut VarpGateAudit,
}

/// One selected item: every wall placement of the loc, in both directions.
fn key_item(ctx: &mut KeyCtx<'_>, item: String) {
    let Some(&obj) = ctx.src.objs.get(&item) else {
        return;
    };
    for placement in ctx.positions.get(&ctx.id).into_iter().flatten() {
        let Some(Role::Wall(angle_dir)) = placement_role(placement) else {
            continue;
        };
        for dir in [angle_dir, opposite(angle_dir)] {
            key_direction(ctx, obj, &item, placement, angle_dir, dir);
        }
    }
}

/// One direction's certified door crossing: evaluate the handler from the
/// stand tile and, when it crosses and lands straight, admit the edge.
fn key_direction(
    ctx: &mut KeyCtx<'_>,
    obj: i32,
    item: &str,
    placement: &Placement,
    angle_dir: DoorDir,
    dir: DoorDir,
) {
    let at = WorldTile {
        x: placement.x,
        z: placement.z,
        level: placement.level,
    };
    let (dx, dz) = dir_delta(angle_dir);
    let stand = if dir == angle_dir {
        at
    } else {
        WorldTile {
            x: at.x + dx,
            z: at.z + dz,
            level: at.level,
        }
    };
    let mut eval = Eval {
        src: ctx.src,
        supported: ctx.supported,
        at,
        stand: Some(stand),
        angle: placement.angle,
        needs: Needs {
            items: vec![(obj, 1)],
            ..Needs::default()
        },
        relative_landing_safe: false,
        jumps: 0,
        vertical_handoff: false,
    };
    let mut env = Env::from([("last_useitem".to_owned(), Val::Name(item.to_owned()))]);
    let Flow::Crossed(Arrival::Door(leaf), _) = eval.run(&ctx.handler.body, &mut env) else {
        return;
    };
    let Some(to) = straight_door_landing(at, angle_dir, dir, ctx.collision) else {
        return;
    };
    let mut edge = gated_edge(TransportKind::Door, ctx.id, at, to, eval.needs);
    edge.option = 0;
    edge.dir = Some(dir);
    edge.open_loc_id = match leaf {
        LocRef::Id(id) => Some(id),
        _ => None,
    };
    if ctx.observable.admit_edge(ctx.graph, edge, ctx.audit)
        && ctx.src.has_member_reads(ctx.handler)
    {
        ctx.audit
            .record_member_path(ctx.graph.edges.last().expect("admitted edge"));
    }
}
