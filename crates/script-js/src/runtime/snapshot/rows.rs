//! The row and list builders: inventory and bank rows, stats, tiles and booths, quest and
//! NPC boxes, make products, bank stands and approaches, inspect hops, and chat and varp lists.

use super::fields::*;
use crate::materialize::js_values::js_string;

/// One `{id, name, ops, count, noted, cert, component_id, slot}` row from ItemView.
fn row_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: &crate::wire::Row<'_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let o = v8::Object::new(scope);
    match row.name() {
        Some(name) => set_str(scope, o, "name", name)?,
        None => set_null(scope, o, "name")?,
    }
    set_num(scope, o, "count", row.count() as f64)?;
    set_num(scope, o, "id", row.id() as f64)?;
    let ops = row_ops(scope, row)?;
    set(scope, o, "ops", ops)?;
    set_bool(scope, o, "noted", row.noted())?;
    set_num(scope, o, "cert", row.cert() as f64)?;
    if row.has_component_id() {
        set_num(scope, o, "component_id", row.component_id() as f64)?;
    }
    if row.has_slot() {
        set_num(scope, o, "slot", row.slot() as f64)?;
    }
    Ok(o.into())
}

/// The operation strings of an item row.
fn row_ops<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: &crate::wire::Row<'_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let ops_vec = row.ops();
    let ops = v8::Array::new(scope, ops_vec.as_ref().map_or(0, |ops| ops.len()) as i32);
    for (i, op) in ops_vec.into_iter().flat_map(|ops| ops.iter()).enumerate() {
        let a = js_string(scope, op)?;
        push_index(scope, ops, i, a)?;
    }
    Ok(ops.into())
}

pub(super) fn row_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: TableVector<'a, crate::wire::Row<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, rows.as_ref().map_or(0, |rows| rows.len()) as i32);
    for (i, row) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        let row = row_object(scope, &row)?;
        push_index(scope, arr, i, row)?;
    }
    Ok(arr.into())
}

pub(super) fn stat_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    stats: TableVector<'a, crate::wire::Stat<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, stats.as_ref().map_or(0, |stats| stats.len()) as i32);
    for (i, st) in stats.into_iter().flat_map(|stats| stats.iter()).enumerate() {
        let o = stat_object(scope, &st)?;
        push_index(scope, arr, i, o)?;
    }
    Ok(arr.into())
}

fn stat_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    st: &crate::wire::Stat<'_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let o = v8::Object::new(scope);
    set_num(scope, o, "index", st.index() as f64)?;
    set_str(scope, o, "name", st.name().unwrap_or_default())?;
    set_num(scope, o, "xp", st.xp() as f64)?;
    set_num(scope, o, "base", st.base() as f64)?;
    set_num(scope, o, "effective", st.effective() as f64)?;
    Ok(o.into())
}

pub(super) fn tile_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    t: &crate::wire::Tile<'_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    tile_values_object(scope, t.x(), t.z(), t.level())
}

pub(super) fn tile_values_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    x_value: i32,
    z_value: i32,
    level_value: i32,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let o = v8::Object::new(scope);
    set_num(scope, o, "x", x_value as f64)?;
    set_num(scope, o, "z", z_value as f64)?;
    set_num(scope, o, "level", level_value as f64)?;
    Ok(o.into())
}

pub(super) fn tile_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    tiles: TableVector<'a, crate::wire::Booth<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, tiles.as_ref().map_or(0, |tiles| tiles.len()) as i32);
    for (i, t) in tiles.into_iter().flat_map(|tiles| tiles.iter()).enumerate() {
        let t = tile_values_object(scope, t.x(), t.z(), t.level())?;
        push_index(scope, arr, i, t)?;
    }
    Ok(arr.into())
}

pub(super) fn nearest_booth_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    nb: &crate::wire::NearestBooth<'_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let o = v8::Object::new(scope);
    set_num(scope, o, "x", nb.x() as f64)?;
    set_num(scope, o, "z", nb.z() as f64)?;
    set_num(scope, o, "level", nb.level() as f64)?;
    set_num(scope, o, "id", nb.id() as f64)?;
    set_str(scope, o, "name", nb.name().unwrap_or_default())?;
    set_str(scope, o, "op", nb.op().unwrap_or_default())?;
    Ok(o.into())
}

pub(super) fn widget_text_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: TableVector<'a, crate::wire::WidgetText<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, rows.as_ref().map_or(0, |rows| rows.len()) as i32);
    for (i, row) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        let o = v8::Object::new(scope);
        set_num(scope, o, "component_id", row.component_id() as f64)?;
        // An inventory component (a posted item count) has no text: frozen
        // `reader.ifText` reads null for it, never ''.
        let row_text = row.text().unwrap_or_default();
        let text = if row.item_count() >= 0 && row_text.is_empty() {
            v8::null(scope).into()
        } else {
            js_string(scope, row_text)?
        };
        set(scope, o, "text", text)?;
        set_num(scope, o, "item_count", row.item_count() as f64)?;
        push_index(scope, arr, i, o.into())?;
    }
    Ok(arr.into())
}

pub(super) fn quest_status_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: TableVector<'a, crate::wire::QuestStatus<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, rows.as_ref().map_or(0, |rows| rows.len()) as i32);
    for (i, row) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        let o = v8::Object::new(scope);
        set_str(scope, o, "name", row.name().unwrap_or_default())?;
        set_str(scope, o, "status", row.status().unwrap_or("unknown"))?;
        // Only a posted id becomes a property. An absent slot is "no click
        // target" — not `0`, and not a sentinel the page could click.
        if let Some(component_id) = row.component_id() {
            set_num(scope, o, "component_id", component_id as f64)?;
        }
        push_index(scope, arr, i, o.into())?;
    }
    Ok(arr.into())
}

pub(super) fn carry_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: TableVector<'a, crate::wire::Carry<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, rows.as_ref().map_or(0, |rows| rows.len()) as i32);
    for (i, row) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        let o = v8::Object::new(scope);
        set_num(scope, o, "id", row.id() as f64)?;
        set_num(scope, o, "count", row.count() as f64)?;
        match row.name() {
            Some(name) => set_str(scope, o, "name", name)?,
            None => set_null(scope, o, "name")?,
        }
        push_index(scope, arr, i, o.into())?;
    }
    Ok(arr.into())
}

/// The NPC boxes: each with its index and its point list (x, y pairs).
pub(super) fn npc_box_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: TableVector<'a, crate::wire::NpcBox<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, rows.as_ref().map_or(0, |rows| rows.len()) as i32);
    for (i, row) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        let o = npc_box_object(scope, &row)?;
        push_index(scope, arr, i, o)?;
    }
    Ok(arr.into())
}

fn npc_box_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: &crate::wire::NpcBox<'_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let o = v8::Object::new(scope);
    set_num(scope, o, "index", row.index() as f64)?;
    let points = npc_points(scope, row)?;
    set(scope, o, "points", points)?;
    Ok(o.into())
}

fn npc_points<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: &crate::wire::NpcBox<'_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let points = row.points();
    let point_count = points.as_ref().map_or(0, |points| points.len() / 2);
    let point_arr = v8::Array::new(scope, point_count as i32);
    if let Some(points) = points {
        for j in 0..point_count {
            let point = v8::Object::new(scope);
            set_num(scope, point, "x", points.get(j * 2) as f64)?;
            set_num(scope, point, "y", points.get(j * 2 + 1) as f64)?;
            push_index(scope, point_arr, j, point.into())?;
        }
    }
    Ok(point_arr.into())
}

pub(super) fn chat_option_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    opts: TableVector<'a, crate::wire::ChatOption<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, opts.as_ref().map_or(0, |opts| opts.len()) as i32);
    for (i, opt) in opts.into_iter().flat_map(|opts| opts.iter()).enumerate() {
        let o = v8::Object::new(scope);
        set_str(scope, o, "text", opt.text().unwrap_or_default())?;
        set_num(scope, o, "comId", opt.com_id() as f64)?;
        push_index(scope, arr, i, o.into())?;
    }
    Ok(arr.into())
}

/// The make products: each with its name, object id and its button rows.
pub(super) fn make_product_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    products: TableVector<'a, crate::wire::MakeProduct<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(
        scope,
        products.as_ref().map_or(0, |products| products.len()) as i32,
    );
    for (i, product) in products
        .into_iter()
        .flat_map(|products| products.iter())
        .enumerate()
    {
        let o = make_product_object(scope, &product)?;
        push_index(scope, arr, i, o)?;
    }
    Ok(arr.into())
}

fn make_product_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    product: &crate::wire::MakeProduct<'_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let o = v8::Object::new(scope);
    set_str(scope, o, "name", product.name().unwrap_or_default())?;
    set_num(scope, o, "object_id", product.object_id() as f64)?;
    let buttons = make_product_buttons(scope, product)?;
    set(scope, o, "buttons", buttons)?;
    Ok(o.into())
}

fn make_product_buttons<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    product: &crate::wire::MakeProduct<'_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let product_buttons = product.buttons();
    let buttons = v8::Array::new(
        scope,
        product_buttons.as_ref().map_or(0, |buttons| buttons.len()) as i32,
    );
    for (j, btn) in product_buttons
        .into_iter()
        .flat_map(|buttons| buttons.iter())
        .enumerate()
    {
        let b = v8::Object::new(scope);
        set_num(scope, b, "qty", btn.qty() as f64)?;
        set_num(scope, b, "comId", btn.com_id() as f64)?;
        push_index(scope, buttons, j, b.into())?;
    }
    Ok(buttons.into())
}

pub(super) fn varp_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    varps: TableVector<'a, crate::wire::Varp<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, varps.as_ref().map_or(0, |varps| varps.len()) as i32);
    for (i, v) in varps.into_iter().flat_map(|varps| varps.iter()).enumerate() {
        let o = v8::Object::new(scope);
        set_num(scope, o, "index", v.index() as f64)?;
        set_num(scope, o, "value", v.value() as f64)?;
        push_index(scope, arr, i, o.into())?;
    }
    Ok(arr.into())
}

pub(super) fn combat_style_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    styles: TableVector<'a, crate::wire::CombatStyle<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(
        scope,
        styles.as_ref().map_or(0, |styles| styles.len()) as i32,
    );
    for (i, st) in styles
        .into_iter()
        .flat_map(|styles| styles.iter())
        .enumerate()
    {
        let o = v8::Object::new(scope);
        set_num(scope, o, "mode", st.mode() as f64)?;
        set_str(scope, o, "label", st.label().unwrap_or_default())?;
        set_num(scope, o, "component_id", st.component_id() as f64)?;
        push_index(scope, arr, i, o.into())?;
    }
    Ok(arr.into())
}

pub(super) fn side_tab_iface_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    tabs: TableVector<'a, crate::wire::SideTabIface<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, tabs.as_ref().map_or(0, |tabs| tabs.len()) as i32);
    for (i, t) in tabs.into_iter().flat_map(|tabs| tabs.iter()).enumerate() {
        let o = v8::Object::new(scope);
        set_num(scope, o, "index", t.index() as f64)?;
        set_num(scope, o, "id", t.id() as f64)?;
        push_index(scope, arr, i, o.into())?;
    }
    Ok(arr.into())
}

pub(super) fn chat_line_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    lines: TableVector<'a, crate::wire::ChatLine<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, lines.as_ref().map_or(0, |lines| lines.len()) as i32);
    for (i, line) in lines.into_iter().flat_map(|lines| lines.iter()).enumerate() {
        let o = v8::Object::new(scope);
        set_num(scope, o, "seq", line.seq() as f64)?;
        set_str(scope, o, "text", line.text().unwrap_or_default())?;
        set_num(scope, o, "type", line.type_() as f64)?;
        if let Some(username) = line.username() {
            set_str(scope, o, "username", username)?;
        }
        push_index(scope, arr, i, o.into())?;
    }
    Ok(arr.into())
}

pub(super) fn bank_stand_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    stands: TableVector<'a, crate::wire::BankStand<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(
        scope,
        stands.as_ref().map_or(0, |stands| stands.len()) as i32,
    );
    for (i, s) in stands
        .into_iter()
        .flat_map(|stands| stands.iter())
        .enumerate()
    {
        let o = bank_stand_object(scope, &s)?;
        push_index(scope, arr, i, o)?;
    }
    Ok(arr.into())
}

fn bank_stand_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    s: &crate::wire::BankStand<'_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let o = v8::Object::new(scope);
    set_str(scope, o, "name", s.name().unwrap_or_default())?;
    set_num(scope, o, "x", s.x() as f64)?;
    set_num(scope, o, "z", s.z() as f64)?;
    set_num(scope, o, "level", s.level() as f64)?;
    set_str(scope, o, "kind", s.kind().unwrap_or_default())?;
    set_num(scope, o, "op", s.op() as f64)?;
    match s.choose() {
        Some(choose) => set_str(scope, o, "choose", choose)?,
        None => set_null(scope, o, "choose")?,
    }
    Ok(o.into())
}

pub(super) fn bank_approach_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: TableVector<'a, crate::wire::BankApproach<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, rows.as_ref().map_or(0, |rows| rows.len()) as i32);
    for (i, row) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        let o = bank_approach_object(scope, &row)?;
        push_index(scope, arr, i, o)?;
    }
    Ok(arr.into())
}

fn bank_approach_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: &crate::wire::BankApproach<'_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let o = v8::Object::new(scope);
    set_num(scope, o, "loc_id", row.loc_id() as f64)?;
    set_num(scope, o, "x", row.x() as f64)?;
    set_num(scope, o, "z", row.z() as f64)?;
    set_num(scope, o, "level", row.level() as f64)?;
    set_bool(scope, o, "can_operate", row.can_operate())?;
    set_bool(scope, o, "dest_ok", row.dest_ok())?;
    set_num(scope, o, "dest_x", row.dest_x() as f64)?;
    set_num(scope, o, "dest_z", row.dest_z() as f64)?;
    set_num(scope, o, "dest_level", row.dest_level() as f64)?;
    Ok(o.into())
}

/// The inspect hops of a route record: each with its kind, location, action and both ends.
pub(super) fn inspect_hop_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: TableVector<'a, crate::wire::InspectHop<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, rows.as_ref().map_or(0, |rows| rows.len()) as i32);
    for (i, row) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        let o = inspect_hop_object(scope, &row)?;
        push_index(scope, arr, i, o)?;
    }
    Ok(arr.into())
}

fn inspect_hop_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: &crate::wire::InspectHop<'_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let o = v8::Object::new(scope);
    set_str(scope, o, "kind", row.kind().unwrap_or_default())?;
    set_num(scope, o, "locId", row.loc_id() as f64)?;
    set_str(scope, o, "locName", row.loc_name().unwrap_or_default())?;
    set_str(scope, o, "action", row.action().unwrap_or_default())?;
    set_num(scope, o, "option", row.option() as f64)?;
    let from = hop_point(
        scope,
        row.from_x() as f64,
        row.from_z() as f64,
        row.from_level() as f64,
    )?;
    set(scope, o, "from", from)?;
    let to = hop_point(
        scope,
        row.to_x() as f64,
        row.to_z() as f64,
        row.to_level() as f64,
    )?;
    set(scope, o, "to", to)?;
    set_num(scope, o, "ticks", row.ticks() as f64)?;
    Ok(o.into())
}

fn hop_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    x: f64,
    z: f64,
    level: f64,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let o = v8::Object::new(scope);
    set_num(scope, o, "x", x)?;
    set_num(scope, o, "z", z)?;
    set_num(scope, o, "level", level)?;
    Ok(o.into())
}
