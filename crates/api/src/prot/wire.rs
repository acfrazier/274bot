//! Pure outbound protocol row tables for revisions 274, 289, and 377, plus
//! RS2 nibble chat packing.

use crate::domain::ClientRevision;

/// One client-to-server opcode and fixed body length (`-1` for var-byte).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientProt {
    /// Wire opcode id (`-1` when unsupported in a revision).
    pub id: i32,
    /// Fixed body length in bytes, or `-1` for a 1-byte length prefix.
    pub length: i32,
}

impl ClientProt {
    pub const NO_TIMEOUT: ClientProt = ClientProt { id: 120, length: 0 };

    pub const IDLE_TIMER: ClientProt = ClientProt { id: 209, length: 0 };
    pub const EVENT_MOUSE_CLICK: ClientProt = ClientProt { id: 20, length: 4 };
    pub const EVENT_MOUSE_MOVE: ClientProt = ClientProt {
        id: 222,
        length: -1,
    };
    pub const EVENT_APPLET_FOCUS: ClientProt = ClientProt { id: 73, length: 1 };
    pub const EVENT_CAMERA_POSITION: ClientProt = ClientProt { id: 53, length: 4 };

    pub const ANTICHEAT_OPLOGIC1: ClientProt = ClientProt { id: 219, length: 4 };
    pub const ANTICHEAT_OPLOGIC2: ClientProt = ClientProt { id: 201, length: 2 };
    pub const ANTICHEAT_OPLOGIC3: ClientProt = ClientProt { id: 41, length: 4 };
    pub const ANTICHEAT_OPLOGIC4: ClientProt = ClientProt { id: 80, length: 1 };
    pub const ANTICHEAT_OPLOGIC5: ClientProt = ClientProt { id: 235, length: 1 };
    pub const ANTICHEAT_OPLOGIC6: ClientProt = ClientProt { id: 250, length: 2 };
    pub const ANTICHEAT_OPLOGIC7: ClientProt = ClientProt { id: 25, length: 4 };
    pub const ANTICHEAT_OPLOGIC8: ClientProt = ClientProt { id: 0, length: 1 };
    pub const ANTICHEAT_OPLOGIC9: ClientProt = ClientProt { id: 24, length: 3 };

    pub const ANTICHEAT_CYCLELOGIC1: ClientProt = ClientProt { id: 12, length: -1 };
    pub const ANTICHEAT_CYCLELOGIC2: ClientProt = ClientProt {
        id: 149,
        length: -1,
    };
    pub const ANTICHEAT_CYCLELOGIC3: ClientProt = ClientProt { id: 52, length: 1 };
    pub const ANTICHEAT_CYCLELOGIC4: ClientProt = ClientProt { id: 230, length: 1 };
    pub const ANTICHEAT_CYCLELOGIC5: ClientProt = ClientProt { id: 100, length: 0 };
    pub const ANTICHEAT_CYCLELOGIC6: ClientProt = ClientProt { id: 188, length: 1 };
    pub const ANTICHEAT_CYCLELOGIC7: ClientProt = ClientProt { id: 89, length: 0 };

    pub const OPOBJ1: ClientProt = ClientProt { id: 247, length: 6 };
    pub const OPOBJ2: ClientProt = ClientProt { id: 169, length: 6 };
    pub const OPOBJ3: ClientProt = ClientProt { id: 108, length: 6 };
    pub const OPOBJ4: ClientProt = ClientProt { id: 62, length: 6 };
    pub const OPOBJ5: ClientProt = ClientProt { id: 117, length: 6 };
    pub const OPOBJT: ClientProt = ClientProt { id: 91, length: 8 };
    pub const OPOBJU: ClientProt = ClientProt { id: 39, length: 12 };

    pub const OPNPC1: ClientProt = ClientProt { id: 236, length: 2 };
    pub const OPNPC2: ClientProt = ClientProt { id: 233, length: 2 };
    pub const OPNPC3: ClientProt = ClientProt { id: 223, length: 2 };
    pub const OPNPC4: ClientProt = ClientProt { id: 147, length: 2 };
    pub const OPNPC5: ClientProt = ClientProt { id: 189, length: 2 };
    pub const OPNPCT: ClientProt = ClientProt { id: 181, length: 4 };
    pub const OPNPCU: ClientProt = ClientProt { id: 150, length: 8 };

    pub const OPLOC1: ClientProt = ClientProt { id: 215, length: 6 };
    pub const OPLOC2: ClientProt = ClientProt { id: 103, length: 6 };
    pub const OPLOC3: ClientProt = ClientProt { id: 187, length: 6 };
    pub const OPLOC4: ClientProt = ClientProt { id: 157, length: 6 };
    pub const OPLOC5: ClientProt = ClientProt { id: 127, length: 6 };
    pub const OPLOCT: ClientProt = ClientProt { id: 213, length: 8 };
    pub const OPLOCU: ClientProt = ClientProt { id: 60, length: 12 };

    pub const OPPLAYER1: ClientProt = ClientProt { id: 109, length: 2 };
    pub const OPPLAYER2: ClientProt = ClientProt { id: 166, length: 2 };
    pub const OPPLAYER3: ClientProt = ClientProt { id: 196, length: 2 };
    pub const OPPLAYER4: ClientProt = ClientProt { id: 98, length: 2 };
    pub const OPPLAYER5: ClientProt = ClientProt { id: 174, length: 2 };
    pub const OPPLAYERT: ClientProt = ClientProt { id: 240, length: 4 };
    pub const OPPLAYERU: ClientProt = ClientProt { id: 36, length: 8 };

    pub const OPHELD1: ClientProt = ClientProt { id: 185, length: 6 };
    pub const OPHELD2: ClientProt = ClientProt { id: 2, length: 6 };
    pub const OPHELD3: ClientProt = ClientProt { id: 123, length: 6 };
    pub const OPHELD4: ClientProt = ClientProt { id: 216, length: 6 };
    pub const OPHELD5: ClientProt = ClientProt { id: 42, length: 6 };
    pub const OPHELDT: ClientProt = ClientProt { id: 135, length: 8 };
    pub const OPHELDU: ClientProt = ClientProt {
        id: 136,
        length: 12,
    };

    pub const INV_BUTTON1: ClientProt = ClientProt { id: 74, length: 6 };
    pub const INV_BUTTON2: ClientProt = ClientProt { id: 82, length: 6 };
    pub const INV_BUTTON3: ClientProt = ClientProt { id: 239, length: 6 };
    pub const INV_BUTTON4: ClientProt = ClientProt { id: 179, length: 6 };
    pub const INV_BUTTON5: ClientProt = ClientProt { id: 46, length: 6 };

    pub const IF_BUTTON: ClientProt = ClientProt { id: 9, length: 2 };
    pub const RESUME_PAUSEBUTTON: ClientProt = ClientProt { id: 72, length: 2 };
    pub const CLOSE_MODAL: ClientProt = ClientProt { id: 51, length: 0 };
    pub const RESUME_P_COUNTDIALOG: ClientProt = ClientProt { id: 102, length: 4 };
    pub const TUT_CLICKSIDE: ClientProt = ClientProt { id: 94, length: 1 };

    pub const MAP_BUILD_COMPLETE: ClientProt = ClientProt { id: 214, length: 0 };
    pub const MOVE_OPCLICK: ClientProt = ClientProt {
        id: 138,
        length: -1,
    };
    pub const REPORT_ABUSE: ClientProt = ClientProt {
        id: 137,
        length: 10,
    };
    pub const MOVE_MINIMAPCLICK: ClientProt = ClientProt { id: 86, length: -1 };
    pub const INV_BUTTOND: ClientProt = ClientProt { id: 93, length: 7 };
    pub const IGNORELIST_DEL: ClientProt = ClientProt { id: 101, length: 8 };
    pub const IGNORELIST_ADD: ClientProt = ClientProt { id: 255, length: 8 };
    pub const IDK_SAVEDESIGN: ClientProt = ClientProt {
        id: 125,
        length: 13,
    };
    pub const CHAT_SETMODE: ClientProt = ClientProt { id: 154, length: 3 };
    pub const MESSAGE_PRIVATE: ClientProt = ClientProt {
        id: 139,
        length: -1,
    };
    pub const FRIENDLIST_DEL: ClientProt = ClientProt { id: 106, length: 8 };
    pub const FRIENDLIST_ADD: ClientProt = ClientProt { id: 13, length: 8 };
    pub const CLIENT_CHEAT: ClientProt = ClientProt {
        id: 224,
        length: -1,
    };
    pub const MESSAGE_PUBLIC: ClientProt = ClientProt {
        id: 253,
        length: -1,
    };
    pub const MOVE_GAMECLICK: ClientProt = ClientProt {
        id: 207,
        length: -1,
    };
}

/// Revision-289 outbound packet constants.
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

    pub const OPOBJ1: ClientProt = ClientProt { id: 97, length: 6 };
    pub const OPOBJ2: ClientProt = ClientProt { id: 4, length: 6 };
    pub const OPOBJ3: ClientProt = ClientProt { id: 110, length: 6 };
    pub const OPOBJ4: ClientProt = ClientProt { id: 147, length: 6 };
    pub const OPOBJ5: ClientProt = ClientProt { id: 22, length: 6 };
    pub const OPOBJT: ClientProt = ClientProt { id: 241, length: 8 };
    pub const OPOBJU: ClientProt = ClientProt { id: 55, length: 12 };

    pub const OPNPC1: ClientProt = ClientProt { id: 252, length: 2 };
    pub const OPNPC2: ClientProt = ClientProt { id: 21, length: 2 };
    pub const OPNPC3: ClientProt = ClientProt { id: 178, length: 2 };
    pub const OPNPC4: ClientProt = ClientProt { id: 30, length: 2 };
    pub const OPNPC5: ClientProt = ClientProt { id: 247, length: 2 };
    pub const OPNPCT: ClientProt = ClientProt { id: 108, length: 4 };
    pub const OPNPCU: ClientProt = ClientProt { id: 160, length: 8 };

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

    pub const OPPLAYER1: ClientProt = ClientProt { id: 220, length: 2 };
    pub const OPPLAYER2: ClientProt = ClientProt { id: 51, length: 2 };
    pub const OPPLAYER3: ClientProt = ClientProt { id: 13, length: 2 };
    pub const OPPLAYER4: ClientProt = ClientProt { id: 189, length: 2 };
    pub const OPPLAYER5: ClientProt = ClientProt { id: 69, length: 2 };
    pub const OPPLAYERT: ClientProt = ClientProt { id: 138, length: 4 };
    pub const OPPLAYERU: ClientProt = ClientProt { id: 16, length: 8 };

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

/// Revision-377 outbound packet constants.
pub struct ClientProt377;

impl ClientProt377 {
    pub const OPHELDU: ClientProt = ClientProt { id: 1, length: 12 };
    pub const INV_BUTTON1: ClientProt = ClientProt { id: 3, length: 6 };
    pub const OPHELD5: ClientProt = ClientProt { id: 4, length: 6 };
    pub const MAP_BUILD_COMPLETE: ClientProt = ClientProt { id: 6, length: 0 };
    pub const OPNPC5: ClientProt = ClientProt { id: 8, length: 2 };
    pub const OPNPC3: ClientProt = ClientProt { id: 13, length: 2 };
    pub const EVENT_MOUSE_CLICK: ClientProt = ClientProt { id: 19, length: 4 };
    pub const ANTICHEAT_CYCLELOGIC6: ClientProt = ClientProt { id: 22, length: 2 };
    pub const OPHELD2: ClientProt = ClientProt { id: 24, length: 6 };
    pub const MOVE_GAMECLICK: ClientProt = ClientProt { id: 28, length: -1 };
    pub const OPPLAYERT: ClientProt = ClientProt { id: 31, length: 4 };
    pub const OPHELDT: ClientProt = ClientProt { id: 36, length: 8 };
    pub const NO_TIMEOUT: ClientProt = ClientProt { id: 40, length: 0 };
    pub const OPNPC4: ClientProt = ClientProt { id: 42, length: 2 };
    pub const OPPLAYER5: ClientProt = ClientProt { id: 45, length: 2 };
    pub const MESSAGE_PUBLIC: ClientProt = ClientProt { id: 49, length: -1 };
    pub const OPLOC3: ClientProt = ClientProt { id: 50, length: 6 };
    pub const OPOBJ4: ClientProt = ClientProt { id: 54, length: 6 };
    pub const OPLOC5: ClientProt = ClientProt { id: 55, length: 6 };
    pub const CLIENT_CHEAT: ClientProt = ClientProt { id: 56, length: -1 };
    pub const OPNPCU: ClientProt = ClientProt { id: 57, length: 8 };
    pub const OPNPC2: ClientProt = ClientProt { id: 67, length: 2 };
    pub const OPOBJ3: ClientProt = ClientProt { id: 71, length: 6 };
    pub const RESUME_P_COUNTDIALOG: ClientProt = ClientProt { id: 75, length: 4 };
    pub const OPOBJ1: ClientProt = ClientProt { id: 77, length: 6 };
    pub const EVENT_HAS_WINDOW: ClientProt = ClientProt { id: 78, length: 4 };
    pub const IF_BUTTON: ClientProt = ClientProt { id: 79, length: 2 };
    pub const EVENT_SYNTH_ERROR: ClientProt = ClientProt { id: 80, length: 2 };
    pub const OPOBJT: ClientProt = ClientProt { id: 83, length: 8 };
    pub const INV_BUTTON3: ClientProt = ClientProt { id: 91, length: 6 };
    pub const ANTICHEAT_OPLOGIC1: ClientProt = ClientProt { id: 95, length: 4 };
    pub const OPOBJ2: ClientProt = ClientProt { id: 100, length: 6 };
    pub const OPNPCT: ClientProt = ClientProt { id: 104, length: 4 };
    pub const CLOSE_MODAL: ClientProt = ClientProt { id: 110, length: 0 };
    pub const OPNPC1: ClientProt = ClientProt { id: 112, length: 2 };
    pub const OPPLAYER4: ClientProt = ClientProt { id: 116, length: 2 };
    pub const TUT_CLICKSIDE: ClientProt = ClientProt { id: 119, length: 1 };
    pub const FRIENDLIST_ADD: ClientProt = ClientProt { id: 120, length: 8 };
    pub const INV_BUTTOND: ClientProt = ClientProt { id: 123, length: 7 };
    pub const ANTICHEAT_OPLOGIC5: ClientProt = ClientProt { id: 126, length: 1 };
    pub const OPLOC4: ClientProt = ClientProt { id: 136, length: 6 };
    pub const EVENT_CAMERA_POSITION: ClientProt = ClientProt { id: 140, length: 4 };
    pub const FRIENDLIST_DEL: ClientProt = ClientProt { id: 141, length: 8 };
    pub const OPPLAYERU: ClientProt = ClientProt { id: 143, length: 8 };
    pub const OPLOCU: ClientProt = ClientProt {
        id: 152,
        length: 12,
    };
    pub const ANTICHEAT_OPLOGIC3: ClientProt = ClientProt { id: 157, length: 4 };
    pub const INV_BUTTON5: ClientProt = ClientProt { id: 158, length: 6 };
    pub const IGNORELIST_DEL: ClientProt = ClientProt { id: 160, length: 8 };
    pub const OPHELD3: ClientProt = ClientProt { id: 161, length: 6 };
    pub const IDK_SAVEDESIGN: ClientProt = ClientProt {
        id: 163,
        length: 13,
    };
    pub const ANTICHEAT_OPLOGIC2: ClientProt = ClientProt { id: 165, length: 1 };
    pub const ANTICHEAT_CYCLELOGIC2: ClientProt = ClientProt { id: 168, length: 0 };
    pub const EVENT_MOUSE_MOVE: ClientProt = ClientProt {
        id: 171,
        length: -1,
    };
    pub const ANTICHEAT_CYCLELOGIC4: ClientProt = ClientProt { id: 173, length: 3 };
    pub const CHAT_SETMODE: ClientProt = ClientProt { id: 176, length: 3 };
    pub const INV_BUTTON2: ClientProt = ClientProt { id: 177, length: 6 };
    pub const OPLOC1: ClientProt = ClientProt { id: 181, length: 6 };
    pub const SEND_SNAPSHOT: ClientProt = ClientProt {
        id: 184,
        length: 10,
    };
    pub const EVENT_APPLET_FOCUS: ClientProt = ClientProt { id: 187, length: 1 };
    pub const OPPLAYER3: ClientProt = ClientProt { id: 194, length: 2 };
    pub const ANTICHEAT_CYCLELOGIC3: ClientProt = ClientProt { id: 197, length: 4 };
    pub const IDLE_TIMER: ClientProt = ClientProt { id: 202, length: 0 };
    pub const OPHELD1: ClientProt = ClientProt { id: 203, length: 6 };
    pub const RESUME_P_NAMEDIALOG: ClientProt = ClientProt { id: 206, length: 8 };
    pub const OPLOCT: ClientProt = ClientProt { id: 210, length: 8 };
    pub const OPOBJU: ClientProt = ClientProt {
        id: 211,
        length: 12,
    };
    pub const MOVE_MINIMAPCLICK: ClientProt = ClientProt {
        id: 213,
        length: -1,
    };
    pub const IGNORELIST_ADD: ClientProt = ClientProt { id: 217, length: 8 };
    pub const ANTICHEAT_OPLOGIC4: ClientProt = ClientProt { id: 222, length: 3 };
    pub const RESUME_PAUSEBUTTON: ClientProt = ClientProt { id: 226, length: 2 };
    pub const MESSAGE_PRIVATE: ClientProt = ClientProt {
        id: 227,
        length: -1,
    };
    pub const OPHELD4: ClientProt = ClientProt { id: 228, length: 6 };
    pub const OPOBJ5: ClientProt = ClientProt { id: 230, length: 6 };
    pub const INV_BUTTON4: ClientProt = ClientProt { id: 231, length: 6 };
    pub const OPPLAYER2: ClientProt = ClientProt { id: 233, length: 2 };
    pub const OPLOC2: ClientProt = ClientProt { id: 241, length: 6 };
    pub const ANTICHEAT_CYCLELOGIC1: ClientProt = ClientProt {
        id: 244,
        length: -1,
    };
    pub const OPPLAYER1: ClientProt = ClientProt { id: 245, length: 2 };
    pub const MOVE_OPCLICK: ClientProt = ClientProt {
        id: 247,
        length: -1,
    };
    pub const ANTICHEAT_CYCLELOGIC5: ClientProt = ClientProt { id: 248, length: 0 };
}

/// Map a 274 [`ClientProt`] constant onto the selected revision's wire row.
pub fn map_client_prot(revision: ClientRevision, p274: ClientProt) -> ClientProt {
    match revision {
        ClientRevision::R274 => p274,
        ClientRevision::R377 => map_r377(p274),
        ClientRevision::R289 => map_r289(p274),
    }
}

const R377_MAP: &[(i32, ClientProt)] = &[
    (ClientProt::NO_TIMEOUT.id, ClientProt377::NO_TIMEOUT),
    (
        ClientProt::MAP_BUILD_COMPLETE.id,
        ClientProt377::MAP_BUILD_COMPLETE,
    ),
    (ClientProt::IF_BUTTON.id, ClientProt377::IF_BUTTON),
    (ClientProt::IDLE_TIMER.id, ClientProt377::IDLE_TIMER),
    (
        ClientProt::RESUME_PAUSEBUTTON.id,
        ClientProt377::RESUME_PAUSEBUTTON,
    ),
    (ClientProt::CLOSE_MODAL.id, ClientProt377::CLOSE_MODAL),
    (
        ClientProt::RESUME_P_COUNTDIALOG.id,
        ClientProt377::RESUME_P_COUNTDIALOG,
    ),
    (ClientProt::TUT_CLICKSIDE.id, ClientProt377::TUT_CLICKSIDE),
    (ClientProt::IDK_SAVEDESIGN.id, ClientProt377::IDK_SAVEDESIGN),
    (ClientProt::CHAT_SETMODE.id, ClientProt377::CHAT_SETMODE),
    (ClientProt::FRIENDLIST_ADD.id, ClientProt377::FRIENDLIST_ADD),
    (ClientProt::FRIENDLIST_DEL.id, ClientProt377::FRIENDLIST_DEL),
    (ClientProt::IGNORELIST_ADD.id, ClientProt377::IGNORELIST_ADD),
    (ClientProt::IGNORELIST_DEL.id, ClientProt377::IGNORELIST_DEL),
    (ClientProt::CLIENT_CHEAT.id, ClientProt377::CLIENT_CHEAT),
];

fn map_r377(p274: ClientProt) -> ClientProt {
    R377_MAP
        .iter()
        .find(|&&(id, _)| id == p274.id)
        .map_or(ClientProt { id: -1, length: 0 }, |&(_, mapped)| mapped)
}

const R289_MAP: &[(i32, ClientProt)] = &[
    (ClientProt::NO_TIMEOUT.id, ClientProt289::NO_TIMEOUT),
    (ClientProt::IDLE_TIMER.id, ClientProt289::IDLE_TIMER),
    (
        ClientProt::EVENT_MOUSE_CLICK.id,
        ClientProt289::EVENT_MOUSE_CLICK,
    ),
    (
        ClientProt::EVENT_MOUSE_MOVE.id,
        ClientProt289::EVENT_MOUSE_MOVE,
    ),
    (
        ClientProt::EVENT_APPLET_FOCUS.id,
        ClientProt289::EVENT_APPLET_FOCUS,
    ),
    (
        ClientProt::EVENT_CAMERA_POSITION.id,
        ClientProt289::EVENT_CAMERA_POSITION,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC1.id,
        ClientProt289::ANTICHEAT_OPLOGIC1,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC2.id,
        ClientProt289::ANTICHEAT_OPLOGIC2,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC3.id,
        ClientProt289::ANTICHEAT_OPLOGIC3,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC4.id,
        ClientProt289::ANTICHEAT_OPLOGIC4,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC5.id,
        ClientProt289::ANTICHEAT_OPLOGIC5,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC6.id,
        ClientProt289::ANTICHEAT_OPLOGIC6,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC7.id,
        ClientProt289::ANTICHEAT_OPLOGIC7,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC8.id,
        ClientProt289::ANTICHEAT_OPLOGIC8,
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC9.id,
        ClientProt289::ANTICHEAT_OPLOGIC9,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC1.id,
        ClientProt289::ANTICHEAT_CYCLELOGIC1,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC2.id,
        ClientProt289::ANTICHEAT_CYCLELOGIC2,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC3.id,
        ClientProt289::ANTICHEAT_CYCLELOGIC3,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC4.id,
        ClientProt289::ANTICHEAT_CYCLELOGIC4,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC5.id,
        ClientProt289::ANTICHEAT_CYCLELOGIC5,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC6.id,
        ClientProt289::ANTICHEAT_CYCLELOGIC6,
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC7.id,
        ClientProt289::ANTICHEAT_CYCLELOGIC7,
    ),
    (ClientProt::OPOBJ1.id, ClientProt289::OPOBJ1),
    (ClientProt::OPOBJ2.id, ClientProt289::OPOBJ2),
    (ClientProt::OPOBJ3.id, ClientProt289::OPOBJ3),
    (ClientProt::OPOBJ4.id, ClientProt289::OPOBJ4),
    (ClientProt::OPOBJ5.id, ClientProt289::OPOBJ5),
    (ClientProt::OPOBJT.id, ClientProt289::OPOBJT),
    (ClientProt::OPOBJU.id, ClientProt289::OPOBJU),
    (ClientProt::OPNPC1.id, ClientProt289::OPNPC1),
    (ClientProt::OPNPC2.id, ClientProt289::OPNPC2),
    (ClientProt::OPNPC3.id, ClientProt289::OPNPC3),
    (ClientProt::OPNPC4.id, ClientProt289::OPNPC4),
    (ClientProt::OPNPC5.id, ClientProt289::OPNPC5),
    (ClientProt::OPNPCT.id, ClientProt289::OPNPCT),
    (ClientProt::OPNPCU.id, ClientProt289::OPNPCU),
    (ClientProt::OPLOC1.id, ClientProt289::OPLOC1),
    (ClientProt::OPLOC2.id, ClientProt289::OPLOC2),
    (ClientProt::OPLOC3.id, ClientProt289::OPLOC3),
    (ClientProt::OPLOC4.id, ClientProt289::OPLOC4),
    (ClientProt::OPLOC5.id, ClientProt289::OPLOC5),
    (ClientProt::OPLOCT.id, ClientProt289::OPLOCT),
    (ClientProt::OPLOCU.id, ClientProt289::OPLOCU),
    (ClientProt::OPPLAYER1.id, ClientProt289::OPPLAYER1),
    (ClientProt::OPPLAYER2.id, ClientProt289::OPPLAYER2),
    (ClientProt::OPPLAYER3.id, ClientProt289::OPPLAYER3),
    (ClientProt::OPPLAYER4.id, ClientProt289::OPPLAYER4),
    (ClientProt::OPPLAYER5.id, ClientProt289::OPPLAYER5),
    (ClientProt::OPPLAYERT.id, ClientProt289::OPPLAYERT),
    (ClientProt::OPPLAYERU.id, ClientProt289::OPPLAYERU),
    (ClientProt::OPHELD1.id, ClientProt289::OPHELD1),
    (ClientProt::OPHELD2.id, ClientProt289::OPHELD2),
    (ClientProt::OPHELD3.id, ClientProt289::OPHELD3),
    (ClientProt::OPHELD4.id, ClientProt289::OPHELD4),
    (ClientProt::OPHELD5.id, ClientProt289::OPHELD5),
    (ClientProt::OPHELDT.id, ClientProt289::OPHELDT),
    (ClientProt::OPHELDU.id, ClientProt289::OPHELDU),
    (ClientProt::INV_BUTTON1.id, ClientProt289::INV_BUTTON1),
    (ClientProt::INV_BUTTON2.id, ClientProt289::INV_BUTTON2),
    (ClientProt::INV_BUTTON3.id, ClientProt289::INV_BUTTON3),
    (ClientProt::INV_BUTTON4.id, ClientProt289::INV_BUTTON4),
    (ClientProt::INV_BUTTON5.id, ClientProt289::INV_BUTTON5),
    (ClientProt::IF_BUTTON.id, ClientProt289::IF_BUTTON),
    (
        ClientProt::RESUME_PAUSEBUTTON.id,
        ClientProt289::RESUME_PAUSEBUTTON,
    ),
    (ClientProt::CLOSE_MODAL.id, ClientProt289::CLOSE_MODAL),
    (
        ClientProt::RESUME_P_COUNTDIALOG.id,
        ClientProt289::RESUME_P_COUNTDIALOG,
    ),
    (ClientProt::TUT_CLICKSIDE.id, ClientProt289::TUT_CLICKSIDE),
    (
        ClientProt::MAP_BUILD_COMPLETE.id,
        ClientProt289::MAP_BUILD_COMPLETE,
    ),
    (ClientProt::MOVE_OPCLICK.id, ClientProt289::MOVE_OPCLICK),
    (ClientProt::REPORT_ABUSE.id, ClientProt289::SEND_SNAPSHOT),
    (
        ClientProt::MOVE_MINIMAPCLICK.id,
        ClientProt289::MOVE_MINIMAPCLICK,
    ),
    (ClientProt::INV_BUTTOND.id, ClientProt289::INV_BUTTOND),
    (ClientProt::IGNORELIST_DEL.id, ClientProt289::IGNORELIST_DEL),
    (ClientProt::IGNORELIST_ADD.id, ClientProt289::IGNORELIST_ADD),
    (ClientProt::IDK_SAVEDESIGN.id, ClientProt289::IDK_SAVEDESIGN),
    (ClientProt::CHAT_SETMODE.id, ClientProt289::CHAT_SETMODE),
    (
        ClientProt::MESSAGE_PRIVATE.id,
        ClientProt289::MESSAGE_PRIVATE,
    ),
    (ClientProt::FRIENDLIST_DEL.id, ClientProt289::FRIENDLIST_DEL),
    (ClientProt::FRIENDLIST_ADD.id, ClientProt289::FRIENDLIST_ADD),
    (ClientProt::CLIENT_CHEAT.id, ClientProt289::CLIENT_CHEAT),
    (ClientProt::MESSAGE_PUBLIC.id, ClientProt289::MESSAGE_PUBLIC),
    (ClientProt::MOVE_GAMECLICK.id, ClientProt289::MOVE_GAMECLICK),
];

fn map_r289(p274: ClientProt) -> ClientProt {
    R289_MAP
        .iter()
        .find(|&&(id, _)| id == p274.id)
        .map(|&(_, mapped)| mapped)
        .unwrap_or_else(|| {
            panic!(
                "R289 outbound fail-closed: unmapped 274 ClientProt id {}",
                p274.id
            )
        })
}

const WORD_PACK_TABLE: [char; 61] = [
    ' ', 'e', 't', 'a', 'o', 'i', 'h', 'n', 's', 'r', 'd', 'l', 'u', 'm', 'w', 'c', 'y', 'f', 'g',
    'p', 'b', 'v', 'k', 'x', 'j', 'q', 'z', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', ' ',
    '!', '?', '.', ',', ':', ';', '(', ')', '-', '&', '*', '\\', '\'', '@', '#', '+', '=', '£',
    '$', '%', '"', '[', ']',
];

/// Pack a chat string into the RS2 nibble stream, appending to `out`.
pub(super) fn pack_word_bytes(out: &mut Vec<u8>, text: &str) {
    let lower: String = text.chars().take(80).collect::<String>().to_lowercase();
    let mut carry: i32 = -1;
    for ch in lower.chars() {
        let mut current: i32 = 0;
        for (idx, table_ch) in WORD_PACK_TABLE.iter().enumerate() {
            if ch == *table_ch {
                current = idx as i32;
                break;
            }
        }
        if current > 12 {
            current += 195;
        }
        if carry == -1 {
            if current < 13 {
                carry = current;
            } else {
                out.push(current as u8);
            }
        } else if current < 13 {
            out.push(((carry << 4) + current) as u8);
            carry = -1;
        } else {
            out.push(((carry << 4) + (current >> 4)) as u8);
            carry = current & 0xf;
        }
    }
    if carry != -1 {
        out.push((carry << 4) as u8);
    }
}
