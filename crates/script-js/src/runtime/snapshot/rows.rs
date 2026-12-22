//! The row and list builders: inventory and bank rows, stats, tiles and booths, quest and
//! NPC boxes, make products, bank stands and approaches, inspect hops, and chat and varp lists.

use super::fields::*;
use crate::js_engine::{Scope, Val};
use crate::materialize::js_values::js_string;

fn object<'js>(scope: &Scope<'js>) -> Result<crate::js_engine::Obj<'js>, String> {
    scope
        .new_object()
        .map_err(|_| "js object allocation failed".to_string())
}

fn array<'js>(scope: &Scope<'js>) -> Result<crate::js_engine::Arr<'js>, String> {
    scope
        .new_array()
        .map_err(|_| "js array allocation failed".to_string())
}

/// One `{id, name, ops, count, noted, cert, component_id, slot}` row from ItemView.
fn row_object<'js>(scope: &Scope<'js>, row: &crate::wire::Row<'_>) -> Result<Val<'js>, String> {
    let o = object(scope)?;
    match row.name() {
        Some(name) => set_str(scope, &o, "name", name)?,
        None => set_null(scope, &o, "name")?,
    }
    set_num(scope, &o, "count", row.count() as f64)?;
    set_num(scope, &o, "id", row.id() as f64)?;
    set(scope, &o, "ops", row_ops(scope, row)?)?;
    set_bool(scope, &o, "noted", row.noted())?;
    set_num(scope, &o, "cert", row.cert() as f64)?;
    if row.has_component_id() {
        let com_id = row.component_id() as f64;
        set_num(scope, &o, "component_id", com_id)?;
        set_num(scope, &o, "comId", com_id)?;
    }
    if row.has_slot() {
        set_num(scope, &o, "slot", row.slot() as f64)?;
    }
    Ok(o.into_val())
}

fn row_ops<'js>(scope: &Scope<'js>, row: &crate::wire::Row<'_>) -> Result<Val<'js>, String> {
    let ops_vec = row.ops();
    let ops = array(scope)?;
    for (i, op) in ops_vec.into_iter().flat_map(|ops| ops.iter()).enumerate() {
        push_index(scope, &ops, i, js_string(scope, op)?)?;
    }
    Ok(ops.into_val())
}

pub(super) fn row_array<'js, 'a>(
    scope: &Scope<'js>,
    rows: TableVector<'a, crate::wire::Row<'a>>,
) -> Result<Val<'js>, String> {
    let arr = array(scope)?;
    for (i, row) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        push_index(scope, &arr, i, row_object(scope, &row)?)?;
    }
    Ok(arr.into_val())
}

pub(super) fn stat_array<'js, 'a>(
    scope: &Scope<'js>,
    stats: TableVector<'a, crate::wire::Stat<'a>>,
) -> Result<Val<'js>, String> {
    let arr = array(scope)?;
    for (i, st) in stats.into_iter().flat_map(|stats| stats.iter()).enumerate() {
        let o = object(scope)?;
        set_num(scope, &o, "index", st.index() as f64)?;
        set_str(scope, &o, "name", st.name().unwrap_or_default())?;
        set_num(scope, &o, "xp", st.xp() as f64)?;
        set_num(scope, &o, "base", st.base() as f64)?;
        set_num(scope, &o, "effective", st.effective() as f64)?;
        push_index(scope, &arr, i, o.into_val())?;
    }
    Ok(arr.into_val())
}

pub(super) fn tile_object<'js>(
    scope: &Scope<'js>,
    t: &crate::wire::Tile<'_>,
) -> Result<Val<'js>, String> {
    tile_values_object(scope, t.x(), t.z(), t.level())
}

pub(super) fn tile_values_object<'js>(
    scope: &Scope<'js>,
    x_value: i32,
    z_value: i32,
    level_value: i32,
) -> Result<Val<'js>, String> {
    let o = object(scope)?;
    set_num(scope, &o, "x", x_value as f64)?;
    set_num(scope, &o, "z", z_value as f64)?;
    set_num(scope, &o, "level", level_value as f64)?;
    Ok(o.into_val())
}

pub(super) fn tile_array<'js, 'a>(
    scope: &Scope<'js>,
    tiles: TableVector<'a, crate::wire::Booth<'a>>,
) -> Result<Val<'js>, String> {
    let arr = array(scope)?;
    for (i, t) in tiles.into_iter().flat_map(|tiles| tiles.iter()).enumerate() {
        push_index(
            scope,
            &arr,
            i,
            tile_values_object(scope, t.x(), t.z(), t.level())?,
        )?;
    }
    Ok(arr.into_val())
}

pub(super) fn nearest_booth_object<'js>(
    scope: &Scope<'js>,
    nb: &crate::wire::NearestBooth<'_>,
) -> Result<Val<'js>, String> {
    let o = object(scope)?;
    set_num(scope, &o, "x", nb.x() as f64)?;
    set_num(scope, &o, "z", nb.z() as f64)?;
    set_num(scope, &o, "level", nb.level() as f64)?;
    set_num(scope, &o, "id", nb.id() as f64)?;
    set_str(scope, &o, "name", nb.name().unwrap_or_default())?;
    set_str(scope, &o, "op", nb.op().unwrap_or_default())?;
    Ok(o.into_val())
}

pub(super) fn widget_text_array<'js, 'a>(
    scope: &Scope<'js>,
    rows: TableVector<'a, crate::wire::WidgetText<'a>>,
) -> Result<Val<'js>, String> {
    let arr = array(scope)?;
    for (i, row) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        let o = object(scope)?;
        set_num(scope, &o, "component_id", row.component_id() as f64)?;
        let row_text = row.text().unwrap_or_default();
        let text = if row.item_count() >= 0 && row_text.is_empty() {
            scope.null()
        } else {
            js_string(scope, row_text)?
        };
        set(scope, &o, "text", text)?;
        set_num(scope, &o, "item_count", row.item_count() as f64)?;
        push_index(scope, &arr, i, o.into_val())?;
    }
    Ok(arr.into_val())
}

pub(super) fn quest_status_array<'js, 'a>(
    scope: &Scope<'js>,
    rows: TableVector<'a, crate::wire::QuestStatus<'a>>,
) -> Result<Val<'js>, String> {
    let arr = array(scope)?;
    for (i, row) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        let o = object(scope)?;
        set_str(scope, &o, "name", row.name().unwrap_or_default())?;
        set_str(scope, &o, "status", row.status().unwrap_or("unknown"))?;
        if let Some(component_id) = row.component_id() {
            set_num(scope, &o, "component_id", component_id as f64)?;
        }
        push_index(scope, &arr, i, o.into_val())?;
    }
    Ok(arr.into_val())
}

pub(super) fn carry_array<'js, 'a>(
    scope: &Scope<'js>,
    rows: TableVector<'a, crate::wire::Carry<'a>>,
) -> Result<Val<'js>, String> {
    let arr = array(scope)?;
    for (i, row) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        let o = object(scope)?;
        set_num(scope, &o, "id", row.id() as f64)?;
        set_num(scope, &o, "count", row.count() as f64)?;
        match row.name() {
            Some(name) => set_str(scope, &o, "name", name)?,
            None => set_null(scope, &o, "name")?,
        }
        push_index(scope, &arr, i, o.into_val())?;
    }
    Ok(arr.into_val())
}

/// The NPC boxes: each with its index and its point list (x, y pairs).
pub(super) fn npc_box_array<'js, 'a>(
    scope: &Scope<'js>,
    rows: TableVector<'a, crate::wire::NpcBox<'a>>,
) -> Result<Val<'js>, String> {
    let arr = array(scope)?;
    for (i, row) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        let o = object(scope)?;
        set_num(scope, &o, "index", row.index() as f64)?;
        let points = row.points();
        let point_count = points.as_ref().map_or(0, |points| points.len() / 2);
        let point_arr = array(scope)?;
        if let Some(points) = points {
            for j in 0..point_count {
                let point = object(scope)?;
                set_num(scope, &point, "x", points.get(j * 2) as f64)?;
                set_num(scope, &point, "y", points.get(j * 2 + 1) as f64)?;
                push_index(scope, &point_arr, j, point.into_val())?;
            }
        }
        set(scope, &o, "points", point_arr.into_val())?;
        push_index(scope, &arr, i, o.into_val())?;
    }
    Ok(arr.into_val())
}

pub(super) fn chat_option_array<'js, 'a>(
    scope: &Scope<'js>,
    opts: TableVector<'a, crate::wire::ChatOption<'a>>,
) -> Result<Val<'js>, String> {
    let arr = array(scope)?;
    for (i, opt) in opts.into_iter().flat_map(|opts| opts.iter()).enumerate() {
        let o = object(scope)?;
        set_str(scope, &o, "text", opt.text().unwrap_or_default())?;
        set_num(scope, &o, "comId", opt.com_id() as f64)?;
        push_index(scope, &arr, i, o.into_val())?;
    }
    Ok(arr.into_val())
}

/// The make products: each with its name, object id and its button rows.
pub(super) fn make_product_array<'js, 'a>(
    scope: &Scope<'js>,
    products: TableVector<'a, crate::wire::MakeProduct<'a>>,
) -> Result<Val<'js>, String> {
    let arr = array(scope)?;
    for (i, product) in products
        .into_iter()
        .flat_map(|products| products.iter())
        .enumerate()
    {
        let o = object(scope)?;
        set_str(scope, &o, "name", product.name().unwrap_or_default())?;
        set_num(scope, &o, "object_id", product.object_id() as f64)?;
        let buttons = array(scope)?;
        for (j, btn) in product
            .buttons()
            .into_iter()
            .flat_map(|buttons| buttons.iter())
            .enumerate()
        {
            let b = object(scope)?;
            set_num(scope, &b, "qty", btn.qty() as f64)?;
            set_num(scope, &b, "comId", btn.com_id() as f64)?;
            push_index(scope, &buttons, j, b.into_val())?;
        }
        set(scope, &o, "buttons", buttons.into_val())?;
        push_index(scope, &arr, i, o.into_val())?;
    }
    Ok(arr.into_val())
}

pub(super) fn varp_array<'js, 'a>(
    scope: &Scope<'js>,
    varps: TableVector<'a, crate::wire::Varp<'a>>,
) -> Result<Val<'js>, String> {
    let arr = array(scope)?;
    for (i, v) in varps.into_iter().flat_map(|varps| varps.iter()).enumerate() {
        let o = object(scope)?;
        set_num(scope, &o, "index", v.index() as f64)?;
        set_num(scope, &o, "value", v.value() as f64)?;
        push_index(scope, &arr, i, o.into_val())?;
    }
    Ok(arr.into_val())
}

pub(super) fn combat_style_array<'js, 'a>(
    scope: &Scope<'js>,
    styles: TableVector<'a, crate::wire::CombatStyle<'a>>,
) -> Result<Val<'js>, String> {
    let arr = array(scope)?;
    for (i, st) in styles
        .into_iter()
        .flat_map(|styles| styles.iter())
        .enumerate()
    {
        let o = object(scope)?;
        set_num(scope, &o, "mode", st.mode() as f64)?;
        set_str(scope, &o, "label", st.label().unwrap_or_default())?;
        set_num(scope, &o, "component_id", st.component_id() as f64)?;
        push_index(scope, &arr, i, o.into_val())?;
    }
    Ok(arr.into_val())
}

pub(super) fn side_tab_iface_array<'js, 'a>(
    scope: &Scope<'js>,
    tabs: TableVector<'a, crate::wire::SideTabIface<'a>>,
) -> Result<Val<'js>, String> {
    let arr = array(scope)?;
    for (i, t) in tabs.into_iter().flat_map(|tabs| tabs.iter()).enumerate() {
        let o = object(scope)?;
        set_num(scope, &o, "index", t.index() as f64)?;
        set_num(scope, &o, "id", t.id() as f64)?;
        push_index(scope, &arr, i, o.into_val())?;
    }
    Ok(arr.into_val())
}

pub(super) fn chat_line_array<'js, 'a>(
    scope: &Scope<'js>,
    lines: TableVector<'a, crate::wire::ChatLine<'a>>,
) -> Result<Val<'js>, String> {
    let arr = array(scope)?;
    for (i, line) in lines.into_iter().flat_map(|lines| lines.iter()).enumerate() {
        let o = object(scope)?;
        set_num(scope, &o, "seq", line.seq() as f64)?;
        set_str(scope, &o, "text", line.text().unwrap_or_default())?;
        set_num(scope, &o, "type", line.type_() as f64)?;
        if let Some(username) = line.username() {
            set_str(scope, &o, "username", username)?;
        }
        push_index(scope, &arr, i, o.into_val())?;
    }
    Ok(arr.into_val())
}

pub(super) fn bank_stand_array<'js, 'a>(
    scope: &Scope<'js>,
    stands: TableVector<'a, crate::wire::BankStand<'a>>,
) -> Result<Val<'js>, String> {
    let arr = array(scope)?;
    for (i, s) in stands
        .into_iter()
        .flat_map(|stands| stands.iter())
        .enumerate()
    {
        let o = object(scope)?;
        set_str(scope, &o, "name", s.name().unwrap_or_default())?;
        set_num(scope, &o, "x", s.x() as f64)?;
        set_num(scope, &o, "z", s.z() as f64)?;
        set_num(scope, &o, "level", s.level() as f64)?;
        set_str(scope, &o, "kind", s.kind().unwrap_or_default())?;
        set_num(scope, &o, "op", s.op() as f64)?;
        match s.choose() {
            Some(choose) => set_str(scope, &o, "choose", choose)?,
            None => set_null(scope, &o, "choose")?,
        }
        push_index(scope, &arr, i, o.into_val())?;
    }
    Ok(arr.into_val())
}

pub(super) fn bank_approach_array<'js, 'a>(
    scope: &Scope<'js>,
    rows: TableVector<'a, crate::wire::BankApproach<'a>>,
) -> Result<Val<'js>, String> {
    let arr = array(scope)?;
    for (i, row) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        let o = object(scope)?;
        set_num(scope, &o, "loc_id", row.loc_id() as f64)?;
        set_num(scope, &o, "x", row.x() as f64)?;
        set_num(scope, &o, "z", row.z() as f64)?;
        set_num(scope, &o, "level", row.level() as f64)?;
        set_bool(scope, &o, "can_operate", row.can_operate())?;
        set_bool(scope, &o, "dest_ok", row.dest_ok())?;
        set_num(scope, &o, "dest_x", row.dest_x() as f64)?;
        set_num(scope, &o, "dest_z", row.dest_z() as f64)?;
        set_num(scope, &o, "dest_level", row.dest_level() as f64)?;
        push_index(scope, &arr, i, o.into_val())?;
    }
    Ok(arr.into_val())
}

/// The inspect hops of a route record: each with its kind, location, action and both ends.
pub(super) fn inspect_hop_array<'js, 'a>(
    scope: &Scope<'js>,
    rows: TableVector<'a, crate::wire::InspectHop<'a>>,
) -> Result<Val<'js>, String> {
    let arr = array(scope)?;
    for (i, row) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        let o = object(scope)?;
        set_str(scope, &o, "kind", row.kind().unwrap_or_default())?;
        set_num(scope, &o, "locId", row.loc_id() as f64)?;
        set_str(scope, &o, "locName", row.loc_name().unwrap_or_default())?;
        set_str(scope, &o, "action", row.action().unwrap_or_default())?;
        set_num(scope, &o, "option", row.option() as f64)?;
        let from = hop_point(
            scope,
            row.from_x() as f64,
            row.from_z() as f64,
            row.from_level() as f64,
        )?;
        set(scope, &o, "from", from)?;
        let to = hop_point(
            scope,
            row.to_x() as f64,
            row.to_z() as f64,
            row.to_level() as f64,
        )?;
        set(scope, &o, "to", to)?;
        set_num(scope, &o, "ticks", row.ticks() as f64)?;
        push_index(scope, &arr, i, o.into_val())?;
    }
    Ok(arr.into_val())
}

fn hop_point<'js>(scope: &Scope<'js>, x: f64, z: f64, level: f64) -> Result<Val<'js>, String> {
    let o = object(scope)?;
    set_num(scope, &o, "x", x)?;
    set_num(scope, &o, "z", z)?;
    set_num(scope, &o, "level", level)?;
    Ok(o.into_val())
}
