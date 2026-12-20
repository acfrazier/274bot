//! Pure revision-377 interface/modal/tutorial packet decoding.
//!
//! Wire order and state meaning follow Client.java:7268-8570. In particular,
//! opcode 18 is not an angle tuple: Java packs its two words into the raw
//! `Component.field700` int. Keep that Java word intact for the later apply
//! boundary.
//!
//! Engine codec cross-checks: the field order and byte transforms match the
//! corresponding `If*Encoder.ts` files. Java reads TUT_OPEN's g2b_alt1 and
//! IF_OPENOVERLAY's g2b as signed component IDs even though TutOpenEncoder
//! uses a plain numeric component and IfOpenOverlayEncoder writes p2; only -1
//! is the no-interface sentinel, and other negative IDs fail resource checks.
//! IfSetRotationEncoder names opcode 18's words x/y angle speeds, but Java
//! stores their packed int rather than a new angle model. IF_OPENFULL's Java
//! g2_alt1 overlay is unsigned and is not normalized from 65535 to a sentinel.
//! The engine declares P_NAMEDIALOG length 0 (`ServerGameProt.ts:68`) but has
//! no dedicated codec file; Java handles opcode 6 as a bodyless prompt.

use super::{
    require_reference, PacketContext377, PacketError377, PacketErrorKind377, PacketReader377,
    ReferenceKind377,
};

/// Server packets decoded by this interface/modal/tutorial boundary.
pub const ALL_OPCODES_377: &[u8] = &[
    166, 186, 216, 162, 109, 158, 218, 6, 29, 50, 82, 128, 58, 252, 255, 159, 246, 21, 2, 10, 238,
    253, 18, 232, 200,
];

/// Decoded command meaning for one revision-377 interface packet.
///
/// Values remain Java `int`s. Fields that preserve a wire sentinel or a
/// signed Java read are intentionally not narrowed or converted to unsigned
/// Rust types. Text borrows the packet's bytes, excluding its LF terminator.
#[derive(Debug, PartialEq, Eq)]
pub enum InterfaceOperation377<'a> {
    /// IF_SETPOSITION (166), Client.java:7268-7275; wire order is signed y,
    /// signed x, component, while Java assigns the first coordinate to y.
    SetPosition { component: i32, x: i32, y: i32 },
    /// IF_SETANGLE (186), Client.java:7280-7288.
    SetAngle {
        component: i32,
        xan: i32,
        yan: i32,
        zoom: i32,
    },
    /// IF_SETMODEL (216), Client.java:7293-7298.
    SetModel { component: i32, model: i32 },
    /// IF_SETNPCHEAD (162), Client.java:7365-7370.
    SetNpcHead { component: i32, npc: i32 },
    /// IF_OPENCHAT (109), Client.java:7375-7404.
    OpenChat { component: i32 },
    /// TUT_OPEN (158), Client.java:7438-7445. The signed g2b_alt1 value keeps
    /// Java's -1 no-interface sentinel; other values require a component.
    TutOpen { component: i32 },
    /// IF_SETCOLOUR (218), Client.java:7450-7458. `rgb555` is the raw
    /// transformed 16-bit packet word; Java expands it to its stored color
    /// during application.
    SetColour { component: i32, rgb555: i32 },
    /// P_NAMEDIALOG (6), Client.java:7478-7485.
    NameDialog,
    /// IF_CLOSE (29), Client.java:7591-7623.
    Close,
    /// IF_OPENOVERLAY (50), Client.java:7694-7705. Java reads signed g2b;
    /// only -1 is the no-interface sentinel.
    OpenOverlay { component: i32 },
    /// IF_SETHIDE (82), Client.java:7708-7714; only byte value 1 means true.
    SetHide { component: i32, hidden: bool },
    /// IF_OPENMAIN_SIDE (128), Client.java:7741-7775.
    OpenMainSide { main: i32, side: i32 },
    /// P_COUNTDIALOG (58), Client.java:7865-7872.
    CountDialog,
    /// IF_SETTAB_ACTIVE (252), Client.java:7875-7880.
    SetTabActive { tab: i32 },
    /// IF_SETPLAYERHEAD (255), Client.java:7905-7915.
    SetPlayerHead { component: i32 },
    /// IF_OPENMAIN (159), Client.java:7973-8007.
    OpenMain { component: i32 },
    /// IF_OPENSIDE (246), Client.java:8010-8044.
    OpenSide { component: i32 },
    /// IF_SETOBJECT (21), Client.java:8329-8346. Object 65535 is Java's
    /// no-model sentinel; its divisor is unused in that branch.
    SetObject {
        component: i32,
        object: i32,
        divisor: i32,
    },
    /// IF_SETANIM (2), Client.java:8366-8376; sequence -1 means no animation.
    SetAnim { component: i32, sequence: i32 },
    /// IF_SETTAB (10), Client.java:8397-8410; component 65535 is explicitly
    /// normalized to Java's -1 tab-interface sentinel.
    SetTab { tab: i32, component: i32 },
    /// TUT_FLASH (238), Client.java:8426-8438. Java accepts every byte value;
    /// values outside visible tabs are retained instead of rejected.
    TutFlash { tab: i32 },
    /// IF_OPENFULL (253), Client.java:8467-8498. Both words are unsigned in
    /// Java; preserve them as-is rather than converting 65535 to -1.
    OpenFull { overlay: i32, main: i32 },
    /// IF_SETROTATION (18), Client.java:8509-8515. `packed` is exactly
    /// `(g2 << 16) + g2_alt1`, Java's raw Component.field700 value.
    SetRotation { component: i32, packed: i32 },
    /// IF_SETTEXT (232), Client.java:8540-8549.
    SetText { component: i32, text: &'a [u8] },
    /// IF_SETSCROLLPOS (200), Client.java:8553-8568.
    SetScrollPos { component: i32, position: i32 },
}

impl<'a> InterfaceOperation377<'a> {
    /// Decode one packet body. Unknown opcodes are left for another packet
    /// family; the packet root enforces exact body consumption.
    pub(super) fn decode(
        opcode: u8,
        p: &mut PacketReader377<'a>,
    ) -> Result<Option<Self>, PacketError377> {
        decode_opcode(opcode, p)
    }

    /// Validate resource references after decoding and before a packet can be
    /// handed off. This only reads the supplied context.
    pub fn validate(&self, context: &impl PacketContext377) -> Result<(), PacketErrorKind377> {
        validate_operation(self, context)
    }
}

fn decode_opcode<'a>(
    opcode: u8,
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    match opcode {
        166 => decode_set_position(p).map(Some),
        186 => decode_set_angle(p).map(Some),
        216 => decode_set_model(p).map(Some),
        162 => decode_set_npc_head(p).map(Some),
        21 => decode_set_object(p).map(Some),
        10 => decode_set_tab(p).map(Some),
        18 => decode_set_rotation(p).map(Some),
        _ => decode_rest(opcode, p),
    }
}

fn decode_rest<'a>(
    opcode: u8,
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    match opcode {
        6 => Ok(Some(InterfaceOperation377::NameDialog)),
        29 => Ok(Some(InterfaceOperation377::Close)),
        58 => Ok(Some(InterfaceOperation377::CountDialog)),
        _ => decode_named(opcode, p),
    }
}

fn decode_named<'a>(
    opcode: u8,
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    match opcode {
        109 => decode_open_chat(p),
        158 => decode_tut_open(p),
        218 => decode_set_colour(p),
        50 => decode_open_overlay(p),
        82 => decode_set_hide(p),
        128 => decode_open_main_side(p),
        252 => decode_set_tab_active(p),
        255 => decode_set_player_head(p),
        _ => decode_named_b(opcode, p),
    }
}

fn decode_named_b<'a>(
    opcode: u8,
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    match opcode {
        159 => decode_open_main(p),
        246 => decode_open_side(p),
        2 => decode_set_anim(p),
        238 => decode_tut_flash(p),
        253 => decode_open_full(p),
        232 => decode_set_text(p),
        200 => decode_set_scroll_pos(p),
        _ => Ok(None),
    }
}

fn decode_open_chat<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    p.g2()
        .map(|c| Some(InterfaceOperation377::OpenChat { component: c }))
}

fn decode_tut_open<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    p.g2b_alt1()
        .map(|c| Some(InterfaceOperation377::TutOpen { component: c }))
}

fn decode_set_colour<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    let component = p.g2()?;
    let rgb555 = p.g2_alt2()?;
    Ok(Some(InterfaceOperation377::SetColour { component, rgb555 }))
}

fn decode_open_overlay<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    p.g2b()
        .map(|c| Some(InterfaceOperation377::OpenOverlay { component: c }))
}

fn decode_set_hide<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    let hidden = p.g1()? == 1;
    let component = p.g2()?;
    Ok(Some(InterfaceOperation377::SetHide { component, hidden }))
}

fn decode_open_main_side<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    let main = p.g2_alt2()?;
    let side = p.g2_alt3()?;
    Ok(Some(InterfaceOperation377::OpenMainSide { main, side }))
}

fn decode_set_tab_active<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    let tab = p.g1_alt2()?;
    if tab > 14 {
        Err(p.invalid("tab_index"))
    } else {
        Ok(Some(InterfaceOperation377::SetTabActive { tab }))
    }
}

fn decode_set_player_head<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    p.g2_alt3()
        .map(|c| Some(InterfaceOperation377::SetPlayerHead { component: c }))
}

fn decode_open_main<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    p.g2_alt3()
        .map(|c| Some(InterfaceOperation377::OpenMain { component: c }))
}

fn decode_open_side<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    p.g2_alt3()
        .map(|c| Some(InterfaceOperation377::OpenSide { component: c }))
}

fn decode_set_anim<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    let component = p.g2_alt3()?;
    let sequence = p.g2b_alt2()?;
    Ok(Some(InterfaceOperation377::SetAnim {
        component,
        sequence,
    }))
}

fn decode_tut_flash<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    p.g1()
        .map(|t| Some(InterfaceOperation377::TutFlash { tab: t }))
}

fn decode_open_full<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    let overlay = p.g2_alt1()?;
    let main = p.g2_alt2()?;
    Ok(Some(InterfaceOperation377::OpenFull { overlay, main }))
}

fn decode_set_text<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    let component = p.g2_alt3()?;
    let text = p.gjstr()?;
    Ok(Some(InterfaceOperation377::SetText { component, text }))
}

fn decode_set_scroll_pos<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Option<InterfaceOperation377<'a>>, PacketError377> {
    let component = p.g2()?;
    let position = p.g2_alt3()?;
    Ok(Some(InterfaceOperation377::SetScrollPos {
        component,
        position,
    }))
}

fn decode_set_position<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<InterfaceOperation377<'a>, PacketError377> {
    let y = p.g2b_alt1()?;
    let x = p.g2b_alt1()?;
    let component = p.g2()?;
    Ok(InterfaceOperation377::SetPosition { component, x, y })
}

fn decode_set_angle<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<InterfaceOperation377<'a>, PacketError377> {
    let xan = p.g2_alt2()?;
    let component = p.g2_alt3()?;
    let zoom = p.g2_alt2()?;
    let yan = p.g2_alt1()?;
    Ok(InterfaceOperation377::SetAngle {
        component,
        xan,
        yan,
        zoom,
    })
}

fn decode_set_model<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<InterfaceOperation377<'a>, PacketError377> {
    let model = p.g2_alt3()?;
    let component = p.g2_alt3()?;
    Ok(InterfaceOperation377::SetModel { component, model })
}

fn decode_set_npc_head<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<InterfaceOperation377<'a>, PacketError377> {
    let npc = p.g2_alt2()?;
    let component = p.g2_alt1()?;
    Ok(InterfaceOperation377::SetNpcHead { component, npc })
}

fn decode_set_object<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<InterfaceOperation377<'a>, PacketError377> {
    let divisor = p.g2()?;
    let object = p.g2_alt1()?;
    let component = p.g2_alt3()?;
    if object != 0xFFFF && divisor == 0 {
        return Err(p.invalid("object_divisor"));
    }
    Ok(InterfaceOperation377::SetObject {
        component,
        object,
        divisor,
    })
}

fn decode_set_tab<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<InterfaceOperation377<'a>, PacketError377> {
    let tab = p.g1_alt3()?;
    let component = p.g2_alt2()?;
    if tab > 14 {
        return Err(p.invalid("tab_index"));
    }
    let component = if component == 0xFFFF { -1 } else { component };
    Ok(InterfaceOperation377::SetTab { tab, component })
}

fn decode_set_rotation<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<InterfaceOperation377<'a>, PacketError377> {
    let high = p.g2()?;
    let component = p.g2_alt2()?;
    let low = p.g2_alt1()?;
    let packed = (high << 16) + low;
    Ok(InterfaceOperation377::SetRotation { component, packed })
}

fn validate_operation(
    op: &InterfaceOperation377<'_>,
    context: &impl PacketContext377,
) -> Result<(), PacketErrorKind377> {
    match op {
        InterfaceOperation377::SetPosition { component, .. }
        | InterfaceOperation377::SetAngle { component, .. }
        | InterfaceOperation377::SetColour { component, .. }
        | InterfaceOperation377::SetHide { component, .. }
        | InterfaceOperation377::SetPlayerHead { component }
        | InterfaceOperation377::SetText { component, .. }
        | InterfaceOperation377::SetScrollPos { component, .. }
        | InterfaceOperation377::SetRotation { component, .. }
        | InterfaceOperation377::OpenChat { component }
        | InterfaceOperation377::OpenMain { component }
        | InterfaceOperation377::OpenSide { component } => {
            require_reference(context, ReferenceKind377::Component, *component)
        }
        InterfaceOperation377::SetModel { component, model } => {
            require_reference(context, ReferenceKind377::Component, *component)?;
            require_reference(context, ReferenceKind377::Model, *model)
        }
        InterfaceOperation377::SetNpcHead { component, npc } => {
            require_reference(context, ReferenceKind377::Component, *component)?;
            require_reference(context, ReferenceKind377::Npc, *npc)
        }
        InterfaceOperation377::TutOpen { component }
        | InterfaceOperation377::OpenOverlay { component }
        | InterfaceOperation377::SetTab { component, .. } => {
            validate_optional_component(context, *component)
        }
        InterfaceOperation377::OpenMainSide { main, side } => {
            require_reference(context, ReferenceKind377::Component, *main)?;
            require_reference(context, ReferenceKind377::Component, *side)
        }
        InterfaceOperation377::SetObject {
            component, object, ..
        } => validate_object(context, *component, *object),
        InterfaceOperation377::SetAnim {
            component,
            sequence,
        } => validate_anim(context, *component, *sequence),
        InterfaceOperation377::OpenFull { overlay, main } => {
            require_reference(context, ReferenceKind377::Component, *overlay)?;
            require_reference(context, ReferenceKind377::Component, *main)
        }
        InterfaceOperation377::NameDialog
        | InterfaceOperation377::Close
        | InterfaceOperation377::CountDialog
        | InterfaceOperation377::SetTabActive { .. }
        | InterfaceOperation377::TutFlash { .. } => Ok(()),
    }
}

fn validate_object(
    context: &impl PacketContext377,
    component: i32,
    object: i32,
) -> Result<(), PacketErrorKind377> {
    require_reference(context, ReferenceKind377::Component, component)?;
    if object != 0xFFFF {
        require_reference(context, ReferenceKind377::Object, object)?;
    }
    Ok(())
}

fn validate_anim(
    context: &impl PacketContext377,
    component: i32,
    sequence: i32,
) -> Result<(), PacketErrorKind377> {
    require_reference(context, ReferenceKind377::Component, component)?;
    if sequence != -1 {
        require_reference(context, ReferenceKind377::Sequence, sequence)?;
    }
    Ok(())
}

fn validate_optional_component(
    context: &impl PacketContext377,
    component: i32,
) -> Result<(), PacketErrorKind377> {
    if component != -1 {
        require_reference(context, ReferenceKind377::Component, component)?;
    }
    Ok(())
}
