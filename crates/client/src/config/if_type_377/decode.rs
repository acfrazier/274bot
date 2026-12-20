use super::super::config_377::{DecodeError377, DecodeErrorKind377, Reader377};
use super::{IfType377, SpriteRef377};

impl IfType377 {
    /// Decode one component body. The body starts at Java's `type` byte and
    /// excludes the component ID and the layer prefix.
    pub fn decode(id: i32, layer: i32, buf: &mut Reader377<'_>) -> Result<Self, DecodeError377> {
        let mut component = Self {
            id,
            layer,
            ..Self::default()
        };

        decode_header(&mut component, buf)?;
        decode_comparators(&mut component, buf)?;
        decode_scripts(&mut component, buf)?;
        decode_type_fields(&mut component, buf)?;
        decode_button_fields(&mut component, buf)?;

        Ok(component)
    }
}

fn decode_header(component: &mut IfType377, buf: &mut Reader377<'_>) -> Result<(), DecodeError377> {
    component.r#type = buf.g1()?;
    component.button_type = buf.g1()?;
    component.client_code = buf.g2()?;
    component.width = buf.g2()?;
    component.height = buf.g2()?;
    component.trans = buf.g1b()?;
    component.overlayer = read_optional_id(buf)?;
    Ok(())
}

fn decode_comparators(
    component: &mut IfType377,
    buf: &mut Reader377<'_>,
) -> Result<(), DecodeError377> {
    let count = buf.g1()? as usize;
    if count == 0 {
        return Ok(());
    }
    let mut comparators = Vec::with_capacity(count);
    let mut operands = Vec::with_capacity(count);
    for _ in 0..count {
        comparators.push(buf.g1()?);
        operands.push(buf.g2()?);
    }
    component.script_comparator = Some(comparators);
    component.script_operand = Some(operands);
    Ok(())
}

fn decode_scripts(
    component: &mut IfType377,
    buf: &mut Reader377<'_>,
) -> Result<(), DecodeError377> {
    let count = buf.g1()? as usize;
    if count == 0 {
        return Ok(());
    }
    let mut scripts = Vec::with_capacity(count);
    for _ in 0..count {
        let word_count = buf.g2()? as usize;
        let mut words = Vec::with_capacity(word_count);
        for _ in 0..word_count {
            words.push(buf.g2()?);
        }
        scripts.push(words);
    }
    component.scripts = Some(scripts);
    Ok(())
}

fn decode_type_fields(
    component: &mut IfType377,
    buf: &mut Reader377<'_>,
) -> Result<(), DecodeError377> {
    decode_type_layout(component, buf)?;
    decode_type_payload(component, buf)
}

fn decode_type_layout(
    component: &mut IfType377,
    buf: &mut Reader377<'_>,
) -> Result<(), DecodeError377> {
    if component.r#type == 0 {
        decode_layer_children(component, buf)?;
    }
    if component.r#type == 1 {
        component.field_707 = buf.g2()?;
        component.field_715 = buf.g1()? == 1;
    }
    if component.r#type == 2 {
        decode_inventory(component, buf)?;
    }
    if component.r#type == 3 {
        component.fill = buf.g1()? == 1;
    }
    if component.r#type == 4 || component.r#type == 1 {
        decode_font_style(component, buf)?;
    }
    Ok(())
}

fn decode_type_payload(
    component: &mut IfType377,
    buf: &mut Reader377<'_>,
) -> Result<(), DecodeError377> {
    if component.r#type == 4 {
        component.text = Some(buf.gjstr()?);
        component.active_text = Some(buf.gjstr()?);
    }
    if component.r#type == 1 || component.r#type == 3 || component.r#type == 4 {
        component.colour = buf.g4()?;
    }
    if component.r#type == 3 || component.r#type == 4 {
        decode_extra_colours(component, buf)?;
    }
    if component.r#type == 5 {
        decode_graphic(component, buf)?;
    }
    if component.r#type == 6 {
        decode_model(component, buf)?;
    }
    if component.r#type == 7 {
        decode_text_inventory(component, buf)?;
    }
    if component.r#type == 8 {
        component.text = Some(buf.gjstr()?);
    }
    Ok(())
}

fn decode_layer_children(
    component: &mut IfType377,
    buf: &mut Reader377<'_>,
) -> Result<(), DecodeError377> {
    component.scroll = buf.g2()?;
    component.hide = buf.g1()? == 1;
    let child_count = buf.g2()? as usize;
    let mut children = Vec::with_capacity(child_count);
    let mut child_x = Vec::with_capacity(child_count);
    let mut child_y = Vec::with_capacity(child_count);
    for _ in 0..child_count {
        children.push(buf.g2()?);
        child_x.push(buf.g2b()?);
        child_y.push(buf.g2b()?);
    }
    component.children = Some(children);
    component.child_x = Some(child_x);
    component.child_y = Some(child_y);
    Ok(())
}

fn decode_inventory(
    component: &mut IfType377,
    buf: &mut Reader377<'_>,
) -> Result<(), DecodeError377> {
    allocate_inventory_slots(component, buf)?;
    component.draggable = buf.g1()? == 1;
    component.interactable = buf.g1()? == 1;
    component.usable = buf.g1()? == 1;
    component.swappable = buf.g1()? == 1;
    component.margin_x = buf.g1()?;
    component.margin_y = buf.g1()?;
    decode_inv_slot_graphics(component, buf)?;
    component.iop = Some(read_iop(buf)?);
    Ok(())
}

fn decode_inv_slot_graphics(
    component: &mut IfType377,
    buf: &mut Reader377<'_>,
) -> Result<(), DecodeError377> {
    let mut offset_x = vec![0; 20];
    let mut offset_y = vec![0; 20];
    let mut graphics = Vec::with_capacity(20);
    for (slot_x, slot_y) in offset_x.iter_mut().zip(offset_y.iter_mut()) {
        if buf.g1()? == 1 {
            *slot_x = buf.g2b()?;
            *slot_y = buf.g2b()?;
            graphics.push(sprite_ref(buf.gjstr()?, buf)?);
        } else {
            graphics.push(None);
        }
    }
    component.inv_slot_offset_x = Some(offset_x);
    component.inv_slot_offset_y = Some(offset_y);
    component.inv_slot_graphic = Some(graphics);
    Ok(())
}

fn decode_graphic(
    component: &mut IfType377,
    buf: &mut Reader377<'_>,
) -> Result<(), DecodeError377> {
    component.graphic = sprite_ref(buf.gjstr()?, buf)?;
    component.active_graphic = sprite_ref(buf.gjstr()?, buf)?;
    Ok(())
}

fn decode_model(component: &mut IfType377, buf: &mut Reader377<'_>) -> Result<(), DecodeError377> {
    read_optional_model(buf, &mut component.model_type, &mut component.model)?;
    read_optional_model(
        buf,
        &mut component.active_model_type,
        &mut component.active_model,
    )?;
    component.anim = read_optional_id(buf)?;
    component.active_anim = read_optional_id(buf)?;
    component.zoom = buf.g2()?;
    component.xan = buf.g2()?;
    component.yan = buf.g2()?;
    Ok(())
}

fn decode_text_inventory(
    component: &mut IfType377,
    buf: &mut Reader377<'_>,
) -> Result<(), DecodeError377> {
    allocate_inventory_slots(component, buf)?;
    decode_font_style(component, buf)?;
    component.colour = buf.g4()?;
    component.margin_x = buf.g2b()?;
    component.margin_y = buf.g2b()?;
    component.interactable = buf.g1()? == 1;
    component.iop = Some(read_iop(buf)?);
    Ok(())
}

fn decode_font_style(
    component: &mut IfType377,
    buf: &mut Reader377<'_>,
) -> Result<(), DecodeError377> {
    component.center = buf.g1()? == 1;
    component.font_index = buf.g1()?;
    component.shadowed = buf.g1()? == 1;
    Ok(())
}

fn decode_extra_colours(
    component: &mut IfType377,
    buf: &mut Reader377<'_>,
) -> Result<(), DecodeError377> {
    component.active_colour = buf.g4()?;
    component.over_colour = buf.g4()?;
    component.active_over_colour = buf.g4()?;
    Ok(())
}

fn decode_button_fields(
    component: &mut IfType377,
    buf: &mut Reader377<'_>,
) -> Result<(), DecodeError377> {
    if component.button_type == 2 || component.r#type == 2 {
        component.target_verb = Some(buf.gjstr()?);
        component.target_text = Some(buf.gjstr()?);
        component.target_mask = buf.g2()?;
    }

    if let Some(default_option) = default_button_option(component.button_type) {
        let option = buf.gjstr()?;
        component.option = Some(if option.is_empty() {
            default_option.to_owned()
        } else {
            option
        });
    }
    Ok(())
}

fn default_button_option(button_type: i32) -> Option<&'static str> {
    match button_type {
        1 => Some("Ok"),
        4 | 5 => Some("Select"),
        6 => Some("Continue"),
        _ => None,
    }
}

fn read_optional_id(buf: &mut Reader377<'_>) -> Result<i32, DecodeError377> {
    let hi = buf.g1()?;
    if hi == 0 {
        Ok(-1)
    } else {
        Ok(((hi - 1) << 8) + buf.g1()?)
    }
}

fn read_optional_model(
    buf: &mut Reader377<'_>,
    model_type: &mut i32,
    model: &mut i32,
) -> Result<(), DecodeError377> {
    let hi = buf.g1()?;
    if hi != 0 {
        *model_type = 1;
        *model = ((hi - 1) << 8) + buf.g1()?;
    }
    Ok(())
}

fn allocate_inventory_slots(
    component: &mut IfType377,
    buf: &Reader377<'_>,
) -> Result<(), DecodeError377> {
    let slot_count = inventory_slot_count(buf, component.width, component.height)?;
    component.inv_slot_obj_id = Some(zeroed_slots(buf, slot_count)?);
    component.inv_slot_obj_count = Some(zeroed_slots(buf, slot_count)?);
    Ok(())
}

fn inventory_slot_count(
    buf: &Reader377<'_>,
    width: i32,
    height: i32,
) -> Result<usize, DecodeError377> {
    let product = width.checked_mul(height).ok_or_else(|| {
        buf.error(DecodeErrorKind377::InvalidValue(
            "inventory slot count overflow",
        ))
    })?;
    usize::try_from(product).map_err(|_| {
        buf.error(DecodeErrorKind377::InvalidValue(
            "negative inventory slot count",
        ))
    })
}

fn zeroed_slots(buf: &Reader377<'_>, count: usize) -> Result<Vec<i32>, DecodeError377> {
    let mut slots = Vec::new();
    slots.try_reserve_exact(count).map_err(|_| {
        buf.error(DecodeErrorKind377::InvalidValue(
            "inventory slot allocation failed",
        ))
    })?;
    slots.resize(count, 0);
    Ok(slots)
}

fn read_iop(buf: &mut Reader377<'_>) -> Result<[Option<String>; 5], DecodeError377> {
    let mut actions = std::array::from_fn(|_| None);
    for action in &mut actions {
        let text = buf.gjstr()?;
        if !text.is_empty() {
            *action = Some(text);
        }
    }
    Ok(actions)
}

fn sprite_ref(raw: String, buf: &Reader377<'_>) -> Result<Option<SpriteRef377>, DecodeError377> {
    if raw.is_empty() {
        return Ok(None);
    }
    let Some(separator) = raw.rfind(',') else {
        return Err(buf.error(DecodeErrorKind377::InvalidValue(
            "sprite reference lacks index separator",
        )));
    };
    let index = raw[separator + 1..].parse::<i32>().map_err(|_| {
        buf.error(DecodeErrorKind377::InvalidValue(
            "sprite reference has invalid index",
        ))
    })?;
    Ok(Some(SpriteRef377 {
        name: raw[..separator].to_owned(),
        index,
    }))
}
