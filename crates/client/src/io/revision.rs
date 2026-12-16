//! Explicit client/session protocol revision selection.
//!
//! Default construction stays on revision 274 with the existing public
//! `ServerProt` / `ClientProt` / `SERVER_PROT_SIZES` tables unchanged.
//! Revision 289 is additive: source-derived inbound sizes and named
//! opcodes live beside the 274 tables and are selected only when a
//! session opts in.

use super::server_prot::SERVER_PROT_SIZES;

/// Protocol revision bound at client/session construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum ClientRevision {
    /// Existing 274 bothost/client-play path (default).
    #[default]
    R274,
    /// Source-grounded 289 offline/live profile (explicit opt-in).
    R289,
    /// Fairy Ring revision 377 (explicit standalone opt-in).
    R377,
}

impl ClientRevision {
    pub const fn as_i32(self) -> i32 {
        match self {
            ClientRevision::R274 => 274,
            ClientRevision::R289 => 289,
            ClientRevision::R377 => 377,
        }
    }

    /// Inbound frame-size table for this revision (`ptype` is a byte index).
    pub fn server_prot_sizes(self) -> &'static [i32; 256] {
        match self {
            ClientRevision::R274 => &SERVER_PROT_SIZES,
            ClientRevision::R289 => &SERVER_PROT_SIZES_289,
            ClientRevision::R377 => &SERVER_PROT_SIZES_377,
        }
    }

    pub fn is_274(self) -> bool {
        matches!(self, ClientRevision::R274)
    }

    pub fn is_289(self) -> bool {
        matches!(self, ClientRevision::R289)
    }

    pub fn is_377(self) -> bool {
        matches!(self, ClientRevision::R377)
    }
}

/// Named 289 inbound opcodes source-verified for stage-1/2 dispatch.
/// Other 289 IDs are framed via [`SERVER_PROT_SIZES_289`] but fail-closed
/// until a later stage traces their fields.
pub struct ServerProt289;

impl ServerProt289 {
    // Stage 1
    pub const UPDATE_INV_STOP_TRANSMIT: i32 = 28;
    pub const UPDATE_INV_FULL: i32 = 107;
    pub const UPDATE_INV_PARTIAL: i32 = 76;
    // Startup chat modes (primary client.java:2612-2619).
    pub const CHAT_FILTER_SETTINGS: i32 = 13;
    pub const IF_CLOSE: i32 = 23;
    pub const UPDATE_IGNORELIST: i32 = 47;
    pub const FRIENDLIST_LOADED: i32 = 235;
    pub const UPDATE_PID: i32 = 120;
    pub const MESSAGE_GAME: i32 = 196;
    pub const CAM_RESET: i32 = 133;
    pub const MINIMAP_TOGGLE: i32 = 136;
    pub const SET_PLAYER_OP: i32 = 21;
    pub const UPDATE_FRIENDLIST: i32 = 168;
    pub const MESSAGE_PRIVATE: i32 = 243;
    pub const IF_SETTAB: i32 = 63;
    pub const UPDATE_STAT: i32 = 154;
    pub const UPDATE_RUNENERGY: i32 = 195;
    pub const UPDATE_RUNWEIGHT: i32 = 46;
    pub const LAST_LOGIN_INFO: i32 = 253;
    pub const UPDATE_ZONE_PARTIAL_FOLLOWS: i32 = 155;
    pub const UPDATE_ZONE_FULL_FOLLOWS: i32 = 144;
    pub const UPDATE_ZONE_PARTIAL_ENCLOSED: i32 = 112;
    // ServerGameZoneProt.ts inner IDs used by UPDATE_ZONE_PARTIAL_ENCLOSED.
    pub const ZONE_LOC_MERGE: i32 = 83;
    pub const ZONE_LOC_ANIM: i32 = 106;
    pub const ZONE_OBJ_DEL: i32 = 71;
    pub const ZONE_OBJ_REVEAL: i32 = 176;
    pub const ZONE_LOC_ADD_CHANGE: i32 = 90;
    pub const ZONE_MAP_PROJANIM: i32 = 87;
    pub const ZONE_LOC_DEL: i32 = 194;
    pub const ZONE_OBJ_COUNT: i32 = 117;
    pub const ZONE_MAP_ANIM: i32 = 233;
    pub const ZONE_OBJ_ADD: i32 = 60;
    // Stage 2 — login/actors/world/widgets/reset (client.java dispatch)
    pub const LOGOUT: i32 = 121;
    pub const PLAYER_INFO: i32 = 188;
    pub const NPC_INFO: i32 = 65;
    pub const REBUILD_NORMAL: i32 = 219;
    pub const RESET_ANIMS: i32 = 201;
    pub const IF_SETTEXT: i32 = 59;
    pub const TUT_OPEN: i32 = 12;
    pub const IF_SETOBJECT: i32 = 18;
    pub const IF_SETPLAYERHEAD: i32 = 30;
    pub const P_COUNTDIALOG: i32 = 35;
    pub const IF_SETPOSITION: i32 = 79;
    pub const IF_OPENCHAT: i32 = 81;
    pub const IF_OPENMAIN: i32 = 119;
    pub const IF_SETHIDE: i32 = 138;
    pub const TUT_FLASH: i32 = 181;
    pub const IF_SETSCROLLPOS: i32 = 184;
    pub const IF_SETTAB_ACTIVE: i32 = 189;
    pub const IF_SETMODEL: i32 = 222;
    pub const IF_SETNPCHEAD: i32 = 244;
    pub const IF_SETANIM: i32 = 211;
    pub const IF_SETCOLOUR: i32 = 160;
    pub const IF_OPENMAIN_SIDE: i32 = 55;
    pub const IF_OPENSIDE: i32 = 252;
    pub const IF_OPENOVERLAY: i32 = 127;
    pub const VARP_SMALL: i32 = 75;
    pub const VARP_LARGE: i32 = 97;
    pub const VARP_SYNC: i32 = 172;
}

// 289 `Class17.anIntArray209` lengths, generated from
// `docs/revision-289/protocol-289.json` (primary pin 0c00ef24).
include!("server_prot_sizes_289.inc.rs");

// 377 `Protocol.SERVERPROT_LENGTH` lengths, generated from
// `docs/revision-377/protocol-377.json` (primary pin 327880f6).
include!("server_prot_sizes_377.inc.rs");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_289_named_rows() {
        assert_eq!(SERVER_PROT_SIZES_289.len(), 256);
        // Stage 1
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::UPDATE_INV_FULL as usize],
            -2
        );
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::UPDATE_INV_PARTIAL as usize],
            -2
        );
        assert_eq!(SERVER_PROT_SIZES_289[47], -2);
        // Stage 2 named opcodes (protocol-289.json / Class17 lengths)
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::PLAYER_INFO as usize],
            -2
        );
        assert_eq!(SERVER_PROT_SIZES_289[ServerProt289::NPC_INFO as usize], -2);
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::REBUILD_NORMAL as usize],
            4
        );
        assert_eq!(SERVER_PROT_SIZES_289[ServerProt289::LOGOUT as usize], 0);
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::RESET_ANIMS as usize],
            0
        );
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::IF_SETTEXT as usize],
            -2
        );
        assert_eq!(SERVER_PROT_SIZES_289[ServerProt289::IF_SETANIM as usize], 4);
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::IF_SETCOLOUR as usize],
            4
        );
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::IF_OPENMAIN_SIDE as usize],
            4
        );
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::IF_OPENSIDE as usize],
            2
        );
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::IF_OPENOVERLAY as usize],
            2
        );
        assert_eq!(SERVER_PROT_SIZES_289[ServerProt289::VARP_SMALL as usize], 3);
        assert_eq!(SERVER_PROT_SIZES_289[ServerProt289::VARP_LARGE as usize], 6);
        assert_eq!(SERVER_PROT_SIZES_289[ServerProt289::VARP_SYNC as usize], 0);
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::CHAT_FILTER_SETTINGS as usize],
            3
        );
        assert_eq!(SERVER_PROT_SIZES_289[ServerProt289::IF_CLOSE as usize], 0);
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::UPDATE_IGNORELIST as usize],
            -2
        );
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::FRIENDLIST_LOADED as usize],
            1
        );
        assert_eq!(SERVER_PROT_SIZES_289[ServerProt289::UPDATE_PID as usize], 3);
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::MESSAGE_GAME as usize],
            -1
        );
        assert_eq!(SERVER_PROT_SIZES_289[ServerProt289::CAM_RESET as usize], 0);
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::MINIMAP_TOGGLE as usize],
            1
        );
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::SET_PLAYER_OP as usize],
            -1
        );
        assert_eq!(SERVER_PROT_SIZES_289[ServerProt289::IF_SETTAB as usize], 3);
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::UPDATE_STAT as usize],
            6
        );
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::UPDATE_RUNENERGY as usize],
            1
        );
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::UPDATE_RUNWEIGHT as usize],
            2
        );
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::LAST_LOGIN_INFO as usize],
            10
        );
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::UPDATE_ZONE_PARTIAL_FOLLOWS as usize],
            2
        );
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::UPDATE_ZONE_FULL_FOLLOWS as usize],
            2
        );
        assert_eq!(
            SERVER_PROT_SIZES_289[ServerProt289::UPDATE_ZONE_PARTIAL_ENCLOSED as usize],
            -2
        );
    }

    #[test]
    fn sizes_289_match_protocol_json_all_rows() {
        let protocol: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/revision_289/protocol-289.json"
        ))
        .unwrap();
        let inbound = protocol["inbound"].as_array().unwrap();
        assert_eq!(inbound.len(), SERVER_PROT_SIZES_289.len());

        let mut expected = [None; 256];
        for row in inbound {
            let id = usize::try_from(row["id"].as_u64().unwrap()).unwrap();
            assert!(id < expected.len(), "opcode id {id} is out of range");
            let length = i32::try_from(row["length"].as_i64().unwrap()).unwrap();
            assert!(
                expected[id].replace(length).is_none(),
                "duplicate protocol row for opcode {id}"
            );
        }
        let expected = expected.map(|length| length.expect("missing protocol row"));
        assert_eq!(SERVER_PROT_SIZES_289, expected);
    }

    #[test]
    fn default_revision_is_274_and_keeps_public_table() {
        assert_eq!(ClientRevision::default(), ClientRevision::R274);
        assert_eq!(
            ClientRevision::R274.server_prot_sizes() as &[i32],
            &SERVER_PROT_SIZES as &[i32]
        );
        assert_ne!(
            ClientRevision::R289.server_prot_sizes() as &[i32],
            &SERVER_PROT_SIZES as &[i32]
        );
        // 274 public logout size remains on the default profile.
        assert_eq!(ClientRevision::R274.server_prot_sizes()[88], 0);
        assert_eq!(ClientRevision::R289.server_prot_sizes()[121], 0);
    }
}
