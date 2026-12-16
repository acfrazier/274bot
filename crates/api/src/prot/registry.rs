use std::sync::LazyLock;

use crate::domain::ClientRevision;

use super::wire::{map_client_prot, ClientProt, ClientProt377};

/// One legal outbound packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegalSend {
    /// The selected opcode.
    pub id: i32,
    /// The fixed body size, or -1 for a one-byte variable prefix.
    pub length: i32,
}

macro_rules! legal_send {
    ($($name:ident),* $(,)?) => {
        const NAMED_CLIENT_PROTS: &[ClientProt] = &[
            $(ClientProt::$name),*
        ];
        /// Every legal named outbound row in revision 274.
        pub const LEGAL_SEND: &[LegalSend] = &[
            $(LegalSend {
                id: ClientProt::$name.id,
                length: ClientProt::$name.length,
            }),*
        ];
    };
}

legal_send!(
    NO_TIMEOUT,
    IDLE_TIMER,
    EVENT_MOUSE_CLICK,
    EVENT_MOUSE_MOVE,
    EVENT_APPLET_FOCUS,
    EVENT_CAMERA_POSITION,
    ANTICHEAT_OPLOGIC1,
    ANTICHEAT_OPLOGIC2,
    ANTICHEAT_OPLOGIC3,
    ANTICHEAT_OPLOGIC4,
    ANTICHEAT_OPLOGIC5,
    ANTICHEAT_OPLOGIC6,
    ANTICHEAT_OPLOGIC7,
    ANTICHEAT_OPLOGIC8,
    ANTICHEAT_OPLOGIC9,
    ANTICHEAT_CYCLELOGIC1,
    ANTICHEAT_CYCLELOGIC2,
    ANTICHEAT_CYCLELOGIC3,
    ANTICHEAT_CYCLELOGIC4,
    ANTICHEAT_CYCLELOGIC5,
    ANTICHEAT_CYCLELOGIC6,
    ANTICHEAT_CYCLELOGIC7,
    OPOBJ1,
    OPOBJ2,
    OPOBJ3,
    OPOBJ4,
    OPOBJ5,
    OPOBJT,
    OPOBJU,
    OPNPC1,
    OPNPC2,
    OPNPC3,
    OPNPC4,
    OPNPC5,
    OPNPCT,
    OPNPCU,
    OPLOC1,
    OPLOC2,
    OPLOC3,
    OPLOC4,
    OPLOC5,
    OPLOCT,
    OPLOCU,
    OPPLAYER1,
    OPPLAYER2,
    OPPLAYER3,
    OPPLAYER4,
    OPPLAYER5,
    OPPLAYERT,
    OPPLAYERU,
    OPHELD1,
    OPHELD2,
    OPHELD3,
    OPHELD4,
    OPHELD5,
    OPHELDT,
    OPHELDU,
    INV_BUTTON1,
    INV_BUTTON2,
    INV_BUTTON3,
    INV_BUTTON4,
    INV_BUTTON5,
    IF_BUTTON,
    RESUME_PAUSEBUTTON,
    CLOSE_MODAL,
    RESUME_P_COUNTDIALOG,
    TUT_CLICKSIDE,
    MAP_BUILD_COMPLETE,
    MOVE_OPCLICK,
    REPORT_ABUSE,
    MOVE_MINIMAPCLICK,
    INV_BUTTOND,
    IGNORELIST_DEL,
    IGNORELIST_ADD,
    IDK_SAVEDESIGN,
    CHAT_SETMODE,
    MESSAGE_PRIVATE,
    FRIENDLIST_DEL,
    FRIENDLIST_ADD,
    CLIENT_CHEAT,
    MESSAGE_PUBLIC,
    MOVE_GAMECLICK,
);

/// Legal outbound rows selected by named packet identity for `revision`.
/// The existing [`LEGAL_SEND`] constant remains the revision-274 table.
/// Revision 377 exposes only rows with a known semantic identity; unknown
/// 377 wire packets are intentionally omitted.
pub fn legal_sends_for(revision: ClientRevision) -> Vec<LegalSend> {
    if revision == ClientRevision::R377 {
        return R377_NAMED_CLIENT_PROTS
            .iter()
            .map(|(_, selected)| LegalSend {
                id: selected.id,
                length: selected.length,
            })
            .collect();
    }
    NAMED_CLIENT_PROTS
        .iter()
        .map(|named| {
            let selected = map_client_prot(revision, *named);
            LegalSend {
                id: selected.id,
                length: selected.length,
            }
        })
        .collect()
}

/// Category charged by the engine's per-tick decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketCategory {
    /// Normal game actions, including movement and chat input.
    UserEvent,
    /// Client telemetry, focus and idle events.
    ClientEvent,
    /// An engine-restricted event category; no current named row uses it.
    RestrictedEvent,
    /// Client housekeeping excluded from input accounting.
    Housekeeping,
}

/// Selected metadata for one named packet opcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketMetadata {
    /// The selected revision's opcode byte.
    pub opcode: u8,
    /// The named protocol identity before revision mapping.
    pub named: ClientProt,
    /// The fixed body size, `-1` for VAR_BYTE or `-2` for VAR_SHORT.
    pub length: i32,
    /// The engine input category or housekeeping classification.
    pub category: PacketCategory,
}

const R377_NAMED_CLIENT_PROTS: &[(ClientProt, ClientProt)] = &[
    (ClientProt::NO_TIMEOUT, ClientProt377::NO_TIMEOUT),
    (ClientProt::IDLE_TIMER, ClientProt377::IDLE_TIMER),
    (
        ClientProt::EVENT_MOUSE_CLICK,
        ClientProt377::EVENT_MOUSE_CLICK,
    ),
    (
        ClientProt::EVENT_MOUSE_MOVE,
        ClientProt377::EVENT_MOUSE_MOVE,
    ),
    (
        ClientProt::EVENT_APPLET_FOCUS,
        ClientProt377::EVENT_HAS_WINDOW,
    ),
    (
        ClientProt::EVENT_APPLET_FOCUS,
        ClientProt377::EVENT_APPLET_FOCUS,
    ),
    (
        ClientProt::EVENT_CAMERA_POSITION,
        ClientProt377::EVENT_CAMERA_POSITION,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC1,
        ClientProt377::ANTICHEAT_OPLOGIC1,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC2,
        ClientProt377::ANTICHEAT_OPLOGIC2,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC3,
        ClientProt377::ANTICHEAT_OPLOGIC3,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC4,
        ClientProt377::ANTICHEAT_OPLOGIC4,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC5,
        ClientProt377::ANTICHEAT_OPLOGIC5,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC1,
        ClientProt377::ANTICHEAT_CYCLELOGIC1,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC2,
        ClientProt377::ANTICHEAT_CYCLELOGIC2,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC3,
        ClientProt377::ANTICHEAT_CYCLELOGIC3,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC4,
        ClientProt377::ANTICHEAT_CYCLELOGIC4,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC5,
        ClientProt377::ANTICHEAT_CYCLELOGIC5,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC6,
        ClientProt377::ANTICHEAT_CYCLELOGIC6,
    ),
    (ClientProt::OPOBJ1, ClientProt377::OPOBJ1),
    (ClientProt::OPOBJ2, ClientProt377::OPOBJ2),
    (ClientProt::OPOBJ3, ClientProt377::OPOBJ3),
    (ClientProt::OPOBJ4, ClientProt377::OPOBJ4),
    (ClientProt::OPOBJ5, ClientProt377::OPOBJ5),
    (ClientProt::OPOBJT, ClientProt377::OPOBJT),
    (ClientProt::OPOBJU, ClientProt377::OPOBJU),
    (ClientProt::OPNPC1, ClientProt377::OPNPC1),
    (ClientProt::OPNPC2, ClientProt377::OPNPC2),
    (ClientProt::OPNPC3, ClientProt377::OPNPC3),
    (ClientProt::OPNPC4, ClientProt377::OPNPC4),
    (ClientProt::OPNPC5, ClientProt377::OPNPC5),
    (ClientProt::OPNPCT, ClientProt377::OPNPCT),
    (ClientProt::OPNPCU, ClientProt377::OPNPCU),
    (ClientProt::OPLOC1, ClientProt377::OPLOC1),
    (ClientProt::OPLOC2, ClientProt377::OPLOC2),
    (ClientProt::OPLOC3, ClientProt377::OPLOC3),
    (ClientProt::OPLOC4, ClientProt377::OPLOC4),
    (ClientProt::OPLOC5, ClientProt377::OPLOC5),
    (ClientProt::OPLOCT, ClientProt377::OPLOCT),
    (ClientProt::OPLOCU, ClientProt377::OPLOCU),
    (ClientProt::OPPLAYER1, ClientProt377::OPPLAYER1),
    (ClientProt::OPPLAYER2, ClientProt377::OPPLAYER2),
    (ClientProt::OPPLAYER3, ClientProt377::OPPLAYER3),
    (ClientProt::OPPLAYER4, ClientProt377::OPPLAYER4),
    (ClientProt::OPPLAYER5, ClientProt377::OPPLAYER5),
    (ClientProt::OPPLAYERT, ClientProt377::OPPLAYERT),
    (ClientProt::OPPLAYERU, ClientProt377::OPPLAYERU),
    (ClientProt::OPHELD1, ClientProt377::OPHELD1),
    (ClientProt::OPHELD2, ClientProt377::OPHELD2),
    (ClientProt::OPHELD3, ClientProt377::OPHELD3),
    (ClientProt::OPHELD4, ClientProt377::OPHELD4),
    (ClientProt::OPHELD5, ClientProt377::OPHELD5),
    (ClientProt::OPHELDT, ClientProt377::OPHELDT),
    (ClientProt::OPHELDU, ClientProt377::OPHELDU),
    (ClientProt::INV_BUTTON1, ClientProt377::INV_BUTTON1),
    (ClientProt::INV_BUTTON2, ClientProt377::INV_BUTTON2),
    (ClientProt::INV_BUTTON3, ClientProt377::INV_BUTTON3),
    (ClientProt::INV_BUTTON4, ClientProt377::INV_BUTTON4),
    (ClientProt::INV_BUTTON5, ClientProt377::INV_BUTTON5),
    (ClientProt::IF_BUTTON, ClientProt377::IF_BUTTON),
    (
        ClientProt::RESUME_PAUSEBUTTON,
        ClientProt377::RESUME_PAUSEBUTTON,
    ),
    (ClientProt::CLOSE_MODAL, ClientProt377::CLOSE_MODAL),
    (
        ClientProt::RESUME_P_COUNTDIALOG,
        ClientProt377::RESUME_P_COUNTDIALOG,
    ),
    (ClientProt::TUT_CLICKSIDE, ClientProt377::TUT_CLICKSIDE),
    (
        ClientProt::MAP_BUILD_COMPLETE,
        ClientProt377::MAP_BUILD_COMPLETE,
    ),
    (ClientProt::MOVE_OPCLICK, ClientProt377::MOVE_OPCLICK),
    (
        ClientProt::MOVE_MINIMAPCLICK,
        ClientProt377::MOVE_MINIMAPCLICK,
    ),
    (ClientProt::INV_BUTTOND, ClientProt377::INV_BUTTOND),
    (ClientProt::IGNORELIST_DEL, ClientProt377::IGNORELIST_DEL),
    (ClientProt::IGNORELIST_ADD, ClientProt377::IGNORELIST_ADD),
    (ClientProt::IDK_SAVEDESIGN, ClientProt377::IDK_SAVEDESIGN),
    (ClientProt::CHAT_SETMODE, ClientProt377::CHAT_SETMODE),
    (ClientProt::MESSAGE_PRIVATE, ClientProt377::MESSAGE_PRIVATE),
    (ClientProt::FRIENDLIST_DEL, ClientProt377::FRIENDLIST_DEL),
    (ClientProt::FRIENDLIST_ADD, ClientProt377::FRIENDLIST_ADD),
    (ClientProt::CLIENT_CHEAT, ClientProt377::CLIENT_CHEAT),
    (ClientProt::MESSAGE_PUBLIC, ClientProt377::MESSAGE_PUBLIC),
    (ClientProt::MOVE_GAMECLICK, ClientProt377::MOVE_GAMECLICK),
];

fn packet_category(named: ClientProt) -> PacketCategory {
    match named {
        ClientProt::NO_TIMEOUT
        | ClientProt::MAP_BUILD_COMPLETE
        | ClientProt::ANTICHEAT_OPLOGIC1
        | ClientProt::ANTICHEAT_OPLOGIC2
        | ClientProt::ANTICHEAT_OPLOGIC3
        | ClientProt::ANTICHEAT_OPLOGIC4
        | ClientProt::ANTICHEAT_OPLOGIC5
        | ClientProt::ANTICHEAT_OPLOGIC6
        | ClientProt::ANTICHEAT_OPLOGIC7
        | ClientProt::ANTICHEAT_OPLOGIC8
        | ClientProt::ANTICHEAT_OPLOGIC9
        | ClientProt::ANTICHEAT_CYCLELOGIC1
        | ClientProt::ANTICHEAT_CYCLELOGIC2
        | ClientProt::ANTICHEAT_CYCLELOGIC3
        | ClientProt::ANTICHEAT_CYCLELOGIC4
        | ClientProt::ANTICHEAT_CYCLELOGIC5
        | ClientProt::ANTICHEAT_CYCLELOGIC6
        | ClientProt::ANTICHEAT_CYCLELOGIC7 => PacketCategory::Housekeeping,
        ClientProt::IDLE_TIMER
        | ClientProt::EVENT_MOUSE_CLICK
        | ClientProt::EVENT_MOUSE_MOVE
        | ClientProt::EVENT_APPLET_FOCUS
        | ClientProt::EVENT_CAMERA_POSITION => PacketCategory::ClientEvent,
        _ => PacketCategory::UserEvent,
    }
}

const EMPTY_METADATA: [Option<PacketMetadata>; 256] = [None; 256];
static PACKET_METADATA: LazyLock<[[Option<PacketMetadata>; 256]; 3]> = LazyLock::new(|| {
    let mut tables = [EMPTY_METADATA; 3];
    for &named in NAMED_CLIENT_PROTS {
        let category = packet_category(named);
        for (index, revision) in [ClientRevision::R274, ClientRevision::R289]
            .into_iter()
            .enumerate()
        {
            let selected = map_client_prot(revision, named);
            if let Ok(opcode) = u8::try_from(selected.id) {
                tables[index][usize::from(opcode)] = Some(PacketMetadata {
                    opcode,
                    named,
                    length: selected.length,
                    category,
                });
            }
        }
    }
    for &(named, selected) in R377_NAMED_CLIENT_PROTS {
        let Ok(opcode) = u8::try_from(selected.id) else {
            continue;
        };
        tables[2][usize::from(opcode)] = Some(PacketMetadata {
            opcode,
            named,
            length: selected.length,
            category: packet_category(named),
        });
    }
    tables
});

/// Return metadata for an observed opcode without allocating or scanning tables.
pub fn packet_metadata(revision: ClientRevision, opcode: u8) -> Option<PacketMetadata> {
    let index = match revision {
        ClientRevision::R274 => 0,
        ClientRevision::R289 => 1,
        ClientRevision::R377 => 2,
    };
    PACKET_METADATA[index][usize::from(opcode)]
}
