//! Inventory and entity action rows for the script snapshot: certificate and
//! positional-op helpers, the item/entity action collectors, and the inventory
//! row builders. Split from the snapshot root; every item here is JS/Luau
//! snapshot-posting infrastructure.

#[cfg(any(feature = "js", feature = "luau"))]
use api::obj_names::ObjNames;
#[cfg(any(feature = "js", feature = "luau"))]
use api::snapshot::{GameSnapshot, ItemView};
#[cfg(any(feature = "js", feature = "luau"))]
use script::native::snapshot_source::ItemRowInput;

/// Note-mode landing id for an unnoted obj (`ObjNames` reverse cert), else
/// the snapshot def's raw `certlink`.
#[cfg(any(feature = "js", feature = "luau"))]
fn posted_cert(obj_names: Option<&ObjNames>, def: &api::obj_names::ItemDefView) -> i32 {
    obj_names
        .and_then(|n| n.item(def.id))
        .map(|d| d.certificate_link)
        .filter(|&c| c >= 0)
        .unwrap_or(def.certificate_link)
}

#[cfg(any(feature = "js", feature = "luau"))]
fn posted_cert_id(obj_names: Option<&ObjNames>, id: i32) -> i32 {
    obj_names
        .and_then(|n| n.item(id))
        .map(|d| d.certificate_link)
        .filter(|&c| c >= 0)
        .unwrap_or(-1)
}

/// Bank and bank-side ops keep their 1-based slots on the wire: a native
/// action hole posts as an empty label, so a compat `InvButton` op index
/// names the slot the native row does. Trailing holes name no op and are
/// left off.
#[cfg(any(feature = "js", feature = "luau"))]
fn positional_ops(item: &ItemView) -> Vec<String> {
    let len = item
        .actions
        .iter()
        .rposition(Option::is_some)
        .map_or(0, |last| last + 1);
    item.actions[..len]
        .iter()
        .map(|action| action.as_deref().unwrap_or_default().to_owned())
        .collect()
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn actor_target_wire(target: Option<&api::snapshot::ActorTargetView>) -> (i32, i32) {
    match target {
        None => (0, -1),
        Some(t) => {
            let kind = match t.kind {
                api::snapshot::ActorKind::Npc => 1,
                api::snapshot::ActorKind::Player => 2,
            };
            (kind, t.index as i32)
        }
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
fn filtered_actions(actions: &[Option<String>]) -> Vec<String> {
    actions
        .iter()
        .filter_map(|a| a.as_deref().map(str::to_string))
        .collect()
}

/// Selects how `collect_item_ops` shapes each item's action strings.
#[cfg(any(feature = "js", feature = "luau"))]
#[derive(Clone, Copy)]
pub(super) enum ItemOpsMode {
    Filtered,
    Positional,
}

/// Selects whether entity action vectors retain `None` slots as `""` sentinels.
#[cfg(any(feature = "js", feature = "luau"))]
#[derive(Clone, Copy)]
pub(super) enum EntityActionsMode {
    Filtered,
    KeepHoles,
}

/// Selects whether `build_item_rows` retains the item's `component_id` or sets `-1`.
#[cfg(any(feature = "js", feature = "luau"))]
#[derive(Clone, Copy)]
pub(super) enum ComponentIdMode {
    Omit,
    Keep,
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn collect_item_ops(items: &[ItemView], mode: ItemOpsMode) -> Vec<Vec<String>> {
    items
        .iter()
        .map(|it| match mode {
            ItemOpsMode::Positional => positional_ops(it),
            ItemOpsMode::Filtered => filtered_actions(&it.actions),
        })
        .collect()
}

/// Keep each native op's position with the existing empty-string sentinel;
/// the shim filters it from the public actions while opIndex still sees the
/// original one-based slot numbers. FlatBuffers cannot carry null entries in
/// a string vector.
#[cfg(any(feature = "js", feature = "luau"))]
fn keep_hole_actions(actions: &[Option<String>]) -> Vec<String> {
    actions
        .iter()
        .map(|a| a.as_deref().unwrap_or_default().to_string())
        .collect()
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn collect_entity_actions<T>(
    items: &[T],
    actions_of: impl Fn(&T) -> &[Option<String>],
    mode: EntityActionsMode,
) -> Vec<Vec<String>> {
    items
        .iter()
        .map(|item| {
            let actions = actions_of(item);
            match mode {
                EntityActionsMode::KeepHoles => keep_hole_actions(actions),
                EntityActionsMode::Filtered => filtered_actions(actions),
            }
        })
        .collect()
}

/// The item's display name: the `ObjNames` reverse cert when present, else
/// the snapshot def's own name.
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn resolve_item_name<'a>(
    obj_names: Option<&'a ObjNames>,
    id: i32,
    fallback_name: Option<&'a str>,
) -> Option<&'a str> {
    obj_names.and_then(|names| names.name(id)).or(fallback_name)
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_item_rows<'a>(
    items: &'a [ItemView],
    ops_store: &'a [Vec<String>],
    obj_names: Option<&'a ObjNames>,
    mode: ComponentIdMode,
) -> Vec<ItemRowInput<'a>> {
    items
        .iter()
        .enumerate()
        .map(|(i, it)| ItemRowInput {
            name: resolve_item_name(obj_names, it.def.id, it.def.name.as_deref()),
            count: it.count,
            id: it.def.id,
            ops: &ops_store[i],
            noted: it.def.noted,
            cert: posted_cert(obj_names, &it.def),
            component_id: match mode {
                ComponentIdMode::Keep => it.component_id,
                ComponentIdMode::Omit => -1,
            },
            slot: it.slot,
        })
        .collect()
}

#[cfg(any(feature = "js", feature = "luau"))]
fn fallback_row<'a>(id: i32, count: i32, obj_names: Option<&'a ObjNames>) -> ItemRowInput<'a> {
    ItemRowInput {
        name: obj_names.and_then(|names| names.name(id)),
        count,
        id,
        ops: &[],
        noted: false,
        cert: posted_cert_id(obj_names, id),
        component_id: -1,
        slot: -1,
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_fallback_inv_rows<'a>(
    inv: Option<&[(i32, i32)]>,
    obj_names: Option<&'a ObjNames>,
) -> Vec<ItemRowInput<'a>> {
    let Some(rows) = inv else {
        return Vec::new();
    };
    rows.iter()
        .map(|(id, count)| fallback_row(*id, *count, obj_names))
        .collect()
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_inv_rows<'a>(
    snapshot: Option<&'a GameSnapshot>,
    ops_store: &'a [Vec<String>],
    inv: Option<&[(i32, i32)]>,
    obj_names: Option<&'a ObjNames>,
) -> Vec<ItemRowInput<'a>> {
    match snapshot {
        Some(s) if !s.inventory().is_empty() => {
            build_item_rows(s.inventory(), ops_store, obj_names, ComponentIdMode::Omit)
        }
        _ => build_fallback_inv_rows(inv, obj_names),
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn widget_items_relevant(s: &GameSnapshot) -> bool {
    s.shop().open
        || s.trade().offer_open
        || s.trade().confirm_open
        || matches!(s.modals().main, 6575 | 6412)
}
