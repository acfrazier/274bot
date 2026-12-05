#[cfg(not(any(test, feature = "test-support")))]
use client::io::Packet;
use client::io::{map_client_prot, ClientProt, ClientRevision};

use super::errors::{PacketError, PacketLength};
use super::registry::{packet_metadata, PacketMetadata};
use super::sink::Out;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Body {
    Inline { bytes: [u8; 67], length: u8 },
    Variable(Vec<u8>),
}

/// A complete, validated named packet. Construction grants no emission authority.
///
/// ```compile_fail
/// use api::prot::Send;
/// use client::io::ClientProt;
/// let forged = Send { prot: ClientProt::OPNPC1, value: 99 };
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct Send {
    named: ClientProt,
    body: Body,
    pub(super) catalog_revision: Option<ClientRevision>,
}

pub(super) fn integer(
    field: &'static str,
    value: i32,
    min: i32,
    max: i32,
) -> Result<i32, PacketError> {
    if !(min..=max).contains(&value) {
        return Err(PacketError::IntegerOutOfRange {
            field,
            value: i64::from(value),
            min: i64::from(min),
            max: i64::from(max),
        });
    }
    Ok(value)
}

macro_rules! words {
    ($($method:ident => $named:ident ($($field:ident),*);)*) => {
        impl Send {
            $(#[doc = concat!("Build `", stringify!($named), "` with unsigned two-byte fields in decoder order.")]
            pub fn $method($($field: i32),*) -> Result<Self, PacketError> {
                $(integer(stringify!($field), $field, 0, 65535)?;)*
                let mut bytes = [0; 67];
                let mut length = 0;
                $(bytes[length..length + 2].copy_from_slice(&($field as u16).to_be_bytes());
                  length += 2;)*
                Ok(Self::inline(ClientProt::$named, bytes, length))
            })*
        }
    };
}

words! {
    if_button => IF_BUTTON(child);
    resume_pausebutton => RESUME_PAUSEBUTTON(child);
    event_camera_position => EVENT_CAMERA_POSITION(pitch,yaw);
    anticheat_oplogic2 => ANTICHEAT_OPLOGIC2(value);
    anticheat_oplogic6 => ANTICHEAT_OPLOGIC6(value);
    opobj1 => OPOBJ1(x,z,obj); opobj2 => OPOBJ2(x,z,obj);
    opobj3 => OPOBJ3(x,z,obj); opobj4 => OPOBJ4(x,z,obj); opobj5 => OPOBJ5(x,z,obj);
    opobjt => OPOBJT(x,z,obj,spell); opobju => OPOBJU(x,z,obj,use_obj,use_slot,use_com);
    oploc1 => OPLOC1(x,z,loc); oploc2 => OPLOC2(x,z,loc);
    oploc3 => OPLOC3(x,z,loc); oploc4 => OPLOC4(x,z,loc); oploc5 => OPLOC5(x,z,loc);
    oploct => OPLOCT(x,z,loc,spell); oplocu => OPLOCU(x,z,loc,use_obj,use_slot,use_com);
    opnpc1 => OPNPC1(npc); opnpc2 => OPNPC2(npc); opnpc3 => OPNPC3(npc);
    opnpc4 => OPNPC4(npc); opnpc5 => OPNPC5(npc); opnpct => OPNPCT(npc,spell);
    opnpcu => OPNPCU(npc,use_obj,use_slot,use_com);
    opplayer1 => OPPLAYER1(player); opplayer2 => OPPLAYER2(player); opplayer3 => OPPLAYER3(player);
    opplayer4 => OPPLAYER4(player); opplayer5 => OPPLAYER5(player); opplayert => OPPLAYERT(player,spell);
    opplayeru => OPPLAYERU(player,use_obj,use_slot,use_com);
    opheld1 => OPHELD1(obj,slot,com); opheld2 => OPHELD2(obj,slot,com);
    opheld3 => OPHELD3(obj,slot,com); opheld4 => OPHELD4(obj,slot,com); opheld5 => OPHELD5(obj,slot,com);
    opheldt => OPHELDT(obj,slot,com,spell); opheldu => OPHELDU(obj,slot,com,use_obj,use_slot,use_com);
    inv_button1 => INV_BUTTON1(obj,slot,com); inv_button2 => INV_BUTTON2(obj,slot,com);
    inv_button3 => INV_BUTTON3(obj,slot,com); inv_button4 => INV_BUTTON4(obj,slot,com);
    inv_button5 => INV_BUTTON5(obj,slot,com);
}

macro_rules! empty {
    ($($method:ident => $named:ident),* $(,)?) => {
        impl Send {
            $(#[doc = concat!("Build `", stringify!($named), "` with no body.")]
            pub fn $method() -> Self {
                Self::inline(ClientProt::$named, [0; 67], 0)
            })*
        }
    };
}
empty! {
    no_timeout => NO_TIMEOUT, idle_timer => IDLE_TIMER, close_modal => CLOSE_MODAL,
    map_build_complete => MAP_BUILD_COMPLETE, anticheat_cyclelogic5 => ANTICHEAT_CYCLELOGIC5,
    anticheat_cyclelogic7 => ANTICHEAT_CYCLELOGIC7,
}

macro_rules! bytes {
    ($($method:ident => $named:ident),* $(,)?) => {
        impl Send {
            $(#[doc = concat!("Build `", stringify!($named), "` with an unsigned byte.")]
            pub fn $method(value: i32) -> Result<Self, PacketError> {
                integer("value", value, 0, 255)?;
                let mut body = [0; 67];
                body[0] = value as u8;
                Ok(Self::inline(ClientProt::$named, body, 1))
            })*
        }
    };
}
bytes! {
    anticheat_oplogic4 => ANTICHEAT_OPLOGIC4, anticheat_oplogic5 => ANTICHEAT_OPLOGIC5,
    anticheat_oplogic8 => ANTICHEAT_OPLOGIC8, anticheat_cyclelogic3 => ANTICHEAT_CYCLELOGIC3,
    anticheat_cyclelogic4 => ANTICHEAT_CYCLELOGIC4, anticheat_cyclelogic6 => ANTICHEAT_CYCLELOGIC6,
}

macro_rules! signed_words {
    ($($method:ident => $named:ident),* $(,)?) => {
        impl Send {
            $(#[doc = concat!("Build `", stringify!($named), "` with its full signed 32-bit word.")]
            pub fn $method(value: i32) -> Self {
                let mut body = [0; 67];
                body[..4].copy_from_slice(&value.to_be_bytes());
                Self::inline(ClientProt::$named, body, 4)
            })*
        }
    };
}
signed_words! {
    count_dialog => RESUME_P_COUNTDIALOG, anticheat_oplogic1 => ANTICHEAT_OPLOGIC1,
    anticheat_oplogic3 => ANTICHEAT_OPLOGIC3, anticheat_oplogic7 => ANTICHEAT_OPLOGIC7,
}

impl Send {
    pub(super) fn inline(named: ClientProt, bytes: [u8; 67], length: usize) -> Self {
        Self {
            named,
            body: Body::Inline {
                bytes,
                length: length as u8,
            },
            catalog_revision: None,
        }
    }

    pub(super) fn variable(named: ClientProt, bytes: Vec<u8>) -> Result<Self, PacketError> {
        PacketLength::VarByte.validate(bytes.len())?;
        Ok(Self {
            named,
            body: Body::Variable(bytes),
            catalog_revision: None,
        })
    }

    /// The named identity, before revision mapping. It cannot change the packet.
    pub fn named_packet(&self) -> ClientProt {
        self.named
    }

    /// The complete validated body, without opcode or framing prefix.
    pub fn body(&self) -> &[u8] {
        match &self.body {
            Body::Inline { bytes, length } => &bytes[..usize::from(*length)],
            Body::Variable(bytes) => bytes,
        }
    }

    /// Validate the complete packet for one selected revision without writing
    /// bytes or advancing the cipher.
    pub fn validate_for_revision(
        &self,
        revision: ClientRevision,
    ) -> Result<PacketMetadata, PacketError> {
        if self
            .catalog_revision
            .is_some_and(|selected| selected != revision)
        {
            return Err(PacketError::RevisionMismatch);
        }
        let selected = map_client_prot(revision, self.named);
        let framing = framing_of(selected.length)?;
        framing.validate(self.body().len())?;
        let opcode = u8::try_from(selected.id)
            .map_err(|_| PacketError::InvalidShape("opcode is outside one byte"))?;
        packet_metadata(revision, opcode)
            .ok_or(PacketError::InvalidShape("unsupported selected packet"))
    }

    /// Validate the selected row and append through the normal encrypted sink.
    /// Refusals precede every output write, including opcode encryption.
    /// Product builds accept only the concrete client `Packet`. The `test-support`
    /// feature also admits raw recorders for tests.
    pub fn write_for_revision(
        &self,
        revision: ClientRevision,
        #[cfg(any(test, feature = "test-support"))] out: &mut dyn Out,
        #[cfg(not(any(test, feature = "test-support")))] out: &mut Packet,
    ) -> Result<(), PacketError> {
        self.write_to(revision, out)
    }

    fn write_to(&self, revision: ClientRevision, out: &mut dyn Out) -> Result<(), PacketError> {
        let metadata = self.validate_for_revision(revision)?;
        let framing = framing_of(metadata.length)?;
        let body = self.body();
        out.p1_enc(i32::from(metadata.opcode));
        write_length_prefix(framing, body, out);
        write_scalar_body(framing, self.named, body, out);
        out.finish_packet();
        Ok(())
    }
}

fn framing_of(length: i32) -> Result<PacketLength, PacketError> {
    match length {
        -1 => Ok(PacketLength::VarByte),
        -2 => Ok(PacketLength::VarShort),
        length if length >= 0 => Ok(PacketLength::Fixed(length as usize)),
        _ => Err(PacketError::InvalidShape("unsupported framing")),
    }
}

fn write_length_prefix(framing: PacketLength, body: &[u8], out: &mut dyn Out) {
    match framing {
        PacketLength::VarByte => out.p1(body.len() as i32),
        PacketLength::VarShort => out.p2(body.len() as i32),
        PacketLength::Fixed(_) => {}
    }
}

fn write_scalar_body(framing: PacketLength, named: ClientProt, body: &[u8], out: &mut dyn Out) {
    if matches!(framing, PacketLength::Fixed(2)) {
        out.p2(i32::from(u16::from_be_bytes([body[0], body[1]])));
    } else if matches!(framing, PacketLength::Fixed(4)) {
        out.p4(i32::from_be_bytes([body[0], body[1], body[2], body[3]]));
    } else if is_movement_packet(named) {
        out.p1(i32::from(body[0]));
        out.p2(i32::from(u16::from_be_bytes([body[1], body[2]])));
        out.p2(i32::from(u16::from_be_bytes([body[3], body[4]])));
        out.pbytes(&body[5..]);
    } else {
        out.pbytes(body);
    }
}

fn is_movement_packet(named: ClientProt) -> bool {
    [
        ClientProt::MOVE_GAMECLICK,
        ClientProt::MOVE_OPCLICK,
        ClientProt::MOVE_MINIMAPCLICK,
    ]
    .contains(&named)
}
