use std::sync::Arc;

use super::super::if_type::{IfType, IfTypeMut};
use super::super::if_type_377::{IfType377, InterfaceArchive377, SpriteRef377};
use super::{
    IfType1Fields377, INTERFACE_NULL_ACTIVE_TEXT_377, INTERFACE_NULL_IOP_377,
    INTERFACE_NULL_OPTION_377, INTERFACE_NULL_TARGET_TEXT_377, INTERFACE_NULL_TARGET_VERB_377,
    INTERFACE_NULL_TEXT_377,
};

pub(super) struct AdaptedInterfaces377 {
    pub(super) ifaces: Vec<Option<Box<IfType>>>,
    pub(super) ifaces_mut: Vec<Option<Arc<IfTypeMut>>>,
    pub(super) type1_fields: Vec<Option<IfType1Fields377>>,
    pub(super) null_string_masks: Vec<u8>,
}

pub(super) fn adapt_interfaces_377(
    archive: InterfaceArchive377,
) -> Result<AdaptedInterfaces377, String> {
    let total = archive.declared_total();
    let mut ifaces = Vec::with_capacity(total);
    let mut ifaces_mut = Vec::with_capacity(total);
    let mut type1_fields = Vec::with_capacity(total);
    let mut null_string_masks = vec![0; total];
    ifaces.resize_with(total, || None);
    ifaces_mut.resize_with(total, || None);
    type1_fields.resize_with(total, || None);

    for id in 0..total {
        let component = archive
            .get(id as i32)
            .map_err(|error| format!("interface component {id}: {error}"))?;
        let Some(component) = component else {
            continue;
        };
        if component.r#type == 1 {
            type1_fields[id] = Some(IfType1Fields377 {
                field_707: component.field_707,
                field_715: component.field_715,
            });
        }
        null_string_masks[id] = interface_null_string_mask_377(&component);
        let (component, overlay) = into_interface_parts(&component);
        ifaces[id] = Some(Box::new(component));
        ifaces_mut[id] = Some(Arc::new(overlay));
    }

    Ok(AdaptedInterfaces377 {
        ifaces,
        ifaces_mut,
        type1_fields,
        null_string_masks,
    })
}

fn interface_null_string_mask_377(source: &IfType377) -> u8 {
    let mut mask = 0;
    if source.text.is_none() {
        mask |= INTERFACE_NULL_TEXT_377;
    }
    if source.active_text.is_none() {
        mask |= INTERFACE_NULL_ACTIVE_TEXT_377;
    }
    if source.target_verb.is_none() {
        mask |= INTERFACE_NULL_TARGET_VERB_377;
    }
    if source.target_text.is_none() {
        mask |= INTERFACE_NULL_TARGET_TEXT_377;
    }
    if source.option.is_none() {
        mask |= INTERFACE_NULL_OPTION_377;
    }
    if source.iop.is_none() {
        mask |= INTERFACE_NULL_IOP_377;
    }
    mask
}

fn into_interface_parts(source: &IfType377) -> (IfType, IfTypeMut) {
    (
        into_interface_component(source),
        into_interface_overlay(source),
    )
}

fn into_interface_component(source: &IfType377) -> IfType {
    IfType {
        id: source.id,
        layer_id: source.layer,
        r#type: source.r#type,
        client_code: source.client_code,
        width: source.width,
        height: source.height,
        trans: source.trans,
        over_layer_id: source.overlayer,
        scripts: source.scripts.clone(),
        script_comparator: source.script_comparator.clone(),
        script_operand: source.script_operand.clone(),
        children: source.children.clone(),
        child_x: source.child_x.clone(),
        child_y: source.child_y.clone(),
        obj_swap: source.draggable,
        obj_ops: source.interactable,
        obj_use: source.usable,
        obj_replace: source.swappable,
        margin_x: source.margin_x,
        margin_y: source.margin_y,
        inv_background_x: source.inv_slot_offset_x.clone(),
        inv_background_y: source.inv_slot_offset_y.clone(),
        inv_background_name: source.inv_slot_graphic.as_deref().map(inv_background_names),
        iop: source.iop.clone().unwrap_or_default(),
        fill: source.fill,
        centre: source.center,
        font: source.font_index,
        shadow: source.shadowed,
        text2: source.active_text.clone().unwrap_or_default(),
        colour2: source.active_colour,
        colour_over: source.over_colour,
        colour2_over: source.active_over_colour,
        model2_type: source.active_model_type,
        model2_id: source.active_model,
        model_anim2: source.active_anim,
        graphic2_name: sprite_ref_name_or_empty(source.active_graphic.as_ref()),
        target_verb: source.target_verb.clone().unwrap_or_default(),
        target_base: source.target_text.clone().unwrap_or_default(),
        target_mask: source.target_mask,
        button_text: source.option.clone().unwrap_or_default(),
    }
}

fn into_interface_overlay(source: &IfType377) -> IfTypeMut {
    IfTypeMut {
        hide: source.hide,
        link_obj_type: source.inv_slot_obj_id.clone(),
        link_obj_number: source.inv_slot_obj_count.clone(),
        text: source.text.clone().unwrap_or_default(),
        button_type: source.button_type,
        scroll_height: source.scroll,
        model1_type: source.model_type,
        model1_id: source.model,
        model_xan: source.xan,
        model_yan: source.yan,
        model_zoom: source.zoom,
        model_anim: source.anim,
        graphic_name: sprite_ref_name_or_empty(source.graphic.as_ref()),
        colour: source.colour,
        ..IfTypeMut::default()
    }
}

fn inv_background_names(graphics: &[Option<SpriteRef377>]) -> Vec<Option<String>> {
    graphics
        .iter()
        .map(|graphic| graphic.as_ref().map(sprite_ref_name))
        .collect()
}

fn sprite_ref_name_or_empty(sprite: Option<&SpriteRef377>) -> String {
    sprite.map(sprite_ref_name).unwrap_or_default()
}

fn sprite_ref_name(sprite: &SpriteRef377) -> String {
    format!("{},{}", sprite.name, sprite.index)
}
