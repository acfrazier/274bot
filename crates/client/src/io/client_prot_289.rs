//! Revision 289 client→server packet table.
//!
//! Additive beside the public 274 [`super::ClientProt`] constants. IDs are
//! source-grounded from primary `client.java` `method465` / `method160` /
//! `method206` call sites (openrs2-nonfree 0c00ef24) and match the named
//! `CLIENT_VERSION = 289` engine table. Payload lengths for the basic
//! action cut (walk, NPC/loc/object/player/held/widget/dialog/count, map
//! build, chat mode) are counted from the write sequences after each
//! opcode; shapes match 274 for these families. Cleanup H adds R289-only
//! input/lifecycle emitters and ordered-byte production-path coverage for
//! all 82 named rows; see docs/revision-289/cleanup-h-report.md.

use super::ClientProt;

mod tables;

/// Named 289 outbound opcodes. Public 274 [`ClientProt`] constants stay
/// unchanged; sessions select this table only when `ClientRevision::R289`.
pub struct ClientProt289;

impl ClientProt289 {
    pub const NO_TIMEOUT: ClientProt = ClientProt { id: 181, length: 0 };
    pub const IDLE_TIMER: ClientProt = ClientProt { id: 145, length: 0 };

    pub const EVENT_MOUSE_CLICK: ClientProt = ClientProt { id: 224, length: 4 };
    pub const EVENT_MOUSE_MOVE: ClientProt = ClientProt {
        id: 229,
        length: -1,
    };
    pub const EVENT_APPLET_FOCUS: ClientProt = ClientProt { id: 149, length: 1 };
    pub const EVENT_CAMERA_POSITION: ClientProt = ClientProt { id: 193, length: 4 };

    pub const ANTICHEAT_OPLOGIC1: ClientProt = ClientProt { id: 195, length: 4 };
    pub const ANTICHEAT_OPLOGIC2: ClientProt = ClientProt { id: 81, length: 2 };
    pub const ANTICHEAT_OPLOGIC3: ClientProt = ClientProt { id: 122, length: 4 };
    pub const ANTICHEAT_OPLOGIC4: ClientProt = ClientProt { id: 49, length: 1 };
    pub const ANTICHEAT_OPLOGIC5: ClientProt = ClientProt { id: 46, length: 1 };
    pub const ANTICHEAT_OPLOGIC6: ClientProt = ClientProt { id: 73, length: 2 };
    pub const ANTICHEAT_OPLOGIC7: ClientProt = ClientProt { id: 133, length: 4 };
    pub const ANTICHEAT_OPLOGIC8: ClientProt = ClientProt { id: 168, length: 1 };
    pub const ANTICHEAT_OPLOGIC9: ClientProt = ClientProt { id: 88, length: 3 };

    pub const ANTICHEAT_CYCLELOGIC1: ClientProt = ClientProt {
        id: 130,
        length: -1,
    };
    pub const ANTICHEAT_CYCLELOGIC2: ClientProt = ClientProt {
        id: 154,
        length: -1,
    };
    pub const ANTICHEAT_CYCLELOGIC3: ClientProt = ClientProt { id: 125, length: 1 };
    pub const ANTICHEAT_CYCLELOGIC4: ClientProt = ClientProt { id: 137, length: 1 };
    pub const ANTICHEAT_CYCLELOGIC5: ClientProt = ClientProt { id: 85, length: 0 };
    pub const ANTICHEAT_CYCLELOGIC6: ClientProt = ClientProt { id: 255, length: 1 };
    pub const ANTICHEAT_CYCLELOGIC7: ClientProt = ClientProt { id: 232, length: 0 };

    // Object ops — method216 OPOBJ* : p2 x, p2 z, p2 objId (+ extras for T/U)
    pub const OPOBJ1: ClientProt = ClientProt { id: 97, length: 6 };
    pub const OPOBJ2: ClientProt = ClientProt { id: 4, length: 6 };
    pub const OPOBJ3: ClientProt = ClientProt { id: 110, length: 6 };
    pub const OPOBJ4: ClientProt = ClientProt { id: 147, length: 6 };
    pub const OPOBJ5: ClientProt = ClientProt { id: 22, length: 6 };
    pub const OPOBJT: ClientProt = ClientProt { id: 241, length: 8 };
    pub const OPOBJU: ClientProt = ClientProt { id: 55, length: 12 };

    // NPC ops — p2 index (+ spell/use fields for T/U)
    pub const OPNPC1: ClientProt = ClientProt { id: 252, length: 2 };
    pub const OPNPC2: ClientProt = ClientProt { id: 21, length: 2 };
    pub const OPNPC3: ClientProt = ClientProt { id: 178, length: 2 };
    pub const OPNPC4: ClientProt = ClientProt { id: 30, length: 2 };
    pub const OPNPC5: ClientProt = ClientProt { id: 247, length: 2 };
    pub const OPNPCT: ClientProt = ClientProt { id: 108, length: 4 };
    pub const OPNPCU: ClientProt = ClientProt { id: 160, length: 8 };

    // Loc ops — method160: p2 sceneX, p2 sceneZ, p2 locId (+ T/U extras)
    pub const OPLOC1: ClientProt = ClientProt { id: 10, length: 6 };
    pub const OPLOC2: ClientProt = ClientProt { id: 45, length: 6 };
    pub const OPLOC3: ClientProt = ClientProt { id: 196, length: 6 };
    pub const OPLOC4: ClientProt = ClientProt { id: 53, length: 6 };
    pub const OPLOC5: ClientProt = ClientProt { id: 126, length: 6 };
    pub const OPLOCT: ClientProt = ClientProt { id: 218, length: 8 };
    pub const OPLOCU: ClientProt = ClientProt {
        id: 184,
        length: 12,
    };

    // Player ops
    pub const OPPLAYER1: ClientProt = ClientProt { id: 220, length: 2 };
    pub const OPPLAYER2: ClientProt = ClientProt { id: 51, length: 2 };
    pub const OPPLAYER3: ClientProt = ClientProt { id: 13, length: 2 };
    pub const OPPLAYER4: ClientProt = ClientProt { id: 189, length: 2 };
    pub const OPPLAYER5: ClientProt = ClientProt { id: 69, length: 2 };
    pub const OPPLAYERT: ClientProt = ClientProt { id: 138, length: 4 };
    pub const OPPLAYERU: ClientProt = ClientProt { id: 16, length: 8 };

    // Held / inv button
    pub const OPHELD1: ClientProt = ClientProt { id: 76, length: 6 };
    pub const OPHELD2: ClientProt = ClientProt { id: 177, length: 6 };
    pub const OPHELD3: ClientProt = ClientProt { id: 40, length: 6 };
    pub const OPHELD4: ClientProt = ClientProt { id: 191, length: 6 };
    pub const OPHELD5: ClientProt = ClientProt { id: 79, length: 6 };
    pub const OPHELDT: ClientProt = ClientProt { id: 112, length: 8 };
    pub const OPHELDU: ClientProt = ClientProt {
        id: 200,
        length: 12,
    };

    pub const INV_BUTTON1: ClientProt = ClientProt { id: 44, length: 6 };
    pub const INV_BUTTON2: ClientProt = ClientProt { id: 111, length: 6 };
    pub const INV_BUTTON3: ClientProt = ClientProt { id: 124, length: 6 };
    pub const INV_BUTTON4: ClientProt = ClientProt { id: 248, length: 6 };
    pub const INV_BUTTON5: ClientProt = ClientProt { id: 227, length: 6 };

    pub const IF_BUTTON: ClientProt = ClientProt { id: 86, length: 2 };
    pub const RESUME_PAUSEBUTTON: ClientProt = ClientProt { id: 166, length: 2 };
    pub const CLOSE_MODAL: ClientProt = ClientProt { id: 93, length: 0 };
    pub const RESUME_P_COUNTDIALOG: ClientProt = ClientProt { id: 180, length: 4 };
    pub const TUT_CLICKSIDE: ClientProt = ClientProt { id: 146, length: 1 };

    pub const MAP_BUILD_COMPLETE: ClientProt = ClientProt { id: 214, length: 0 };
    pub const MOVE_OPCLICK: ClientProt = ClientProt { id: 67, length: -1 };
    pub const SEND_SNAPSHOT: ClientProt = ClientProt { id: 94, length: 10 };
    pub const MOVE_MINIMAPCLICK: ClientProt = ClientProt {
        id: 236,
        length: -1,
    };
    pub const INV_BUTTOND: ClientProt = ClientProt { id: 253, length: 7 };
    pub const IGNORELIST_DEL: ClientProt = ClientProt { id: 251, length: 8 };
    pub const IGNORELIST_ADD: ClientProt = ClientProt { id: 192, length: 8 };
    pub const IDK_SAVEDESIGN: ClientProt = ClientProt { id: 27, length: 13 };
    pub const CHAT_SETMODE: ClientProt = ClientProt { id: 161, length: 3 };
    pub const MESSAGE_PRIVATE: ClientProt = ClientProt {
        id: 107,
        length: -1,
    };
    pub const FRIENDLIST_DEL: ClientProt = ClientProt { id: 203, length: 8 };
    pub const FRIENDLIST_ADD: ClientProt = ClientProt { id: 235, length: 8 };
    pub const CLIENT_CHEAT: ClientProt = ClientProt { id: 34, length: -1 };
    pub const MESSAGE_PUBLIC: ClientProt = ClientProt {
        id: 156,
        length: -1,
    };
    pub const MOVE_GAMECLICK: ClientProt = ClientProt {
        id: 234,
        length: -1,
    };
}

/// Map a 274 public [`ClientProt`] constant to the revision-selected row.
/// R289 fails closed on any 274 constant that is not in the stage-3 table.
/// R377 maps only identical-body shared writers; revision-specific bodies use
/// `outbound_377`. A negative id rejects an unsupported writer before the client
/// flushes its buffer, rather than panicking or sending a legacy packet.
pub fn map_client_prot(revision: super::ClientRevision, p274: ClientProt) -> ClientProt {
    use super::ClientRevision;
    match revision {
        ClientRevision::R274 => p274,
        ClientRevision::R377 => {
            tables::map_377(p274.id).unwrap_or(ClientProt { id: -1, length: 0 })
        }
        ClientRevision::R289 => tables::map_289(p274.id).unwrap_or_else(|| {
            panic!(
                "R289 outbound fail-closed: no stage-3 mapping for 274 ClientProt id {}",
                p274.id
            )
        }),
    }
}
