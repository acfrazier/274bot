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

/// Build the loc name -> id map from the pack plus synthetic numeric headers.
fn loc_id_map(tree: &ScriptTree, content_root: &Path) -> HashMap<String, i32> {
    let mut ids = pack_ids(content_root, "loc.pack");
    // Synthetic and unpacked configs can use numeric headers without a pack row.
    for name in tree.loc_cfg.keys() {
        if let Some(id) = name.strip_prefix("loc_").and_then(|id| id.parse().ok()) {
            ids.insert(name.clone(), id);
        }
    }
    ids
}
pub(super) fn movable_locs(
    tree: &ScriptTree,
    content_root: &Path,
    closed: &HashSet<i32>,
    opened: &HashSet<i32>,
) -> MovableLocs {
    let blocks = index_script_blocks(&tree.files);
    let ids = loc_id_map(tree, content_root);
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
        let Some((slot, is_closed)) = door_slot_and_is_closed(config, id, closed, opened) else {
            continue;
        };
        if is_closed {
            result.closed.insert(id);
        } else {
            result.opened.insert(id);
        }
        let mut targets = seed_targets(config, &ids);
        let changes_geometry = operation_changes(name, config, slot, &blocks, &ids, &mut targets);
        let changes_collision =
            changes_geometry || collision_signature_differs(config, &targets, &configs);
        for target in targets {
            if !is_counterpart(config, target, &ids, &configs) {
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

/// Classify a loc config as a door in play, returning its operation slot and
/// whether it is currently closed. Returns None for configs that are neither
/// a door nor already tracked as closed or opened.
fn door_slot_and_is_closed(
    config: &NamedConfig,
    id: i32,
    closed: &HashSet<i32>,
    opened: &HashSet<i32>,
) -> Option<(Option<usize>, bool)> {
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
        return None;
    }
    let is_closed = opening.is_some() || closed_category || closed.contains(&id);
    Some((opening.or(closing), is_closed))
}

/// Seed the reachable target set from the config's `next_loc_stage` param.
fn seed_targets(config: &NamedConfig, ids: &HashMap<String, i32>) -> HashSet<i32> {
    let mut targets = HashSet::new();
    if let Some(target) = config.loc_params.get("next_loc_stage") {
        if let Some(target) = resolve_loc_name(target, ids) {
            targets.insert(target);
        }
    }
    targets
}

/// True when any targeted loc has a different collision signature than the door.
fn collision_signature_differs(
    config: &NamedConfig,
    targets: &HashSet<i32>,
    configs: &HashMap<i32, &NamedConfig>,
) -> bool {
    targets
        .iter()
        .any(|target| signature_differs(config, configs.get(target).copied()))
}

/// True when the other config (if present) has a different collision signature.
fn signature_differs(config: &NamedConfig, other: Option<&NamedConfig>) -> bool {
    other.is_some_and(|other| config.loc_collision.signature() != other.loc_collision.signature())
}

/// True when a loc config is a door: it has an Open/Close op or a door/gate
/// category.
fn is_door_config(other: &NamedConfig) -> bool {
    other
        .ops
        .iter()
        .any(|op| matches!(op.as_deref(), Some("Open" | "Close")))
        || other.category.as_deref().is_some_and(|category| {
            category.starts_with("door_")
                || category.starts_with("gate_")
                || category.starts_with("reverse_door_")
        })
}

/// True when one of the config's loc params resolves to the target loc.
fn param_references_target(config: &NamedConfig, target: i32, ids: &HashMap<String, i32>) -> bool {
    config
        .loc_params
        .values()
        .any(|value| resolve_loc_name(value, ids) == Some(target))
}

/// True when the target is a global-state counterpart of the door: referenced
/// by one of its loc params, or itself an Open/Close door config.
fn is_counterpart(
    config: &NamedConfig,
    target: i32,
    ids: &HashMap<String, i32>,
    configs: &HashMap<i32, &NamedConfig>,
) -> bool {
    param_references_target(config, target, ids)
        || configs
            .get(&target)
            .is_some_and(|other| is_door_config(other))
}

fn resolve_value(raw: &str, bindings: &HashMap<String, String>, config: &NamedConfig) -> String {
    let value = substitute(raw, bindings);
    let param = strip_loc_param(&value).or_else(|| strip_lc_param(&value));
    param
        .and_then(|key| config.loc_params.get(key.trim()))
        .cloned()
        .unwrap_or(value)
}

/// The `loc_param(<key>)` wrapper the engine substitutes at resolve time.
fn strip_loc_param(value: &str) -> Option<&str> {
    value
        .strip_prefix("loc_param(")
        .and_then(|inner| inner.strip_suffix(')'))
}

/// The `lc_param(loc_type,<key>)` wrapper form.
fn strip_lc_param(value: &str) -> Option<&str> {
    value
        .strip_prefix("lc_param(loc_type,")
        .and_then(|inner| inner.strip_suffix(')'))
}

/// Build a stable, sorted binding key for cycle detection.
fn binding_key(bindings: &HashMap<String, String>) -> Vec<(String, String)> {
    let mut key: Vec<(String, String)> = bindings
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    key.sort_unstable();
    key
}
fn operation_changes<'a>(
    name: &str,
    config: &NamedConfig,
    slot: Option<usize>,
    blocks: &ScriptBlockIndex<'a>,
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
    let mut pending: Vec<(&'a ScriptBlock, HashMap<String, String>)> = roots
        .into_iter()
        .flatten()
        .map(|block| (*block, HashMap::new()))
        .collect();
    let mut seen = HashSet::new();
    let mut changes_geometry = false;
    while let Some((block, bindings)) = pending.pop() {
        if !seen.insert((block as *const ScriptBlock, binding_key(&bindings))) {
            continue;
        }
        changes_geometry |= block.loc_deletes;
        // LOC_ADD supplies the replacement shape and placement explicitly.
        // LOC_CHANGE retains both, so only its config's collision can differ.
        changes_geometry |= loc_adds_change_geometry(block);
        // A target that cannot be resolved may change collision, so it counts
        // as a change (the conservative direction for an upper-bound mask).
        for target in &block.loc_changes {
            changes_geometry |=
                resolve_target_slot_or_flag(Some(target.as_str()), &bindings, config, ids, targets);
        }
        for args in &block.loc_adds {
            changes_geometry |= resolve_target_slot_or_flag(
                args.get(1).map(String::as_str),
                &bindings,
                config,
                ids,
                targets,
            );
        }
        queue_block_children(block, &bindings, config, blocks, &mut pending);
    }
    changes_geometry
}

/// Resolve a loc target name and record it. Returns true when the slot is
/// absent or the name cannot be resolved, which counts as a geometry change
/// (the conservative direction for an upper-bound mask).
fn resolve_target_slot_or_flag(
    raw: Option<&str>,
    bindings: &HashMap<String, String>,
    config: &NamedConfig,
    ids: &HashMap<String, i32>,
    targets: &mut HashSet<i32>,
) -> bool {
    match raw.and_then(|target| resolve_loc_name(&resolve_value(target, bindings, config), ids)) {
        Some(target) => {
            targets.insert(target);
            false
        }
        None => true,
    }
}

/// A LOC_ADD whose explicit coord, angle or shape differs from the engine
/// default changes the placed geometry. Each argument is checked flatly so no
/// closure nests inside another.
fn loc_adds_change_geometry(block: &ScriptBlock) -> bool {
    block.loc_adds.iter().any(|args| {
        let coord = args.first().map(String::as_str).unwrap_or("loc_coord");
        let angle = args.get(2).map(String::as_str).unwrap_or("loc_angle");
        let shape = args.get(3).map(String::as_str).unwrap_or("loc_shape");
        coord != "loc_coord" || angle != "loc_angle" || shape != "loc_shape"
    })
}

/// Queue the label, proc and gosub callees a block reaches, resolving their
/// arguments against the current bindings.
fn queue_block_children<'a>(
    block: &ScriptBlock,
    bindings: &HashMap<String, String>,
    config: &NamedConfig,
    blocks: &ScriptBlockIndex<'a>,
    pending: &mut Vec<(&'a ScriptBlock, HashMap<String, String>)>,
) {
    for (label, args) in &block.labels {
        let args: Vec<_> = args
            .iter()
            .map(|arg| resolve_value(arg, bindings, config))
            .collect();
        for label_block in blocks.get(&("label", label.as_str())).into_iter().flatten() {
            pending.push((*label_block, bind_params(&label_block.params, &args)));
        }
    }
    for (proc, args) in &block.proc_calls {
        let args: Vec<_> = args
            .iter()
            .map(|arg| resolve_value(arg, bindings, config))
            .collect();
        push_hunter_proc_blocks(proc, &args, &HashMap::new(), blocks, pending);
    }
    for args in &block.gosub_calls {
        let Some(proc) = args.first() else {
            continue;
        };
        let args: Vec<_> = args[1..]
            .iter()
            .map(|arg| resolve_value(arg, bindings, config))
            .collect();
        push_hunter_proc_blocks(proc, &args, &HashMap::new(), blocks, pending);
    }
}
