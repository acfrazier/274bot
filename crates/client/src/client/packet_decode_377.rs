use super::interface_packet_377::InterfaceOperation377;
use super::npc_info_377::NpcInfo377;
use super::player_info_377::PlayerInfo377;
use super::rebuild_377::Rebuild377;
use super::zone_377::ZoneFrame377;
#[cfg(feature = "scenario-observe")]
use super::VarpPacketForm;
use super::{
    CameraTarget377, HintArrow377, IgnoreNames377, InventoryEntry377, InventorySlot377,
    LastLogin377, Operation377, PacketError377, PacketReader377,
};

pub(super) fn decode_other<'a>(
    opcode: u8,
    p: &mut PacketReader377<'a>,
) -> Result<Operation377<'a>, PacketError377> {
    if let Some(op) = InterfaceOperation377::decode(opcode, p)? {
        return Ok(Operation377::Interface(op));
    }
    if let Some(frame) = ZoneFrame377::decode(opcode, p)? {
        return Ok(Operation377::Zone(frame));
    }
    decode_non_frame(opcode, p)
}

fn decode_non_frame<'a>(
    opcode: u8,
    p: &mut PacketReader377<'a>,
) -> Result<Operation377<'a>, PacketError377> {
    if matches!(opcode, 53 | 222 | 71 | 90) {
        return decode_entity(opcode, p);
    }
    if matches!(opcode, 134 | 206 | 219) {
        return decode_inventory(opcode, p);
    }
    decode_miscellaneous(opcode, p)
}

fn decode_entity<'a>(
    opcode: u8,
    p: &mut PacketReader377<'a>,
) -> Result<Operation377<'a>, PacketError377> {
    match opcode {
        53 | 222 => Ok(Operation377::Rebuild(Rebuild377::decode(opcode, p)?)),
        71 => Ok(Operation377::NpcInfo(NpcInfo377::decode(p)?)),
        90 => Ok(Operation377::PlayerInfo(PlayerInfo377::decode(p)?)),
        _ => unreachable!(),
    }
}

fn decode_miscellaneous<'a>(
    opcode: u8,
    p: &mut PacketReader377<'a>,
) -> Result<Operation377<'a>, PacketError377> {
    match opcode {
        26 | 182 | 115 | 113 | 220 | 249 => decode_sound_music(opcode, p),
        13 | 61 | 148 | 5 => Ok(simple_operation(opcode)),
        156 | 174 | 233 | 190 | 125 | 251 => Ok(decode_scalar(opcode, p)?),
        157 | 201 | 63 => decode_text(opcode, p),
        199 | 167 | 3 | 67 => decode_camera_hint(opcode, p),
        76 => Ok(Operation377::LastLogin(decode_last_login(p)?)),
        78 | 135 => decode_friend_message(opcode, p),
        49 | 126 => decode_stat_pid(opcode, p),
        226 => decode_ignore_list(p),
        _ => Err(p.error(super::PacketErrorKind377::UnknownOpcode)),
    }
}

fn simple_operation(opcode: u8) -> Operation377<'static> {
    match opcode {
        13 => Operation377::ResetAnims,
        61 => Operation377::UnsetMapFlag,
        148 => Operation377::CameraReset,
        5 => Operation377::Logout,
        _ => unreachable!(),
    }
}

fn decode_scalar<'a>(
    opcode: u8,
    p: &mut PacketReader377<'a>,
) -> Result<Operation377<'a>, PacketError377> {
    Ok(match opcode {
        156 => Operation377::MinimapToggle(p.g1()?),
        174 => Operation377::RunWeight(p.g2b()?),
        233 => Operation377::Multiway(p.g1()?),
        190 => Operation377::RebootTimer {
            ticks: p.g2_alt1()?,
        },
        125 => Operation377::RunEnergy(p.g1()?),
        251 => Operation377::FriendListLoaded(p.g1()?),
        _ => unreachable!(),
    })
}

fn decode_sound_music<'a>(
    opcode: u8,
    p: &mut PacketReader377<'a>,
) -> Result<Operation377<'a>, PacketError377> {
    match opcode {
        26 => Ok(Operation377::SynthSound {
            sound: p.g2()?,
            loops: p.g1()?,
            delay: p.g2()?,
        }),
        182 => Ok(Operation377::Varp {
            id: p.g2_alt2()?,
            value: p.g1b_alt3()?,
            #[cfg(feature = "scenario-observe")]
            form: VarpPacketForm::Small,
        }),
        115 => {
            let value = p.g4_alt3()?;
            Ok(Operation377::Varp {
                id: p.g2_alt1()?,
                value,
                #[cfg(feature = "scenario-observe")]
                form: VarpPacketForm::Large,
            })
        }
        113 => Ok(Operation377::VarpSync),
        220 => {
            let song = p.g2_alt3()?;
            Ok(Operation377::MidiSong(if song == 65535 {
                -1
            } else {
                song
            }))
        }
        249 => Ok(Operation377::MidiJingle {
            song: p.g2_alt1()?,
            delay: p.g3_alt3()?,
        }),
        _ => unreachable!(),
    }
}

fn decode_text<'a>(
    opcode: u8,
    p: &mut PacketReader377<'a>,
) -> Result<Operation377<'a>, PacketError377> {
    match opcode {
        157 => Ok(Operation377::PlayerOption {
            index: p.g1_alt2()?,
            text: p.gjstr()?,
            priority: p.g1()?,
        }),
        201 => Ok(Operation377::ChatFilter {
            public: p.g1()?,
            private: p.g1()?,
            trade: p.g1()?,
        }),
        63 => Ok(Operation377::MessageGame(p.gjstr()?)),
        _ => unreachable!(),
    }
}

fn decode_camera_hint<'a>(
    opcode: u8,
    p: &mut PacketReader377<'a>,
) -> Result<Operation377<'a>, PacketError377> {
    match opcode {
        199 => Ok(Operation377::Hint(decode_hint(p)?)),
        167 => Ok(Operation377::CameraLookAt(camera_target(p)?)),
        3 => Ok(Operation377::CameraMoveTo(camera_target(p)?)),
        67 => decode_camera_shake(p),
        _ => unreachable!(),
    }
}

fn decode_camera_shake<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Operation377<'a>, PacketError377> {
    let axis = p.g1()?;
    let op = Operation377::CameraShake {
        axis,
        jitter: p.g1()?,
        amplitude: p.g1()?,
        rate: p.g1()?,
    };
    if axis >= 5 {
        return Err(p.invalid("camera shake axis"));
    }
    Ok(op)
}

fn decode_last_login<'a>(p: &mut PacketReader377<'a>) -> Result<LastLogin377, PacketError377> {
    Ok(LastLogin377 {
        days_since_password_change: p.g2_alt1()?,
        field371: p.g2_alt3()?,
        unused_word: p.g2()?,
        field504: p.g2()?,
        current_day: p.g2_alt1()?,
        unread_messages: p.g2_alt2()?,
        previous_login_day: p.g2_alt2()?,
        members_days: p.g2()?,
        last_address: p.g4_alt1()?,
        recovery_change_day: p.g2_alt3()?,
        unused_byte: p.g1_alt1()?,
    })
}

fn decode_friend_message<'a>(
    opcode: u8,
    p: &mut PacketReader377<'a>,
) -> Result<Operation377<'a>, PacketError377> {
    match opcode {
        78 => Ok(Operation377::Friend {
            name: p.g8()?,
            world: p.g1()?,
        }),
        135 => Ok(Operation377::PrivateMessage {
            from: p.g8()?,
            message_id: p.g4()?,
            staff_level: p.g1()?,
            packed_body: p.rest(),
        }),
        _ => unreachable!(),
    }
}

fn decode_stat_pid<'a>(
    opcode: u8,
    p: &mut PacketReader377<'a>,
) -> Result<Operation377<'a>, PacketError377> {
    match opcode {
        49 => Ok(Operation377::UpdateStat {
            stat: p.g1_alt2()?,
            level: p.g1()?,
            experience: p.g4()?,
        }),
        126 => Ok(Operation377::UpdatePid {
            members: p.g1()?,
            slot: p.g2_alt1()?,
        }),
        _ => unreachable!(),
    }
}

fn decode_inventory<'a>(
    opcode: u8,
    p: &mut PacketReader377<'a>,
) -> Result<Operation377<'a>, PacketError377> {
    match opcode {
        134 => decode_inventory_partial(p),
        206 => decode_inventory_full(p),
        219 => Ok(Operation377::InventoryStopTransmit {
            component: p.g2_alt1()?,
        }),
        _ => unreachable!(),
    }
}

fn decode_inventory_partial<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Operation377<'a>, PacketError377> {
    let component = p.g2()?;
    let mut entries = Vec::new();
    while p.remaining() != 0 {
        entries.push(InventorySlot377 {
            slot: p.gsmarts()?,
            entry: inventory_entry(p, false)?,
        });
    }
    Ok(Operation377::InventoryPartial { component, entries })
}

fn decode_inventory_full<'a>(
    p: &mut PacketReader377<'a>,
) -> Result<Operation377<'a>, PacketError377> {
    let component = p.g2()?;
    let count = p.g2()? as usize;
    p.require(count * 3)?;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        entries.push(inventory_entry(p, true)?);
    }
    Ok(Operation377::InventoryFull { component, entries })
}

fn decode_ignore_list<'a>(p: &mut PacketReader377<'a>) -> Result<Operation377<'a>, PacketError377> {
    if !p.remaining().is_multiple_of(8) || p.remaining() / 8 > 100 {
        return Err(p.invalid("ignore list capacity/alignment"));
    }
    Ok(Operation377::IgnoreList(IgnoreNames377(p.rest())))
}

pub(super) fn inventory_entry(
    p: &mut PacketReader377<'_>,
    full: bool,
) -> Result<InventoryEntry377, PacketError377> {
    let object_plus_one = if full { p.g2_alt3()? } else { p.g2()? };
    let count = if full { p.g1_alt2()? } else { p.g1()? };
    let count = if count == 255 {
        if full {
            p.g4_alt1()?
        } else {
            p.g4()?
        }
    } else {
        count
    };
    Ok(InventoryEntry377 {
        object_plus_one,
        count,
    })
}

fn camera_target(p: &mut PacketReader377<'_>) -> Result<CameraTarget377, PacketError377> {
    Ok(CameraTarget377 {
        x: p.g1()?,
        z: p.g1()?,
        height: p.g2()?,
        rate: p.g1()?,
        acceleration: p.g1()?,
    })
}

fn decode_hint(p: &mut PacketReader377<'_>) -> Result<HintArrow377, PacketError377> {
    let kind = p.g1()?;
    Ok(match kind {
        1 | 10 => {
            let slot = p.g2()?;
            let padding = p.take::<3>()?;
            if kind == 1 {
                HintArrow377::Npc { slot, padding }
            } else {
                HintArrow377::Player { slot, padding }
            }
        }
        2..=6 => HintArrow377::Tile {
            kind,
            x: p.g2()?,
            z: p.g2()?,
            height: p.g1()?,
        },
        _ => HintArrow377::Other {
            kind,
            padding: p.take::<5>()?,
        },
    })
}
