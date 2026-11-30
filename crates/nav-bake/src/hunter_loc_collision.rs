//! Hunter-only movable leaves. Route-door declarations do not prove that
//! opening scenery changes collision.

use super::*;
use client::dash3d::LocShape;

pub(super) struct LocCollision {
    pub width: Option<String>,
    pub length: Option<String>,
    pub blockwalk: bool,
    pub blockrange: bool,
    pub breakroutefinding: bool,
}

impl Default for LocCollision {
    fn default() -> Self {
        // Engine LocType defaults. The 289 collision bake takes the
        // breakroutefinding rule from the client decoder, which clears
        // blockwalk (client loc_type.rs); server collision ignores the flag.
        Self {
            width: None,
            length: None,
            blockwalk: true,
            blockrange: true,
            breakroutefinding: false,
        }
    }
}

impl LocCollision {
    fn signature(&self) -> Option<(&str, &str, bool)> {
        (self.blockwalk && !self.breakroutefinding).then_some((
            self.width.as_deref().unwrap_or("1"),
            self.length.as_deref().unwrap_or("1"),
            self.blockrange,
        ))
    }
}

pub(super) struct MovableLocs {
    pub closed: HashSet<i32>,
    opened: HashSet<i32>,
    scenery: HashSet<i32>,
    nonblocking: HashSet<i32>,
}

impl MovableLocs {
    pub fn scanned_ids(&self) -> HashSet<i32> {
        self.closed.union(&self.opened).copied().collect()
    }

    pub fn contains(&self, id: i32, shape: u8) -> bool {
        if !self.closed.contains(&id) && !self.opened.contains(&id) {
            return false;
        }
        // Wall leaves move or rotate even when both configs have equal sizes
        // and blocking. LOC_CHANGE alone preserves shape and angle (LocOps).
        self.scenery.contains(&id)
            || (!self.nonblocking.contains(&id)
                && matches!(
                    i32::from(shape),
                    LocShape::WALL_STRAIGHT
                        | LocShape::WALL_DIAGONAL_CORNER
                        | LocShape::WALL_L
                        | LocShape::WALL_SQUARE_CORNER
                        | LocShape::WALL_DIAGONAL
                ))
    }
}

pub(super) fn movable_locs(
    tree: &ScriptTree,
    content_root: &Path,
    closed: &HashSet<i32>,
    opened: &HashSet<i32>,
) -> MovableLocs {
    let blocks = index_script_blocks(&tree.files);
    let mut ids = pack_ids(content_root, "loc.pack");
    // Synthetic and unpacked configs can use numeric headers without a pack row.
    for name in tree.loc_cfg.keys() {
        if let Some(id) = name.strip_prefix("loc_").and_then(|id| id.parse().ok()) {
            ids.insert(name.clone(), id);
        }
    }
    let configs: HashMap<_, _> = tree
        .loc_cfg
        .iter()
        .filter_map(|(name, config)| Some((*ids.get(name)?, config)))
        .collect();
    let mut result = MovableLocs {
        closed: closed.clone(),
        opened: opened.clone(),
        scenery: HashSet::new(),
        nonblocking: configs
            .iter()
            .filter_map(|(&id, config)| config.loc_collision.signature().is_none().then_some(id))
            .collect(),
    };
    for (name, config) in &tree.loc_cfg {
        let Some(&id) = ids.get(name) else {
            continue;
        };
        let opening = config
            .ops
            .iter()
            .position(|op| op.as_deref() == Some("Open"));
        let closing = config
            .ops
            .iter()
            .position(|op| op.as_deref() == Some("Close"));
        let category = config.category.as_deref().unwrap_or("");
        let closed_category = category.ends_with("_closed")
            && (category.starts_with("door_")
                || category.starts_with("gate_")
                || category == "reverse_door_closed");
        if opening.is_none()
            && closing.is_none()
            && !closed_category
            && !closed.contains(&id)
            && !opened.contains(&id)
        {
            continue;
        }
        let is_closed = opening.is_some() || closed_category || closed.contains(&id);
        if is_closed {
            result.closed.insert(id);
        } else {
            result.opened.insert(id);
        }
        let mut targets = HashSet::new();
        if let Some(target) = config.loc_params.get("next_loc_stage") {
            if let Some(target) = resolve_loc_name(target, &ids) {
                targets.insert(target);
            }
        }
        let changes_geometry = operation_changes(
            name,
            config,
            opening.or(closing),
            &blocks,
            &ids,
            &mut targets,
        );
        let changes_collision = changes_geometry
            || targets.iter().any(|target| {
                configs.get(target).is_some_and(|other| {
                    config.loc_collision.signature() != other.loc_collision.signature()
                })
            });
        for target in targets {
            let is_counterpart = config
                .loc_params
                .values()
                .any(|value| resolve_loc_name(value, &ids) == Some(target))
                || configs.get(&target).is_some_and(|other| {
                    other
                        .ops
                        .iter()
                        .any(|op| matches!(op.as_deref(), Some("Open" | "Close")))
                        || other.category.as_deref().is_some_and(|category| {
                            category.starts_with("door_")
                                || category.starts_with("gate_")
                                || category.starts_with("reverse_door_")
                        })
                });
            // Temporary proc outputs are not global state counterparts.
            // A placed wall with no operation does not become movable just
            // because another loc's handler temporarily adds that wall type.
            if !is_counterpart {
                continue;
            }
            if is_closed {
                result.opened.insert(target);
            } else {
                result.closed.insert(target);
            }
            if changes_collision {
                result.scenery.insert(target);
            }
        }
        if changes_collision {
            result.scenery.insert(id);
        }
    }
    result
}

fn resolve_value(raw: &str, bindings: &HashMap<String, String>, config: &NamedConfig) -> String {
    let value = substitute(raw, bindings);
    let param = value
        .strip_prefix("loc_param(")
        .and_then(|value| value.strip_suffix(')'))
        .or_else(|| {
            value
                .strip_prefix("lc_param(loc_type,")
                .and_then(|value| value.strip_suffix(')'))
        });
    param
        .and_then(|key| config.loc_params.get(key.trim()))
        .cloned()
        .unwrap_or(value)
}

fn operation_changes(
    name: &str,
    config: &NamedConfig,
    slot: Option<usize>,
    blocks: &ScriptBlockIndex<'_>,
    ids: &HashMap<String, i32>,
    targets: &mut HashSet<i32>,
) -> bool {
    let kind = format!("oploc{}", slot.unwrap_or(0) + 1);
    let category = config
        .category
        .as_ref()
        .map(|category| format!("_{category}"));
    // ScriptProvider resolves the exact type, then category, then global.
    let roots = std::iter::once(name)
        .chain(category.as_deref())
        .chain(std::iter::once("_"))
        .find_map(|name| blocks.get(&(kind.as_str(), name)));
    let mut pending: Vec<(&ScriptBlock, HashMap<String, String>)> = roots
        .into_iter()
        .flatten()
        .map(|block| (*block, HashMap::new()))
        .collect();
    let mut seen = HashSet::new();
    let mut changes_geometry = false;
    while let Some((block, bindings)) = pending.pop() {
        let mut key: Vec<_> = bindings
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        key.sort_unstable();
        if !seen.insert((block as *const ScriptBlock, key)) {
            continue;
        }
        changes_geometry |= block.loc_deletes;
        // LOC_ADD supplies the replacement shape and placement explicitly.
        // LOC_CHANGE retains both, so only its config's collision can differ.
        changes_geometry |= block.loc_adds.iter().any(|args| {
            args.first().is_some_and(|coord| coord != "loc_coord")
                || args.get(2).is_some_and(|angle| angle != "loc_angle")
                || args.get(3).is_some_and(|shape| shape != "loc_shape")
        });
        // A target that cannot be resolved may change collision, so it counts
        // as a change (the conservative direction for an upper-bound mask).
        for target in &block.loc_changes {
            match resolve_loc_name(&resolve_value(target, &bindings, config), ids) {
                Some(target) => {
                    targets.insert(target);
                }
                None => changes_geometry = true,
            }
        }
        for (label, args) in &block.labels {
            let args: Vec<_> = args
                .iter()
                .map(|arg| resolve_value(arg, &bindings, config))
                .collect();
            for label_block in blocks.get(&("label", label.as_str())).into_iter().flatten() {
                pending.push((*label_block, bind_params(&label_block.params, &args)));
            }
        }
        for args in &block.loc_adds {
            match args
                .get(1)
                .and_then(|target| resolve_loc_name(&resolve_value(target, &bindings, config), ids))
            {
                Some(target) => {
                    targets.insert(target);
                }
                None => changes_geometry = true,
            }
        }
        for (proc, args) in &block.proc_calls {
            let args: Vec<_> = args
                .iter()
                .map(|arg| resolve_value(arg, &bindings, config))
                .collect();
            push_hunter_proc_blocks(proc, &args, &HashMap::new(), blocks, &mut pending);
        }
        for args in &block.gosub_calls {
            let Some(proc) = args.first() else {
                continue;
            };
            let args: Vec<_> = args[1..]
                .iter()
                .map(|arg| resolve_value(arg, &bindings, config))
                .collect();
            push_hunter_proc_blocks(proc, &args, &HashMap::new(), blocks, &mut pending);
        }
    }
    changes_geometry
}

#[test]
#[ignore = "NAV_CONTENT_ROOT required; absence fails"]
fn real_container_states_keep_collision_and_real_wall_leaves_stay_movable() {
    let root =
        PathBuf::from(std::env::var_os("NAV_CONTENT_ROOT").expect("NAV_CONTENT_ROOT required"));
    let mut tree = load_script_tree(&root).unwrap();
    load_unpacked_zone_configs(&root, &mut tree).unwrap();
    let ids = pack_ids(&root, "loc.pack");
    let movable = movable_locs(&tree, &root, &HashSet::new(), &HashSet::new());
    for name in ["chestclosed", "chestopen", "coffin", "coffin2"] {
        assert!(
            !movable.contains(ids[name], 10),
            "{name} collision must stay permanent"
        );
    }
    assert!(
        !movable.contains(ids["inviswall"], 9),
        "a permanent wall used as a temporary proc output is not a door"
    );
    assert!(
        movable.contains(ids["fightarena_door2"], 9),
        "the unpacked arena door rotates and adds its open leaf"
    );
    for id in [1530, 1531] {
        for shape in [1, 2, 3, 9] {
            assert!(movable.contains(id, shape), "door {id}, shape {shape}");
        }
    }
}
