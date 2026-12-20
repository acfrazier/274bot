use crate::io::{JagFile, Packet};

use super::{ButtonType, ComponentType, IfType, IfTypeMut, UnpackedIfaces};

pub(super) fn unpack(jag: &JagFile) -> UnpackedIfaces {
    let Some(data) = jag.read("data") else {
        return (Vec::new(), Vec::new());
    };
    let mut dat = Packet::new(data);
    let mut layer = -1;
    let _count = dat.g2();
    let mut list: Vec<Option<Box<IfType>>> = Vec::new();
    let mut mut_list: Vec<Option<Box<IfTypeMut>>> = Vec::new();
    while dat.pos < dat.length() {
        let id = read_component_id(&mut dat, &mut layer);
        let (com, m) = unpack_component(&mut dat, id, layer);
        let idx = id as usize;
        if list.len() <= idx {
            list.resize(idx + 1, None);
            mut_list.resize(idx + 1, None);
        }
        list[idx] = Some(com);
        mut_list[idx] = Some(m);
    }
    (list, mut_list)
}

fn read_component_id(dat: &mut Packet, layer: &mut i32) -> i32 {
    let id = dat.g2();
    if id == 65535 {
        *layer = dat.g2();
        dat.g2()
    } else {
        id
    }
}

fn unpack_component(dat: &mut Packet, id: i32, layer: i32) -> (Box<IfType>, Box<IfTypeMut>) {
    let mut com = Box::new(IfType {
        id,
        layer_id: layer,
        ..IfType::default()
    });
    let mut m = Box::new(IfTypeMut::default());
    read_header(dat, &mut com, &mut m);
    read_script_conditions(dat, &mut com);
    read_scripts(dat, &mut com);
    read_type_body(dat, &mut com, &mut m);
    read_footer(dat, &mut com, m.button_type);
    (com, m)
}

fn read_optional_id(dat: &mut Packet) -> Option<i32> {
    let hi = dat.g1();
    if hi == 0 {
        None
    } else {
        Some(((hi - 1) << 8) + dat.g1())
    }
}

fn read_header(dat: &mut Packet, com: &mut IfType, m: &mut IfTypeMut) {
    com.r#type = dat.g1();
    m.button_type = dat.g1();
    com.client_code = dat.g2();
    com.width = dat.g2();
    com.height = dat.g2();
    com.trans = dat.g1();
    com.over_layer_id = read_optional_id(dat).unwrap_or(-1);
}

fn read_script_conditions(dat: &mut Packet, com: &mut IfType) {
    let count = dat.g1();
    if count <= 0 {
        return;
    }
    let mut comparator = Vec::with_capacity(count as usize);
    let mut operand = Vec::with_capacity(count as usize);
    for _ in 0..count {
        comparator.push(dat.g1());
        operand.push(dat.g2());
    }
    com.script_comparator = Some(comparator);
    com.script_operand = Some(operand);
}

fn read_scripts(dat: &mut Packet, com: &mut IfType) {
    let count = dat.g1();
    if count <= 0 {
        return;
    }
    let mut scripts = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let opcode_count = dat.g2();
        let mut script = Vec::with_capacity(opcode_count as usize);
        for _ in 0..opcode_count {
            script.push(dat.g2());
        }
        scripts.push(script);
    }
    com.scripts = Some(scripts);
}

fn read_type_body(dat: &mut Packet, com: &mut IfType, m: &mut IfTypeMut) {
    read_type_layout(dat, com, m);
    read_type_payload(dat, com, m);
}

fn read_type_layout(dat: &mut Packet, com: &mut IfType, m: &mut IfTypeMut) {
    if com.r#type == ComponentType::TYPE_LAYER {
        read_layer(dat, com, m);
    }
    if com.r#type == ComponentType::TYPE_UNUSED {
        dat.pos += 3;
    }
    if com.r#type == ComponentType::TYPE_INV {
        read_inv(dat, com, m);
    }
    if com.r#type == ComponentType::TYPE_RECT {
        com.fill = dat.g1() == 1;
    }
    if com.r#type == ComponentType::TYPE_TEXT || com.r#type == ComponentType::TYPE_UNUSED {
        read_font_flags(dat, com);
    }
}

fn read_type_payload(dat: &mut Packet, com: &mut IfType, m: &mut IfTypeMut) {
    if com.r#type == ComponentType::TYPE_TEXT {
        m.text = dat.gjstr();
        com.text2 = dat.gjstr();
    }
    if com.r#type == ComponentType::TYPE_UNUSED
        || com.r#type == ComponentType::TYPE_RECT
        || com.r#type == ComponentType::TYPE_TEXT
    {
        m.colour = dat.g4();
    }
    if com.r#type == ComponentType::TYPE_RECT || com.r#type == ComponentType::TYPE_TEXT {
        read_extra_colours(dat, com);
    }
    if com.r#type == ComponentType::TYPE_GRAPHIC {
        read_graphic(dat, com, m);
    }
    if com.r#type == ComponentType::TYPE_MODEL {
        read_model(dat, com, m);
    }
    if com.r#type == ComponentType::TYPE_INV_TEXT {
        read_inv_text(dat, com, m);
    }
}

fn read_layer(dat: &mut Packet, com: &mut IfType, m: &mut IfTypeMut) {
    m.scroll_height = dat.g2();
    m.hide = dat.g1() == 1;
    let child_count = dat.g2();
    let mut children = Vec::with_capacity(child_count as usize);
    let mut child_x = Vec::with_capacity(child_count as usize);
    let mut child_y = Vec::with_capacity(child_count as usize);
    for _ in 0..child_count {
        children.push(dat.g2());
        child_x.push(dat.g2b());
        child_y.push(dat.g2b());
    }
    com.children = Some(children);
    com.child_x = Some(child_x);
    com.child_y = Some(child_y);
}

fn read_font_flags(dat: &mut Packet, com: &mut IfType) {
    com.centre = dat.g1() == 1;
    com.font = dat.g1();
    com.shadow = dat.g1() == 1;
}

fn read_extra_colours(dat: &mut Packet, com: &mut IfType) {
    com.colour2 = dat.g4();
    com.colour_over = dat.g4();
    com.colour2_over = dat.g4();
}

fn init_inv_slots(com: &IfType, m: &mut IfTypeMut) {
    let slot_count = (com.width * com.height) as usize;
    m.link_obj_type = Some(vec![0; slot_count]);
    m.link_obj_number = Some(vec![0; slot_count]);
}

fn read_iop(dat: &mut Packet, com: &mut IfType) {
    for slot in &mut com.iop {
        let s = dat.gjstr();
        *slot = (!s.is_empty()).then_some(s);
    }
}

fn read_inv_backgrounds(dat: &mut Packet, com: &mut IfType) {
    let mut x = vec![0; 20];
    let mut y = vec![0; 20];
    let mut name: Vec<Option<String>> = vec![None; 20];
    for slot in 0..20 {
        if dat.g1() != 1 {
            continue;
        }
        x[slot] = dat.g2b();
        y[slot] = dat.g2b();
        let s = dat.gjstr();
        if !s.is_empty() {
            name[slot] = Some(s);
        }
    }
    com.inv_background_x = Some(x);
    com.inv_background_y = Some(y);
    com.inv_background_name = Some(name);
}

fn read_inv(dat: &mut Packet, com: &mut IfType, m: &mut IfTypeMut) {
    init_inv_slots(com, m);
    com.obj_swap = dat.g1() == 1;
    com.obj_ops = dat.g1() == 1;
    com.obj_use = dat.g1() == 1;
    com.obj_replace = dat.g1() == 1;
    com.margin_x = dat.g1();
    com.margin_y = dat.g1();
    read_inv_backgrounds(dat, com);
    read_iop(dat, com);
}

fn read_graphic(dat: &mut Packet, com: &mut IfType, m: &mut IfTypeMut) {
    m.graphic_name = dat.gjstr();
    com.graphic2_name = dat.gjstr();
}

fn read_model(dat: &mut Packet, com: &mut IfType, m: &mut IfTypeMut) {
    if let Some(id) = read_optional_id(dat) {
        m.model1_type = 1;
        m.model1_id = id;
    }
    if let Some(id) = read_optional_id(dat) {
        com.model2_type = 1;
        com.model2_id = id;
    }
    m.model_anim = read_optional_id(dat).unwrap_or(-1);
    com.model_anim2 = read_optional_id(dat).unwrap_or(-1);
    m.model_zoom = dat.g2();
    m.model_xan = dat.g2();
    m.model_yan = dat.g2();
}

fn read_inv_text(dat: &mut Packet, com: &mut IfType, m: &mut IfTypeMut) {
    init_inv_slots(com, m);
    read_font_flags(dat, com);
    m.colour = dat.g4();
    com.margin_x = dat.g2b();
    com.margin_y = dat.g2b();
    com.obj_ops = dat.g1() == 1;
    read_iop(dat, com);
}

fn read_footer(dat: &mut Packet, com: &mut IfType, button_type: i32) {
    if button_type == ButtonType::BUTTON_TARGET || com.r#type == ComponentType::TYPE_INV {
        com.target_verb = dat.gjstr();
        com.target_base = dat.gjstr();
        com.target_mask = dat.g2();
    }

    let default_text = match button_type {
        ButtonType::BUTTON_OK => "Ok",
        ButtonType::BUTTON_TOGGLE | ButtonType::BUTTON_SELECT => "Select",
        ButtonType::BUTTON_CONTINUE => "Continue",
        _ => return,
    };
    com.button_text = dat.gjstr();
    if com.button_text.is_empty() {
        com.button_text = default_text.into();
    }
}
