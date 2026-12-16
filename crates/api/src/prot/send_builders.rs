use super::wire::ClientProt;

use super::errors::{PacketError, PacketLength};
use super::records::{mouse_record, CycleLogic1, CycleLogic2, MinimapTrailer, MouseMoveRecord};
use super::send::{integer, Send};

/// One validated movement packet request.
struct Movement<'a> {
    named: ClientProt,
    control: bool,
    x: i32,
    z: i32,
    offsets: &'a [(i8, i8)],
    trailer: Option<MinimapTrailer>,
}

impl Send {
    /// Build an unsigned 24-bit anti-cheat word without truncation.
    pub fn anticheat_oplogic9(value: i32) -> Result<Self, PacketError> {
        integer("value", value, 0, 0xff_ffff)?;
        let mut body = [0; 67];
        body[..3].copy_from_slice(&value.to_be_bytes()[1..]);
        Ok(Self::inline(ClientProt::ANTICHEAT_OPLOGIC9, body, 3))
    }

    /// Build the client's packed click time, button and viewport coordinate.
    pub fn event_mouse_click(
        elapsed_50ms: i32,
        right: bool,
        x: i32,
        y: i32,
    ) -> Result<Self, PacketError> {
        integer("elapsed_50ms", elapsed_50ms, 0, 4095)?;
        integer("x", x, 0, 764)?;
        integer("y", y, 0, 502)?;
        let value = (elapsed_50ms << 20) | (i32::from(right) << 19) | (y * 765 + x);
        let mut body = [0; 67];
        body[..4].copy_from_slice(&value.to_be_bytes());
        Ok(Self::inline(ClientProt::EVENT_MOUSE_CLICK, body, 4))
    }

    /// Report applet focus using the client's boolean byte.
    pub fn event_applet_focus(focused: bool) -> Self {
        let mut body = [0; 67];
        body[0] = u8::from(focused);
        Self::inline(ClientProt::EVENT_APPLET_FOCUS, body, 1)
    }

    /// Build a complete mouse-record stream. Validate all records before allocation.
    pub fn event_mouse_move(records: &[MouseMoveRecord]) -> Result<Self, PacketError> {
        let mut body = [0; 255];
        let mut length = 0;
        for &record in records {
            let (value, width) = mouse_record(record)?;
            let next = length + width;
            PacketLength::VarByte.validate(next)?;
            body[length..next].copy_from_slice(&value.to_be_bytes()[4 - width..]);
            length = next;
        }
        Self::variable(ClientProt::EVENT_MOUSE_MOVE, body[..length].to_vec())
    }

    /// Build the typed client anti-cheat marker sequence, not an encoded blob.
    pub fn anticheat_cyclelogic1(record: CycleLogic1) -> Result<Self, PacketError> {
        let mut body = [0; 67];
        let mut length = 0;
        let mut append = |bytes: &[u8]| {
            body[length..length + bytes.len()].copy_from_slice(bytes);
            length += bytes.len();
        };
        if record.prefix {
            append(&11499u16.to_be_bytes());
        }
        append(&10548u16.to_be_bytes());
        if record.marker139 {
            append(&[139]);
        }
        if record.marker94 {
            append(&[94]);
        }
        append(&51693u16.to_be_bytes());
        append(&[16]);
        append(&15036u16.to_be_bytes());
        if record.marker65 {
            append(&[65]);
        }
        append(&[record.random]);
        append(&22990u16.to_be_bytes());
        Ok(Self::inline(
            ClientProt::ANTICHEAT_CYCLELOGIC1,
            body,
            length,
        ))
    }

    /// Build the second typed anti-cheat marker sequence.
    pub fn anticheat_cyclelogic2(record: CycleLogic2) -> Result<Self, PacketError> {
        let mut body = [0; 67];
        let mut length = 0;
        let mut append = |bytes: &[u8]| {
            body[length..length + bytes.len()].copy_from_slice(bytes);
            length += bytes.len();
        };
        if record.prefix {
            append(&16791u16.to_be_bytes());
        }
        append(&[254]);
        for word in [
            record.random_word_a,
            16128,
            52610,
            record.random_word_b,
            55420,
        ] {
            append(&word.to_be_bytes());
        }
        if record.suffix {
            append(&35025u16.to_be_bytes());
        }
        append(&46628u16.to_be_bytes());
        append(&[record.random_tail]);
        Ok(Self::inline(
            ClientProt::ANTICHEAT_CYCLELOGIC2,
            body,
            length,
        ))
    }

    /// Move with a game-view click and at most 24 complete signed offset pairs.
    pub fn move_gameclick(
        control: bool,
        x: i32,
        z: i32,
        offsets: &[(i8, i8)],
    ) -> Result<Self, PacketError> {
        Self::movement(Movement {
            named: ClientProt::MOVE_GAMECLICK,
            control,
            x,
            z,
            offsets,
            trailer: None,
        })
    }

    /// Move as a predecessor to an operation click.
    pub fn move_opclick(
        control: bool,
        x: i32,
        z: i32,
        offsets: &[(i8, i8)],
    ) -> Result<Self, PacketError> {
        Self::movement(Movement {
            named: ClientProt::MOVE_OPCLICK,
            control,
            x,
            z,
            offsets,
            trailer: None,
        })
    }

    /// Move with the complete typed fourteen-byte minimap trailer.
    pub fn move_minimapclick(
        control: bool,
        x: i32,
        z: i32,
        offsets: &[(i8, i8)],
        trailer: MinimapTrailer,
    ) -> Result<Self, PacketError> {
        Self::movement(Movement {
            named: ClientProt::MOVE_MINIMAPCLICK,
            control,
            x,
            z,
            offsets,
            trailer: Some(trailer),
        })
    }

    fn movement(args: Movement) -> Result<Self, PacketError> {
        let Movement {
            named,
            control,
            x,
            z,
            offsets,
            trailer,
        } = args;
        integer("x", x, 0, 65535)?;
        integer("z", z, 0, 65535)?;
        if offsets.len() > 24 {
            return Err(PacketError::InvalidShape(
                "movement exceeds 24 offset pairs",
            ));
        }
        let mut body = [0; 67];
        body[0] = u8::from(control);
        body[1..3].copy_from_slice(&(x as u16).to_be_bytes());
        body[3..5].copy_from_slice(&(z as u16).to_be_bytes());
        let mut length = 5;
        for &(dx, dz) in offsets {
            body[length] = dx as u8;
            body[length + 1] = dz as u8;
            length += 2;
        }
        if let Some(t) = trailer {
            let yaw = t.camera_yaw.to_be_bytes();
            let px = t.player_x.to_be_bytes();
            let pz = t.player_z.to_be_bytes();
            body[length..length + 14].copy_from_slice(&[
                t.click_x as u8,
                t.click_y as u8,
                yaw[0],
                yaw[1],
                57,
                t.camera_anticheat_angle,
                t.minimap_zoom,
                89,
                px[0],
                px[1],
                pz[0],
                pz[1],
                u8::from(t.nearest),
                63,
            ]);
            length += 14;
        }
        Ok(Self::inline(named, body, length))
    }
}
