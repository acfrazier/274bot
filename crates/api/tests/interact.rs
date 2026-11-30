// Task 9: interact/settle kernel methods map to `doAction`/`tryMove`/`out`
// through a `Driver`, and the legal send table covers every `ClientProt`.
// The `Recorder` stub stands in for the real `Client` driver; two tests
// exercise the real `Client` driver end-to-end (same `/tmp` cache trick as
// `client/tests/gens.rs` — no network).

use api::interact::{
    answer_count, cheat, cheat_allowed, close_modal, create_interactions, interact, login,
    mainland_hop, offers_operation, op_loc, operation_of, press, seed_at, set_run, still_present,
    tele_args, walk, ActionSpec, Driver, Interactions, OpTarget, PackNameError, PackRow,
    PacketCheckpoint, SendReason, SendResult, ShopNameError, ShopRow, WireCommand, MAX_OPERATIONS,
    OFF_ISLAND_TELE, RUN_ORB_IFACE, RUN_ORB_OFF, SCENE_READY,
};
use api::obj_names::ItemDefView;
use api::prot::{
    legal_sends_for, packet_metadata, AbuseReason, Base37Name, CycleLogic1, CycleLogic2, LegalSend,
    MinimapTrailer, MouseMoveRecord, PacketCategory, PacketError, PacketMetadata, Send, LEGAL_SEND,
};
use api::snapshot::{
    GameSnapshot, ItemActionFamily, ItemContainer, ItemView, LocLayer, NpcView, WorldTile,
};
use client::client::{
    Client, ClientConfig, ClientNpc, ClientPlayer, ClientRevision, MiniMenuAction,
};
use client::config::if_type::{ButtonType, ComponentType, IfType, IfTypeMut};
use client::config::{LocType, NpcType, ObjType};
use client::dash3d::ClientObj;
use client::datastruct::LinkList;
use client::io::{ClientProt, ClientProt377, Isaac, Packet, ServerProt};
use std::sync::Arc;

fn cfg() -> ClientConfig {
    ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: "/tmp".into(),
        members: true,
        lowmem: false,
    }
}

/// Every associated const on `ClientProt`, mirrored here so a missed or
/// extra `LEGAL_SEND` row fails the coverage test.
const ALL_CLIENT_PROTS: &[ClientProt] = &[
    ClientProt::NO_TIMEOUT,
    ClientProt::IDLE_TIMER,
    ClientProt::EVENT_MOUSE_CLICK,
    ClientProt::EVENT_MOUSE_MOVE,
    ClientProt::EVENT_APPLET_FOCUS,
    ClientProt::EVENT_CAMERA_POSITION,
    ClientProt::ANTICHEAT_OPLOGIC1,
    ClientProt::ANTICHEAT_OPLOGIC2,
    ClientProt::ANTICHEAT_OPLOGIC3,
    ClientProt::ANTICHEAT_OPLOGIC4,
    ClientProt::ANTICHEAT_OPLOGIC5,
    ClientProt::ANTICHEAT_OPLOGIC6,
    ClientProt::ANTICHEAT_OPLOGIC7,
    ClientProt::ANTICHEAT_OPLOGIC8,
    ClientProt::ANTICHEAT_OPLOGIC9,
    ClientProt::ANTICHEAT_CYCLELOGIC1,
    ClientProt::ANTICHEAT_CYCLELOGIC2,
    ClientProt::ANTICHEAT_CYCLELOGIC3,
    ClientProt::ANTICHEAT_CYCLELOGIC4,
    ClientProt::ANTICHEAT_CYCLELOGIC5,
    ClientProt::ANTICHEAT_CYCLELOGIC6,
    ClientProt::ANTICHEAT_CYCLELOGIC7,
    ClientProt::OPOBJ1,
    ClientProt::OPOBJ2,
    ClientProt::OPOBJ3,
    ClientProt::OPOBJ4,
    ClientProt::OPOBJ5,
    ClientProt::OPOBJT,
    ClientProt::OPOBJU,
    ClientProt::OPNPC1,
    ClientProt::OPNPC2,
    ClientProt::OPNPC3,
    ClientProt::OPNPC4,
    ClientProt::OPNPC5,
    ClientProt::OPNPCT,
    ClientProt::OPNPCU,
    ClientProt::OPLOC1,
    ClientProt::OPLOC2,
    ClientProt::OPLOC3,
    ClientProt::OPLOC4,
    ClientProt::OPLOC5,
    ClientProt::OPLOCT,
    ClientProt::OPLOCU,
    ClientProt::OPPLAYER1,
    ClientProt::OPPLAYER2,
    ClientProt::OPPLAYER3,
    ClientProt::OPPLAYER4,
    ClientProt::OPPLAYER5,
    ClientProt::OPPLAYERT,
    ClientProt::OPPLAYERU,
    ClientProt::OPHELD1,
    ClientProt::OPHELD2,
    ClientProt::OPHELD3,
    ClientProt::OPHELD4,
    ClientProt::OPHELD5,
    ClientProt::OPHELDT,
    ClientProt::OPHELDU,
    ClientProt::INV_BUTTON1,
    ClientProt::INV_BUTTON2,
    ClientProt::INV_BUTTON3,
    ClientProt::INV_BUTTON4,
    ClientProt::INV_BUTTON5,
    ClientProt::IF_BUTTON,
    ClientProt::RESUME_PAUSEBUTTON,
    ClientProt::CLOSE_MODAL,
    ClientProt::RESUME_P_COUNTDIALOG,
    ClientProt::TUT_CLICKSIDE,
    ClientProt::MAP_BUILD_COMPLETE,
    ClientProt::MOVE_OPCLICK,
    ClientProt::REPORT_ABUSE,
    ClientProt::MOVE_MINIMAPCLICK,
    ClientProt::INV_BUTTOND,
    ClientProt::IGNORELIST_DEL,
    ClientProt::IGNORELIST_ADD,
    ClientProt::IDK_SAVEDESIGN,
    ClientProt::CHAT_SETMODE,
    ClientProt::MESSAGE_PRIVATE,
    ClientProt::FRIENDLIST_DEL,
    ClientProt::FRIENDLIST_ADD,
    ClientProt::CLIENT_CHEAT,
    ClientProt::MESSAGE_PUBLIC,
    ClientProt::MOVE_GAMECLICK,
];

/// Named revision-289 rows copied from the pinned primary-source fixture
/// (`client/tests/fixtures/revision_289/outbound_lengths.rs`).
const ALL_CLIENT_PROTS_289: &[(ClientProt, LegalSend)] = &[
    (ClientProt::NO_TIMEOUT, LegalSend { id: 181, length: 0 }),
    (ClientProt::IDLE_TIMER, LegalSend { id: 145, length: 0 }),
    (
        ClientProt::EVENT_MOUSE_CLICK,
        LegalSend { id: 224, length: 4 },
    ),
    (
        ClientProt::EVENT_MOUSE_MOVE,
        LegalSend {
            id: 229,
            length: -1,
        },
    ),
    (
        ClientProt::EVENT_APPLET_FOCUS,
        LegalSend { id: 149, length: 1 },
    ),
    (
        ClientProt::EVENT_CAMERA_POSITION,
        LegalSend { id: 193, length: 4 },
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC1,
        LegalSend { id: 195, length: 4 },
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC2,
        LegalSend { id: 81, length: 2 },
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC3,
        LegalSend { id: 122, length: 4 },
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC4,
        LegalSend { id: 49, length: 1 },
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC5,
        LegalSend { id: 46, length: 1 },
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC6,
        LegalSend { id: 73, length: 2 },
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC7,
        LegalSend { id: 133, length: 4 },
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC8,
        LegalSend { id: 168, length: 1 },
    ),
    (
        ClientProt::ANTICHEAT_OPLOGIC9,
        LegalSend { id: 88, length: 3 },
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC1,
        LegalSend {
            id: 130,
            length: -1,
        },
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC2,
        LegalSend {
            id: 154,
            length: -1,
        },
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC3,
        LegalSend { id: 125, length: 1 },
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC4,
        LegalSend { id: 137, length: 1 },
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC5,
        LegalSend { id: 85, length: 0 },
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC6,
        LegalSend { id: 255, length: 1 },
    ),
    (
        ClientProt::ANTICHEAT_CYCLELOGIC7,
        LegalSend { id: 232, length: 0 },
    ),
    (ClientProt::OPOBJ1, LegalSend { id: 97, length: 6 }),
    (ClientProt::OPOBJ2, LegalSend { id: 4, length: 6 }),
    (ClientProt::OPOBJ3, LegalSend { id: 110, length: 6 }),
    (ClientProt::OPOBJ4, LegalSend { id: 147, length: 6 }),
    (ClientProt::OPOBJ5, LegalSend { id: 22, length: 6 }),
    (ClientProt::OPOBJT, LegalSend { id: 241, length: 8 }),
    (ClientProt::OPOBJU, LegalSend { id: 55, length: 12 }),
    (ClientProt::OPNPC1, LegalSend { id: 252, length: 2 }),
    (ClientProt::OPNPC2, LegalSend { id: 21, length: 2 }),
    (ClientProt::OPNPC3, LegalSend { id: 178, length: 2 }),
    (ClientProt::OPNPC4, LegalSend { id: 30, length: 2 }),
    (ClientProt::OPNPC5, LegalSend { id: 247, length: 2 }),
    (ClientProt::OPNPCT, LegalSend { id: 108, length: 4 }),
    (ClientProt::OPNPCU, LegalSend { id: 160, length: 8 }),
    (ClientProt::OPLOC1, LegalSend { id: 10, length: 6 }),
    (ClientProt::OPLOC2, LegalSend { id: 45, length: 6 }),
    (ClientProt::OPLOC3, LegalSend { id: 196, length: 6 }),
    (ClientProt::OPLOC4, LegalSend { id: 53, length: 6 }),
    (ClientProt::OPLOC5, LegalSend { id: 126, length: 6 }),
    (ClientProt::OPLOCT, LegalSend { id: 218, length: 8 }),
    (
        ClientProt::OPLOCU,
        LegalSend {
            id: 184,
            length: 12,
        },
    ),
    (ClientProt::OPPLAYER1, LegalSend { id: 220, length: 2 }),
    (ClientProt::OPPLAYER2, LegalSend { id: 51, length: 2 }),
    (ClientProt::OPPLAYER3, LegalSend { id: 13, length: 2 }),
    (ClientProt::OPPLAYER4, LegalSend { id: 189, length: 2 }),
    (ClientProt::OPPLAYER5, LegalSend { id: 69, length: 2 }),
    (ClientProt::OPPLAYERT, LegalSend { id: 138, length: 4 }),
    (ClientProt::OPPLAYERU, LegalSend { id: 16, length: 8 }),
    (ClientProt::OPHELD1, LegalSend { id: 76, length: 6 }),
    (ClientProt::OPHELD2, LegalSend { id: 177, length: 6 }),
    (ClientProt::OPHELD3, LegalSend { id: 40, length: 6 }),
    (ClientProt::OPHELD4, LegalSend { id: 191, length: 6 }),
    (ClientProt::OPHELD5, LegalSend { id: 79, length: 6 }),
    (ClientProt::OPHELDT, LegalSend { id: 112, length: 8 }),
    (
        ClientProt::OPHELDU,
        LegalSend {
            id: 200,
            length: 12,
        },
    ),
    (ClientProt::INV_BUTTON1, LegalSend { id: 44, length: 6 }),
    (ClientProt::INV_BUTTON2, LegalSend { id: 111, length: 6 }),
    (ClientProt::INV_BUTTON3, LegalSend { id: 124, length: 6 }),
    (ClientProt::INV_BUTTON4, LegalSend { id: 248, length: 6 }),
    (ClientProt::INV_BUTTON5, LegalSend { id: 227, length: 6 }),
    (ClientProt::IF_BUTTON, LegalSend { id: 86, length: 2 }),
    (
        ClientProt::RESUME_PAUSEBUTTON,
        LegalSend { id: 166, length: 2 },
    ),
    (ClientProt::CLOSE_MODAL, LegalSend { id: 93, length: 0 }),
    (
        ClientProt::RESUME_P_COUNTDIALOG,
        LegalSend { id: 180, length: 4 },
    ),
    (ClientProt::TUT_CLICKSIDE, LegalSend { id: 146, length: 1 }),
    (
        ClientProt::MAP_BUILD_COMPLETE,
        LegalSend { id: 214, length: 0 },
    ),
    (ClientProt::MOVE_OPCLICK, LegalSend { id: 67, length: -1 }),
    (ClientProt::REPORT_ABUSE, LegalSend { id: 94, length: 10 }),
    (
        ClientProt::MOVE_MINIMAPCLICK,
        LegalSend {
            id: 236,
            length: -1,
        },
    ),
    (ClientProt::INV_BUTTOND, LegalSend { id: 253, length: 7 }),
    (ClientProt::IGNORELIST_DEL, LegalSend { id: 251, length: 8 }),
    (ClientProt::IGNORELIST_ADD, LegalSend { id: 192, length: 8 }),
    (ClientProt::IDK_SAVEDESIGN, LegalSend { id: 27, length: 13 }),
    (ClientProt::CHAT_SETMODE, LegalSend { id: 161, length: 3 }),
    (
        ClientProt::MESSAGE_PRIVATE,
        LegalSend {
            id: 107,
            length: -1,
        },
    ),
    (ClientProt::FRIENDLIST_DEL, LegalSend { id: 203, length: 8 }),
    (ClientProt::FRIENDLIST_ADD, LegalSend { id: 235, length: 8 }),
    (ClientProt::CLIENT_CHEAT, LegalSend { id: 34, length: -1 }),
    (
        ClientProt::MESSAGE_PUBLIC,
        LegalSend {
            id: 156,
            length: -1,
        },
    ),
    (
        ClientProt::MOVE_GAMECLICK,
        LegalSend {
            id: 234,
            length: -1,
        },
    ),
];

/// The outbound writes a driver receives, as recorded by the stub.
#[derive(Debug, Clone, PartialEq, Eq)]
enum OutByte {
    Enc(i32),
    P1(i32),
    P2(i32),
    P4(i32),
    Jstr(String),
}

impl api::prot::Out for OutSink {
    fn p1_enc(&mut self, opcode: i32) {
        self.0.push(OutByte::Enc(opcode));
    }
    fn p1(&mut self, value: i32) {
        self.0.push(OutByte::P1(value));
    }
    fn p2(&mut self, value: i32) {
        self.0.push(OutByte::P2(value));
    }
    fn p4(&mut self, value: i32) {
        self.0.push(OutByte::P4(value));
    }
    fn pjstr(&mut self, s: &str) {
        self.0.push(OutByte::Jstr(s.to_string()));
    }
}

/// Outbound writes recorded by the stub driver.
#[derive(Default)]
struct OutSink(Vec<OutByte>);

/// Recording driver: captures every kernel call instead of sending.
#[derive(Default)]
struct Recorder {
    revision: ClientRevision,
    cheat_admission: Option<client::CheatAdmission>,
    cheats: Vec<String>,
    menus: Vec<(i32, i32, i32, i32, i32)>,
    actions: Vec<i32>,
    native_rows: Vec<(i32, i32)>,
    native_refusal: Option<SendReason>,
    moves: Vec<WalkMove>,
    out: OutSink,
    logins: usize,
    route: Option<(i32, i32)>,
    base: (i32, i32),
    /// Packed scene typecode at the loc tile; `None` falls back to loc id.
    scene_typecode: Option<i32>,
    /// Tabs handed to `click_side_tab`.
    side_tabs: Vec<i32>,
}

/// One `try_move` call: `(src_x, src_z, dx, dz, forceapproach, ...)`.
type WalkMove = (i32, i32, i32, i32, bool, i32, i32, i32, i32, i32, i32);

impl Driver for Recorder {
    fn revision(&self) -> ClientRevision {
        self.revision
    }

    fn cheat_admission(&self) -> client::CheatAdmission {
        self.cheat_admission
            .unwrap_or(client::CheatAdmission::Granted)
    }

    fn send_cheat(&mut self, cmd: &str) -> client::CheatSend {
        match self.cheat_admission() {
            client::CheatAdmission::Granted => {
                self.cheats.push(cmd.into());
                client::CheatSend::Sent
            }
            client::CheatAdmission::Denied => {
                client::CheatSend::Refused(client::CheatRefusal::NotAuthorized)
            }
            client::CheatAdmission::Remote(transport) => {
                client::CheatSend::Refused(client::CheatRefusal::RemoteProfile { transport })
            }
        }
    }

    fn set_menu(&mut self, slot: i32, action: i32, a: i32, b: i32, c: i32) {
        self.menus.push((slot, action, a, b, c));
    }

    fn do_action(&mut self, slot: i32) -> bool {
        self.actions.push(slot);
        true
    }
    fn dispatch_native_menu(
        &mut self,
        _snapshot: &GameSnapshot,
        target: api::interact::NativeMenuTarget<'_>,
    ) -> Result<(), SendReason> {
        let row = match target {
            api::interact::NativeMenuTarget::NpcTalk(npc) => {
                (MiniMenuAction::OP_NPC1, npc.index as i32)
            }
            api::interact::NativeMenuTarget::Component { widget, action } => {
                (action, widget.component_id)
            }
        };
        self.native_rows.push(row);
        self.native_refusal.map_or(Ok(()), Err)
    }

    fn try_move(
        &mut self,
        src_x: i32,
        src_z: i32,
        dx: i32,
        dz: i32,
        try_nearest: bool,
        loc_width: i32,
        loc_length: i32,
        loc_angle: i32,
        loc_shape: i32,
        forceapproach: i32,
        r#type: i32,
    ) -> bool {
        self.moves.push((
            src_x,
            src_z,
            dx,
            dz,
            try_nearest,
            loc_width,
            loc_length,
            loc_angle,
            loc_shape,
            forceapproach,
            r#type,
        ));
        true
    }

    fn local_route(&self) -> Option<(i32, i32)> {
        self.route
    }

    fn build_base(&self) -> (i32, i32) {
        self.base
    }

    fn loc_typecode(&self, _scene_x: i32, _scene_z: i32) -> Option<i32> {
        self.scene_typecode
    }

    fn send_packet(&mut self, packet: &api::prot::Send) -> Result<(), api::prot::PacketError> {
        packet.write_for_revision(self.revision(), &mut self.out)
    }
    fn login(&mut self, _username: &str, _password: &str, _reconnect: bool) -> bool {
        self.logins += 1;
        true
    }

    fn click_side_tab(&mut self, tab: i32) -> bool {
        self.side_tabs.push(tab);
        true
    }
}

/// `set_run` presses the run orb through the doAction path: menu slot 0 is
/// an IF_BUTTON on `RUN_ORB_IFACE`, and the driver accepts the dispatch.
#[test]
fn set_run_presses_run_orb_via_if_button_do_action() {
    let mut r = Recorder::default();
    assert!(set_run(&mut r, true));
    assert_eq!(r.actions, vec![0]);
    assert_eq!(
        r.menus,
        vec![(0, MiniMenuAction::IF_BUTTON, 0, 0, RUN_ORB_IFACE)]
    );
}

/// `set_run(false)` presses the run-off orb (152), not the on orb.
#[test]
fn set_run_false_presses_run_off_orb() {
    let mut r = Recorder::default();
    assert!(set_run(&mut r, false));
    assert_eq!(
        r.menus,
        vec![(0, MiniMenuAction::IF_BUTTON, 0, 0, RUN_ORB_OFF)]
    );
}

/// `press` dispatches an IF_BUTTON on the given child through slot 0.
#[test]
fn press_dispatches_if_button_on_child() {
    let mut r = Recorder::default();
    assert!(press(&mut r, 234));
    assert_eq!(r.actions, vec![0]);
    assert_eq!(r.menus, vec![(0, MiniMenuAction::IF_BUTTON, 0, 0, 234)]);
}

/// `walk` routes from the driver's local tile through `try_move` (type 0,
/// plain ground walk), not a raw packet inject.
#[test]
fn walk_calls_try_move_from_local_route() {
    let mut r = Recorder {
        route: Some((5, 7)),
        ..Recorder::default()
    };
    assert!(walk(&mut r, 30, 40));
    assert_eq!(r.moves, vec![(5, 7, 30, 40, false, 0, 0, 0, 0, 0, 0)]);
    assert!(r.out.0.is_empty());
}

/// `walk` without a local player route is not sent.
#[test]
fn walk_without_local_route_is_not_sent() {
    let mut r = Recorder::default();
    assert!(!walk(&mut r, 30, 40));
    assert!(r.moves.is_empty());
}

/// `walk` takes absolute world tiles: with a non-zero build base the
/// tryMove src/dest are translated into the client's scene space (the
/// route head is already scene-relative, so only the dest shifts).
#[test]
fn walk_translates_absolute_dest_into_scene_coords() {
    let mut r = Recorder {
        route: Some((52, 52)),
        base: (3200, 3200),
        ..Recorder::default()
    };
    assert!(walk(&mut r, 3230, 3222));
    assert_eq!(r.moves, vec![(52, 52, 30, 22, false, 0, 0, 0, 0, 0, 0)]);
}

/// `interact` dispatches the already-prepared menu slot.
#[test]
fn interact_dispatches_prepared_slot() {
    let mut r = Recorder::default();
    assert!(interact(&mut r, 2));
    assert_eq!(r.actions, vec![2]);
    assert!(r.menus.is_empty());
}

/// `op_loc` interacts with a loc via OP_LOC1: menu slot 0 carries
/// (OP_LOC1, loc_id, x, z) and the driver dispatches it.
#[test]
fn op_loc_sets_menu_oploc1_then_do_action() {
    let mut r = Recorder::default();
    assert!(op_loc(&mut r, 2816, 3438, 1530));
    assert_eq!(r.actions, vec![0]);
    assert_eq!(
        r.menus,
        vec![(0, MiniMenuAction::OP_LOC1, 1530, 2816, 3438)]
    );
}

/// `op_loc` takes absolute loc tiles: with a non-zero build base the menu
/// carries scene coordinates, matching `Client.interact_with_loc`.
#[test]
fn op_loc_translates_absolute_loc_into_scene_coords() {
    let mut r = Recorder {
        base: (3200, 3200),
        ..Recorder::default()
    };
    assert!(op_loc(&mut r, 3230, 3222, 1530));
    assert_eq!(r.actions, vec![0]);
    assert_eq!(r.menus, vec![(0, MiniMenuAction::OP_LOC1, 1530, 30, 22)]);
}

/// Live `interact_with_loc` matches `a` to `wall.typecode` via `type_code2`.
/// When the driver has a typecode at the scene tile, that packed value is
/// menu param `a` (loc id in bits 14..28), not the bare loc id.
#[test]
fn op_loc_uses_scene_typecode_as_menu_param_a() {
    let typecode = (1530i32 & 0x7fff) << 14;
    let mut r = Recorder {
        base: (2752, 3392),
        scene_typecode: Some(typecode),
        ..Recorder::default()
    };
    assert!(op_loc(&mut r, 2816, 3438, 1530));
    assert_eq!(
        r.menus,
        vec![(0, MiniMenuAction::OP_LOC1, typecode, 64, 46)]
    );
}

#[test]
fn cheat_delegates_to_the_driver_boundary() {
    let mut r = Recorder::default();
    assert_eq!(cheat(&mut r, "ping"), client::CheatSend::Sent);
    assert_eq!(r.cheats, vec!["ping"]);
}

#[test]
fn cheat_allowed_only_when_admission_is_granted() {
    assert!(cheat_allowed(client::CheatAdmission::Granted));
    assert!(!cheat_allowed(client::CheatAdmission::Denied));
    assert!(!cheat_allowed(client::CheatAdmission::Remote(
        client::Transport::Wss
    )));
}

#[test]
fn denied_cheat_reports_missing_authorization() {
    let mut r = Recorder {
        cheat_admission: Some(client::CheatAdmission::Denied),
        ..Recorder::default()
    };
    assert_eq!(
        cheat(&mut r, "ping"),
        client::CheatSend::Refused(client::CheatRefusal::NotAuthorized)
    );
    assert!(r.cheats.is_empty());
    assert!(r.out.0.is_empty());
}

#[test]
fn public_tls_cheat_refuses_without_bytes_on_both_revisions() {
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let mut r = Recorder {
            revision,
            cheat_admission: Some(client::CheatAdmission::Remote(client::Transport::Wss)),
            ..Recorder::default()
        };
        assert_eq!(
            cheat(&mut r, "ping"),
            client::CheatSend::Refused(client::CheatRefusal::RemoteProfile {
                transport: client::Transport::Wss,
            })
        );
        assert!(r.cheats.is_empty());
        assert!(r.out.0.is_empty());
        assert!(r.menus.is_empty());
        assert!(r.moves.is_empty());
    }
}

/// `mainland_hop` queues tele + setvar tutorial 1000 (no relog).
#[test]
fn mainland_hop_queues_tele_and_tutorial_setvar() {
    let mut r = Recorder::default();
    mainland_hop(&mut r);
    assert_eq!(
        r.cheats,
        vec![
            format!("tele {OFF_ISLAND_TELE}"),
            "setvar tutorial 1000".into()
        ]
    );
}

#[test]
fn tele_args_splits_world_tile_into_mapsquare() {
    assert_eq!(tele_args(0, 3220, 3218), "tele 0,50,50,20,18");
}

#[test]
fn seed_at_sends_tutorial_setvar_then_tele() {
    let mut r = Recorder::default();
    seed_at(&mut r, 0, 3220, 3218);
    assert_eq!(
        r.cheats,
        vec!["setvar tutorial 1000".to_string(), tele_args(0, 3220, 3218)]
    );
}

/// Real `Client` driver: cheat matches Java `::ping` CLIENT_CHEAT layout.
#[test]
fn client_driver_cheat_matches_java_client_cheat() {
    let mut c = Client::new(cfg());
    c.ingame = true;
    c.set_cheat_admission(client::CheatAdmission::Granted);
    assert_eq!(cheat(&mut c, "ping"), client::CheatSend::Sent);
    assert_eq!(c.out.data()[0] as i32, ClientProt::CLIENT_CHEAT.id & 0xff);
    assert_eq!(c.out.data()[1], 5);
    assert_eq!(&c.out.data()[2..7], b"ping\n");
}

// The expected bodies below are independent of the Send implementation.
// E/network/game/client/codec/EventMouseClickDecoder.ts:10-13,
// EventAppletFocusDecoder.ts:10-14, EventCameraPositionDecoder.ts:10-14,
// ChatSetModeDecoder.ts:9-15, IfButtonDecoder.ts:9-13,
// ResumePCountDialogDecoder.ts:9-13, TutClickSideDecoder.ts:9-13,
// ReportAbuseDecoder.ts:9-15, IdkSaveDesignDecoder.ts:9-26,
// FriendListAddDecoder.ts:9-13, FriendListDelDecoder.ts:9-13,
// IgnoreListAddDecoder.ts:9-13, IgnoreListDelDecoder.ts:9-13,
// MessagePrivateDecoder.ts:9-15, MessagePublicDecoder.ts:9-16,
// ClientCheatDecoder.ts:9-12, MoveClickDecoder.ts:14-28,
// OpObjDecoder.ts:14-19, OpObjTDecoder.ts:9-15, OpObjUDecoder.ts:9-17,
// OpNpcDecoder.ts:14-18, OpNpcTDecoder.ts:9-14, OpNpcUDecoder.ts:9-15,
// OpLocDecoder.ts:14-20, OpLocTDecoder.ts:9-15, OpLocUDecoder.ts:9-18,
// OpPlayerDecoder.ts:14-18, OpPlayerTDecoder.ts:9-14,
// OpPlayerUDecoder.ts:9-15, OpHeldDecoder.ts:14-20,
// OpHeldTDecoder.ts:9-16, OpHeldUDecoder.ts:9-18,
// InvButtonDecoder.ts:14-20, InvButtonDDecoder.ts:9-16.
// Fork client encoders: client/outbound_289.rs:44-80,87-116;
// client/render/draw.rs:1048-1076,3422-3442;
// client/client.rs:3936-3964,4145-4158,4221-4238,4378-4381,
// 4497-4517,4586-4593,4729-4748,5127-5163,6327-6329,7377-7379,
// 11032-11039,11896-11909,11987-11988,12095-12172,12967-12968;
// wordfilter/word_pack.rs:59-90.
// R289 opcode ids and fixed/variable lengths use the independent pinned-client
// fixture (`client/tests/fixtures/revision_289/outbound_lengths.rs:4-94`),
// not `map_client_prot` or the Send implementation under test.
fn assert_289_packet_golden(send: Send, prot: ClientProt, body: &[u8]) {
    assert_eq!(send.named_packet(), prot);
    assert_eq!(send.body(), body, "body golden for {prot:?}");
    let row = ALL_CLIENT_PROTS_289
        .iter()
        .find(|(named, _)| *named == prot)
        .map(|(_, row)| *row)
        .expect("R289 source fixture contains this named packet");

    let seed = [1, 2, 3, 4];
    let mut packet = Packet::new(vec![0; body.len() + 3]);
    packet.random = Some(Isaac::new(&seed));
    send.write_for_revision(ClientRevision::R289, &mut packet)
        .expect("typed packet is legal on R289");

    let mut cipher = Isaac::new(&seed);
    let mut expected = Vec::with_capacity(body.len() + 3);
    expected.push(row.id.wrapping_add(cipher.next_int()) as u8);
    if row.length == -1 {
        expected.push(body.len() as u8);
    } else {
        assert_eq!(
            row.length,
            body.len() as i32,
            "fixed body size for {prot:?}"
        );
    }
    expected.extend_from_slice(body);
    assert_eq!(
        &packet.data()[..packet.pos],
        expected,
        "complete R289 Packet bytes for {prot:?}"
    );
}

#[test]
fn revision_289_typed_packets_match_primary_wire_goldens() {
    let mut seen = Vec::with_capacity(ALL_CLIENT_PROTS_289.len());
    macro_rules! golden {
        ($prot:expr, $send:expr, $body:expr) => {{
            let prot = $prot;
            assert!(!seen.contains(&prot), "duplicate golden for {prot:?}");
            assert_289_packet_golden($send, prot, $body);
            seen.push(prot);
        }};
    }

    golden!(ClientProt::NO_TIMEOUT, Send::no_timeout(), &[]);
    golden!(ClientProt::IDLE_TIMER, Send::idle_timer(), &[]);
    golden!(
        ClientProt::EVENT_MOUSE_CLICK,
        Send::event_mouse_click(0x123, true, 300, 200).unwrap(),
        &[0x12, 0x3a, 0x56, 0xd4]
    );
    let mouse = [
        MouseMoveRecord::Delta {
            duplicates: 2,
            dx: -3,
            dy: 5,
        },
        MouseMoveRecord::Absolute {
            duplicates: 1,
            x: 10,
            y: 20,
        },
        MouseMoveRecord::Repeated {
            duplicates: 8,
            x: 764,
            y: 502,
        },
        MouseMoveRecord::Outside { duplicates: 7 },
        MouseMoveRecord::Outside { duplicates: 8 },
    ];
    golden!(
        ClientProt::EVENT_MOUSE_MOVE,
        Send::event_mouse_move(&mouse).unwrap(),
        &[
            0x27, 0x65, 0x88, 0x3b, 0xce, 0xc0, 0x45, 0xdf, 0x1a, 0xbf, 0xff, 0xff, 0xc0, 0x47,
            0xff, 0xff,
        ]
    );
    golden!(
        ClientProt::EVENT_APPLET_FOCUS,
        Send::event_applet_focus(true),
        &[1]
    );
    golden!(
        ClientProt::EVENT_CAMERA_POSITION,
        Send::event_camera_position(0x1234, 0xabcd).unwrap(),
        &[0x12, 0x34, 0xab, 0xcd]
    );
    golden!(
        ClientProt::ANTICHEAT_OPLOGIC1,
        Send::anticheat_oplogic1(-1),
        &[0xff, 0xff, 0xff, 0xff]
    );
    golden!(
        ClientProt::ANTICHEAT_OPLOGIC2,
        Send::anticheat_oplogic2(0xabcd).unwrap(),
        &[0xab, 0xcd]
    );
    golden!(
        ClientProt::ANTICHEAT_OPLOGIC3,
        Send::anticheat_oplogic3(i32::MIN),
        &[0x80, 0, 0, 0]
    );
    golden!(
        ClientProt::ANTICHEAT_OPLOGIC4,
        Send::anticheat_oplogic4(0xa5).unwrap(),
        &[0xa5]
    );
    golden!(
        ClientProt::ANTICHEAT_OPLOGIC5,
        Send::anticheat_oplogic5(0x5a).unwrap(),
        &[0x5a]
    );
    golden!(
        ClientProt::ANTICHEAT_OPLOGIC6,
        Send::anticheat_oplogic6(0x1234).unwrap(),
        &[0x12, 0x34]
    );
    golden!(
        ClientProt::ANTICHEAT_OPLOGIC7,
        Send::anticheat_oplogic7(i32::MAX),
        &[0x7f, 0xff, 0xff, 0xff]
    );
    golden!(
        ClientProt::ANTICHEAT_OPLOGIC8,
        Send::anticheat_oplogic8(0xe1).unwrap(),
        &[0xe1]
    );
    golden!(
        ClientProt::ANTICHEAT_OPLOGIC9,
        Send::anticheat_oplogic9(0x123456).unwrap(),
        &[0x12, 0x34, 0x56]
    );
    golden!(
        ClientProt::ANTICHEAT_CYCLELOGIC1,
        Send::anticheat_cyclelogic1(CycleLogic1 {
            prefix: true,
            marker139: true,
            marker94: true,
            marker65: true,
            random: 0xd7,
        })
        .unwrap(),
        &[
            0x2c, 0xeb, 0x29, 0x34, 0x8b, 0x5e, 0xc9, 0xed, 0x10, 0x3a, 0xbc, 0x41, 0xd7, 0x59,
            0xce,
        ]
    );
    golden!(
        ClientProt::ANTICHEAT_CYCLELOGIC2,
        Send::anticheat_cyclelogic2(CycleLogic2 {
            prefix: true,
            suffix: true,
            random_word_a: 0x1234,
            random_word_b: 0xabcd,
            random_tail: 0xee,
        })
        .unwrap(),
        &[
            0x41, 0x97, 0xfe, 0x12, 0x34, 0x3f, 0, 0xcd, 0x82, 0xab, 0xcd, 0xd8, 0x7c, 0x88, 0xd1,
            0xb6, 0x24, 0xee,
        ]
    );
    golden!(
        ClientProt::ANTICHEAT_CYCLELOGIC3,
        Send::anticheat_cyclelogic3(0xa3).unwrap(),
        &[0xa3]
    );
    golden!(
        ClientProt::ANTICHEAT_CYCLELOGIC4,
        Send::anticheat_cyclelogic4(0xb4).unwrap(),
        &[0xb4]
    );
    golden!(
        ClientProt::ANTICHEAT_CYCLELOGIC5,
        Send::anticheat_cyclelogic5(),
        &[]
    );
    golden!(
        ClientProt::ANTICHEAT_CYCLELOGIC6,
        Send::anticheat_cyclelogic6(0xc6).unwrap(),
        &[0xc6]
    );
    golden!(
        ClientProt::ANTICHEAT_CYCLELOGIC7,
        Send::anticheat_cyclelogic7(),
        &[]
    );
    golden!(
        ClientProt::OPOBJ1,
        Send::opobj1(0x1234, 0x5678, 0x9abc).unwrap(),
        &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]
    );
    golden!(
        ClientProt::OPOBJ2,
        Send::opobj2(0x1234, 0x5678, 0x9abc).unwrap(),
        &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]
    );
    golden!(
        ClientProt::OPOBJ3,
        Send::opobj3(0x1234, 0x5678, 0x9abc).unwrap(),
        &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]
    );
    golden!(
        ClientProt::OPOBJ4,
        Send::opobj4(0x1234, 0x5678, 0x9abc).unwrap(),
        &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]
    );
    golden!(
        ClientProt::OPOBJ5,
        Send::opobj5(0x1234, 0x5678, 0x9abc).unwrap(),
        &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]
    );
    golden!(
        ClientProt::OPOBJT,
        Send::opobjt(0x1234, 0x5678, 0x9abc, 0xdef0).unwrap(),
        &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0]
    );
    golden!(
        ClientProt::OPOBJU,
        Send::opobju(0x1234, 0x5678, 0x9abc, 0x1357, 0x2468, 0x369a).unwrap(),
        &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0x13, 0x57, 0x24, 0x68, 0x36, 0x9a,]
    );
    golden!(
        ClientProt::OPNPC1,
        Send::opnpc1(0xabcd).unwrap(),
        &[0xab, 0xcd]
    );
    golden!(
        ClientProt::OPNPC2,
        Send::opnpc2(0xabcd).unwrap(),
        &[0xab, 0xcd]
    );
    golden!(
        ClientProt::OPNPC3,
        Send::opnpc3(0xabcd).unwrap(),
        &[0xab, 0xcd]
    );
    golden!(
        ClientProt::OPNPC4,
        Send::opnpc4(0xabcd).unwrap(),
        &[0xab, 0xcd]
    );
    golden!(
        ClientProt::OPNPC5,
        Send::opnpc5(0xabcd).unwrap(),
        &[0xab, 0xcd]
    );
    golden!(
        ClientProt::OPNPCT,
        Send::opnpct(0xabcd, 0x1234).unwrap(),
        &[0xab, 0xcd, 0x12, 0x34]
    );
    golden!(
        ClientProt::OPNPCU,
        Send::opnpcu(0xabcd, 0x1234, 0x5678, 0x9abc).unwrap(),
        &[0xab, 0xcd, 0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]
    );
    golden!(
        ClientProt::OPLOC1,
        Send::oploc1(0x1234, 0x5678, 0x9abc).unwrap(),
        &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]
    );
    golden!(
        ClientProt::OPLOC2,
        Send::oploc2(0x1234, 0x5678, 0x9abc).unwrap(),
        &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]
    );
    golden!(
        ClientProt::OPLOC3,
        Send::oploc3(0x1234, 0x5678, 0x9abc).unwrap(),
        &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]
    );
    golden!(
        ClientProt::OPLOC4,
        Send::oploc4(0x1234, 0x5678, 0x9abc).unwrap(),
        &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]
    );
    golden!(
        ClientProt::OPLOC5,
        Send::oploc5(0x1234, 0x5678, 0x9abc).unwrap(),
        &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]
    );
    golden!(
        ClientProt::OPLOCT,
        Send::oploct(0x1234, 0x5678, 0x9abc, 0xdef0).unwrap(),
        &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0]
    );
    golden!(
        ClientProt::OPLOCU,
        Send::oplocu(0x1234, 0x5678, 0x9abc, 0x1357, 0x2468, 0x369a).unwrap(),
        &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0x13, 0x57, 0x24, 0x68, 0x36, 0x9a,]
    );
    golden!(
        ClientProt::OPPLAYER1,
        Send::opplayer1(0xabcd).unwrap(),
        &[0xab, 0xcd]
    );
    golden!(
        ClientProt::OPPLAYER2,
        Send::opplayer2(0xabcd).unwrap(),
        &[0xab, 0xcd]
    );
    golden!(
        ClientProt::OPPLAYER3,
        Send::opplayer3(0xabcd).unwrap(),
        &[0xab, 0xcd]
    );
    golden!(
        ClientProt::OPPLAYER4,
        Send::opplayer4(0xabcd).unwrap(),
        &[0xab, 0xcd]
    );
    golden!(
        ClientProt::OPPLAYER5,
        Send::opplayer5(0xabcd).unwrap(),
        &[0xab, 0xcd]
    );
    golden!(
        ClientProt::OPPLAYERT,
        Send::opplayert(0xabcd, 0x1234).unwrap(),
        &[0xab, 0xcd, 0x12, 0x34]
    );
    golden!(
        ClientProt::OPPLAYERU,
        Send::opplayeru(0xabcd, 0x1234, 0x5678, 0x9abc).unwrap(),
        &[0xab, 0xcd, 0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]
    );
    golden!(
        ClientProt::OPHELD1,
        Send::opheld1(0x1357, 0x2468, 0x369a).unwrap(),
        &[0x13, 0x57, 0x24, 0x68, 0x36, 0x9a]
    );
    golden!(
        ClientProt::OPHELD2,
        Send::opheld2(0x1357, 0x2468, 0x369a).unwrap(),
        &[0x13, 0x57, 0x24, 0x68, 0x36, 0x9a]
    );
    golden!(
        ClientProt::OPHELD3,
        Send::opheld3(0x1357, 0x2468, 0x369a).unwrap(),
        &[0x13, 0x57, 0x24, 0x68, 0x36, 0x9a]
    );
    golden!(
        ClientProt::OPHELD4,
        Send::opheld4(0x1357, 0x2468, 0x369a).unwrap(),
        &[0x13, 0x57, 0x24, 0x68, 0x36, 0x9a]
    );
    golden!(
        ClientProt::OPHELD5,
        Send::opheld5(0x1357, 0x2468, 0x369a).unwrap(),
        &[0x13, 0x57, 0x24, 0x68, 0x36, 0x9a]
    );
    golden!(
        ClientProt::OPHELDT,
        Send::opheldt(0x1357, 0x2468, 0x369a, 0xdef0).unwrap(),
        &[0x13, 0x57, 0x24, 0x68, 0x36, 0x9a, 0xde, 0xf0]
    );
    golden!(
        ClientProt::OPHELDU,
        Send::opheldu(0x1357, 0x2468, 0x369a, 0x1234, 0x5678, 0x9abc).unwrap(),
        &[0x13, 0x57, 0x24, 0x68, 0x36, 0x9a, 0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc,]
    );
    golden!(
        ClientProt::INV_BUTTON1,
        Send::inv_button1(0x1357, 0x2468, 0x369a).unwrap(),
        &[0x13, 0x57, 0x24, 0x68, 0x36, 0x9a]
    );
    golden!(
        ClientProt::INV_BUTTON2,
        Send::inv_button2(0x1357, 0x2468, 0x369a).unwrap(),
        &[0x13, 0x57, 0x24, 0x68, 0x36, 0x9a]
    );
    golden!(
        ClientProt::INV_BUTTON3,
        Send::inv_button3(0x1357, 0x2468, 0x369a).unwrap(),
        &[0x13, 0x57, 0x24, 0x68, 0x36, 0x9a]
    );
    golden!(
        ClientProt::INV_BUTTON4,
        Send::inv_button4(0x1357, 0x2468, 0x369a).unwrap(),
        &[0x13, 0x57, 0x24, 0x68, 0x36, 0x9a]
    );
    golden!(
        ClientProt::INV_BUTTON5,
        Send::inv_button5(0x1357, 0x2468, 0x369a).unwrap(),
        &[0x13, 0x57, 0x24, 0x68, 0x36, 0x9a]
    );
    golden!(
        ClientProt::IF_BUTTON,
        Send::if_button(0x4567).unwrap(),
        &[0x45, 0x67]
    );
    golden!(
        ClientProt::RESUME_PAUSEBUTTON,
        Send::resume_pausebutton(0x89ab).unwrap(),
        &[0x89, 0xab]
    );
    golden!(ClientProt::CLOSE_MODAL, Send::close_modal(), &[]);
    golden!(
        ClientProt::RESUME_P_COUNTDIALOG,
        Send::count_dialog(-1),
        &[0xff, 0xff, 0xff, 0xff]
    );
    golden!(
        ClientProt::TUT_CLICKSIDE,
        Send::tut_clickside(13).unwrap(),
        &[13]
    );
    golden!(
        ClientProt::MAP_BUILD_COMPLETE,
        Send::map_build_complete(),
        &[]
    );
    golden!(
        ClientProt::MOVE_OPCLICK,
        Send::move_opclick(true, 0x1234, 0x5678, &[(3, -4)]).unwrap(),
        &[1, 0x12, 0x34, 0x56, 0x78, 3, 0xfc]
    );
    let name = Base37Name::new(1).unwrap();
    golden!(
        ClientProt::REPORT_ABUSE,
        Send::report_abuse(name, AbuseReason::try_from(11).unwrap(), true),
        &[0, 0, 0, 0, 0, 0, 0, 1, 11, 1]
    );
    golden!(
        ClientProt::MOVE_MINIMAPCLICK,
        Send::move_minimapclick(
            true,
            0x1234,
            0x5678,
            &[(-1, 2)],
            MinimapTrailer {
                click_x: -12,
                click_y: 34,
                camera_yaw: 0x1234,
                camera_anticheat_angle: 0x56,
                minimap_zoom: 0x78,
                player_x: 0x9abc,
                player_z: 0xdef0,
                nearest: true,
            },
        )
        .unwrap(),
        &[
            1, 0x12, 0x34, 0x56, 0x78, 0xff, 2, 0xf4, 0x22, 0x12, 0x34, 57, 0x56, 0x78, 89, 0x9a,
            0xbc, 0xde, 0xf0, 1, 63,
        ]
    );
    golden!(
        ClientProt::INV_BUTTOND,
        Send::inv_buttond(0x1234, 0x5678, 0x9abc, true).unwrap(),
        &[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 1]
    );
    golden!(
        ClientProt::IGNORELIST_DEL,
        Send::ignorelist_del(name),
        &[0, 0, 0, 0, 0, 0, 0, 1]
    );
    golden!(
        ClientProt::IGNORELIST_ADD,
        Send::ignorelist_add(name),
        &[0, 0, 0, 0, 0, 0, 0, 1]
    );
    golden!(
        ClientProt::IDK_SAVEDESIGN,
        Send::idk_savedesign(
            1,
            [
                None,
                Some(0),
                Some(1),
                Some(127),
                Some(128),
                Some(254),
                None
            ],
            [11, 12, 13, 4, 7],
        )
        .unwrap(),
        &[1, 0xff, 0, 1, 127, 128, 254, 0xff, 11, 12, 13, 4, 7]
    );
    golden!(
        ClientProt::CHAT_SETMODE,
        Send::chat_setmode(3, 2, 1).unwrap(),
        &[3, 2, 1]
    );
    golden!(
        ClientProt::MESSAGE_PRIVATE,
        Send::message_private(name, "hello!").unwrap(),
        &[0, 0, 0, 0, 0, 0, 0, 1, 0x61, 0xbb, 0x4e, 0x90]
    );
    golden!(
        ClientProt::FRIENDLIST_DEL,
        Send::friendlist_del(name),
        &[0, 0, 0, 0, 0, 0, 0, 1]
    );
    golden!(
        ClientProt::FRIENDLIST_ADD,
        Send::friendlist_add(name),
        &[0, 0, 0, 0, 0, 0, 0, 1]
    );
    let mut has_client_cheat = false;
    if let (Some(path), true) = (
        api::test_support::local_asset_path(
            "",
            concat!(env!("CARGO_MANIFEST_DIR"), "/data/game-data/289/debug.json"),
            "revision 289 debug catalog for packet golden test",
        ),
        api::test_support::embedded_game_data_available(),
    ) {
        let bytes = std::fs::read(path).expect("read real revision 289 debug catalog");
        let catalog = api::debug_commands::DebugCatalog::decode(
            &bytes,
            ClientRevision::R289,
            api::game_data::for_revision(ClientRevision::R289).unwrap(),
        )
        .unwrap();
        golden!(
            ClientProt::CLIENT_CHEAT,
            Send::client_cheat(&catalog, "~cat").unwrap(),
            b"~cat\n"
        );
        has_client_cheat = true;
    }
    golden!(
        ClientProt::MESSAGE_PUBLIC,
        Send::message_public(11, 5, "hello!").unwrap(),
        &[11, 5, 0x61, 0xbb, 0x4e, 0x90]
    );
    golden!(
        ClientProt::MOVE_GAMECLICK,
        Send::move_gameclick(false, 0x1234, 0x5678, &[(-1, 2)]).unwrap(),
        &[0, 0x12, 0x34, 0x56, 0x78, 0xff, 2]
    );

    let mut expected: Vec<_> = ALL_CLIENT_PROTS_289.iter().map(|(prot, _)| *prot).collect();
    if !has_client_cheat {
        expected.retain(|prot| *prot != ClientProt::CLIENT_CHEAT);
    }
    assert_eq!(
        seen, expected,
        "one golden for every available named R289 row"
    );
}

#[test]
fn typed_packet_builders_refuse_invalid_domains_and_shapes() {
    for invalid in [0, -1, 37, 6_582_952_005_840_035_281] {
        assert!(
            Base37Name::new(invalid).is_err(),
            "invalid base-37 {invalid}"
        );
    }
    assert_eq!(Base37Name::new(0), Err(PacketError::InvalidName(0)));
    assert!(Base37Name::new(1).is_ok());
    for invalid in [-1, 12, i32::MIN, i32::MAX] {
        assert!(
            AbuseReason::try_from(invalid).is_err(),
            "invalid report reason"
        );
    }
    assert_eq!(
        AbuseReason::try_from(-1),
        Err(PacketError::InvalidAbuseReason(-1))
    );
    for valid in 0..=11 {
        assert!(AbuseReason::try_from(valid).is_ok());
    }

    assert!(matches!(
        Send::if_button(65_536),
        Err(PacketError::IntegerOutOfRange { .. })
    ));
    let invalid_fixed = [
        Send::if_button(-1),
        Send::if_button(65_536),
        Send::resume_pausebutton(-1),
        Send::resume_pausebutton(65_536),
        Send::event_mouse_click(4096, false, 0, 0),
        Send::event_mouse_click(-1, false, 0, 0),
        Send::event_mouse_click(0, false, 765, 0),
        Send::event_mouse_click(0, false, -1, 0),
        Send::event_mouse_click(0, false, 0, 503),
        Send::event_mouse_click(0, false, 0, -1),
        Send::event_camera_position(-1, 0),
        Send::event_camera_position(65_536, 0),
        Send::event_camera_position(0, 65_536),
        Send::event_camera_position(0, -1),
        Send::anticheat_oplogic2(-1),
        Send::anticheat_oplogic2(65_536),
        Send::anticheat_oplogic4(-1),
        Send::anticheat_oplogic4(256),
        Send::anticheat_oplogic5(-1),
        Send::anticheat_oplogic5(256),
        Send::anticheat_oplogic6(-1),
        Send::anticheat_oplogic6(65_536),
        Send::anticheat_oplogic8(-1),
        Send::anticheat_oplogic8(256),
        Send::anticheat_oplogic9(-1),
        Send::anticheat_oplogic9(16_777_216),
        Send::anticheat_cyclelogic3(-1),
        Send::anticheat_cyclelogic3(256),
        Send::anticheat_cyclelogic4(-1),
        Send::anticheat_cyclelogic4(256),
        Send::anticheat_cyclelogic6(-1),
        Send::anticheat_cyclelogic6(256),
        Send::opobj1(-1, 0, 0),
        Send::opobj2(0, -1, 0),
        Send::opobj3(0, 0, 65_536),
        Send::opobj4(65_536, 0, 0),
        Send::opobj5(0, 65_536, 0),
        Send::opobjt(0, 0, 0, -1),
        Send::opobju(0, 0, 0, 0, 0, 65_536),
        Send::opnpc1(-1),
        Send::opnpc2(65_536),
        Send::opnpc3(-1),
        Send::opnpc4(65_536),
        Send::opnpc5(-1),
        Send::opnpct(0, 65_536),
        Send::opnpcu(0, 0, 0, -1),
        Send::oploc1(-1, 0, 0),
        Send::oploc2(0, -1, 0),
        Send::oploc3(0, 0, 65_536),
        Send::oploc4(65_536, 0, 0),
        Send::oploc5(0, 65_536, 0),
        Send::oploct(0, 0, 0, -1),
        Send::oplocu(0, 0, 0, 0, 0, 65_536),
        Send::opplayer1(-1),
        Send::opplayer2(65_536),
        Send::opplayer3(-1),
        Send::opplayer4(65_536),
        Send::opplayer5(-1),
        Send::opplayert(0, 65_536),
        Send::opplayeru(0, 0, 0, -1),
        Send::opheld1(-1, 0, 0),
        Send::opheld2(0, -1, 0),
        Send::opheld3(0, 0, 65_536),
        Send::opheld4(65_536, 0, 0),
        Send::opheld5(0, 65_536, 0),
        Send::opheldt(0, 0, 0, -1),
        Send::opheldu(0, 0, 0, 0, 0, 65_536),
        Send::inv_button1(-1, 0, 0),
        Send::inv_button2(0, -1, 0),
        Send::inv_button3(0, 0, 65_536),
        Send::inv_button4(65_536, 0, 0),
        Send::inv_button5(0, 65_536, 0),
        Send::inv_buttond(-1, 0, 0, false),
        Send::inv_buttond(0, -1, 0, false),
        Send::inv_buttond(0, 0, 65_536, false),
        Send::tut_clickside(14),
        Send::chat_setmode(-1, 0, 0),
        Send::chat_setmode(0, -1, 0),
        Send::chat_setmode(4, 0, 0),
        Send::chat_setmode(0, 3, 0),
        Send::chat_setmode(0, 0, -1),
        Send::idk_savedesign(2, [None; 7], [0; 5]),
        Send::idk_savedesign(-1, [None; 7], [0; 5]),
        Send::idk_savedesign(0, [Some(255), None, None, None, None, None, None], [0; 5]),
        Send::idk_savedesign(0, [None; 7], [12, 0, 0, 0, 0]),
        Send::idk_savedesign(0, [None; 7], [-1, 0, 0, 0, 0]),
        Send::idk_savedesign(0, [None; 7], [0, 16, 0, 0, 0]),
        Send::idk_savedesign(0, [None; 7], [0, 0, 16, 0, 0]),
        Send::idk_savedesign(0, [None; 7], [0, 0, 0, 6, 0]),
        Send::idk_savedesign(0, [None; 7], [0, 0, 0, 0, 8]),
        Send::message_private(Base37Name::new(1).unwrap(), &"a".repeat(81)),
        Send::message_private(Base37Name::new(1).unwrap(), "é"),
        Send::message_public(12, 0, "ok"),
        Send::message_public(0, 6, "ok"),
        Send::message_public(0, 0, "é"),
    ];
    for result in invalid_fixed {
        assert!(result.is_err());
    }
    assert!(Send::message_private(Base37Name::new(1).unwrap(), &"a".repeat(80)).is_ok());
    assert!(matches!(
        Send::message_private(Base37Name::new(1).unwrap(), &"a".repeat(81)),
        Err(PacketError::InvalidText)
    ));
    assert!(matches!(
        Send::message_public(0, 0, "é"),
        Err(PacketError::InvalidText)
    ));

    let invalid_offsets = [(0_i8, 0_i8); 25];
    assert!(matches!(
        Send::move_gameclick(false, 0, 0, &invalid_offsets),
        Err(PacketError::InvalidShape(
            "movement exceeds 24 offset pairs"
        ))
    ));
    assert!(Send::move_opclick(false, 0, 0, &invalid_offsets).is_err());
    assert!(Send::move_minimapclick(
        false,
        0,
        0,
        &invalid_offsets,
        MinimapTrailer {
            click_x: 0,
            click_y: 0,
            camera_yaw: 0,
            camera_anticheat_angle: 0,
            minimap_zoom: 0,
            player_x: 0,
            player_z: 0,
            nearest: false,
        },
    )
    .is_err());
    assert!(Send::move_gameclick(false, -1, 0, &[]).is_err());
    assert!(Send::move_opclick(false, 0, 65_536, &[]).is_err());

    assert!(Send::event_mouse_move(&[MouseMoveRecord::Delta {
        duplicates: 8,
        dx: 0,
        dy: 0,
    }])
    .is_err());
    assert!(Send::event_mouse_move(&[MouseMoveRecord::Delta {
        duplicates: 0,
        dx: -33,
        dy: 0,
    }])
    .is_err());
    assert!(Send::event_mouse_move(&[MouseMoveRecord::Delta {
        duplicates: 0,
        dx: 32,
        dy: 0,
    }])
    .is_err());
    assert!(Send::event_mouse_move(&[MouseMoveRecord::Delta {
        duplicates: 0,
        dx: 0,
        dy: 32,
    }])
    .is_err());
    assert!(Send::event_mouse_move(&[MouseMoveRecord::Delta {
        duplicates: 0,
        dx: 0,
        dy: -33,
    }])
    .is_err());
    assert!(Send::event_mouse_move(&[MouseMoveRecord::Absolute {
        duplicates: 8,
        x: 0,
        y: 0,
    }])
    .is_err());
    assert!(Send::event_mouse_move(&[MouseMoveRecord::Absolute {
        duplicates: 0,
        x: 765,
        y: 0,
    }])
    .is_err());
    assert!(Send::event_mouse_move(&[MouseMoveRecord::Absolute {
        duplicates: 0,
        x: 0,
        y: 503,
    }])
    .is_err());
    assert!(Send::event_mouse_move(&[MouseMoveRecord::Repeated {
        duplicates: 7,
        x: 0,
        y: 0,
    }])
    .is_err());
    assert!(Send::event_mouse_move(&[MouseMoveRecord::Repeated {
        duplicates: 2048,
        x: 0,
        y: 0,
    }])
    .is_err());
    assert!(Send::event_mouse_move(&[MouseMoveRecord::Repeated {
        duplicates: 8,
        x: 765,
        y: 0,
    }])
    .is_err());
    assert!(Send::event_mouse_move(&[MouseMoveRecord::Repeated {
        duplicates: 8,
        x: 0,
        y: 503,
    }])
    .is_err());
    assert!(Send::event_mouse_move(&[MouseMoveRecord::Outside { duplicates: 2048 }]).is_err());

    if let (Some(path289), Some(path274), true) = (
        api::test_support::local_asset_path(
            "",
            concat!(env!("CARGO_MANIFEST_DIR"), "/data/game-data/289/debug.json"),
            "revision 289 debug catalog for invalid packet test",
        ),
        api::test_support::local_asset_path(
            "",
            concat!(env!("CARGO_MANIFEST_DIR"), "/data/game-data/274/debug.json"),
            "revision 274 debug catalog for revision mismatch test",
        ),
        api::test_support::embedded_game_data_available(),
    ) {
        let bytes289 = std::fs::read(path289).expect("read real revision 289 debug catalog");
        let catalog = api::debug_commands::DebugCatalog::decode(
            &bytes289,
            ClientRevision::R289,
            api::game_data::for_revision(ClientRevision::R289).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            Send::client_cheat(&catalog, "not-a-catalog-command"),
            Err(PacketError::InvalidCheat(_))
        ));
        assert!(matches!(
            Send::client_cheat(&catalog, "café"),
            Err(PacketError::InvalidCheat(_))
        ));
        assert!(matches!(
            Send::client_cheat(&catalog, "~cat\n"),
            Err(PacketError::InvalidCheat(_))
        ));
        assert!(matches!(
            Send::client_cheat(&catalog, "~addxp attack"),
            Err(PacketError::InvalidCheat(_))
        ));
        assert!(matches!(
            Send::client_cheat(&catalog, "~addxp attack 42 extra"),
            Err(PacketError::InvalidCheat(_))
        ));
        assert!(matches!(
            Send::client_cheat(&catalog, &format!("~cat {}", "x".repeat(81))),
            Err(PacketError::BodyTooLong { .. })
        ));

        let bytes274 = std::fs::read(path274).expect("read real revision 274 debug catalog");
        let catalog274 = api::debug_commands::DebugCatalog::decode(
            &bytes274,
            ClientRevision::R274,
            api::game_data::for_revision(ClientRevision::R274).unwrap(),
        )
        .unwrap();
        let mismatched = Send::client_cheat(&catalog274, "~cat").unwrap();
        let seed = [1, 2, 3, 4];
        let mut packet = Packet::new(vec![0xa5; 32]);
        packet.pos = 5;
        packet.random = Some(Isaac::new(&seed));
        let prefix = packet.data()[..packet.pos].to_vec();
        assert_eq!(
            mismatched.write_for_revision(ClientRevision::R289, &mut packet),
            Err(PacketError::RevisionMismatch)
        );
        assert_eq!(packet.pos, 5);
        assert_eq!(&packet.data()[..packet.pos], prefix);

        Send::if_button(0x1234)
            .unwrap()
            .write_for_revision(ClientRevision::R289, &mut packet)
            .unwrap();
        let mut control = Packet::new(vec![0xa5; 32]);
        control.pos = 5;
        control.random = Some(Isaac::new(&seed));
        Send::if_button(0x1234)
            .unwrap()
            .write_for_revision(ClientRevision::R289, &mut control)
            .unwrap();
        assert_eq!(
            &packet.data()[..packet.pos],
            &control.data()[..control.pos],
            "revision mismatch consumes neither cursor nor ISAAC"
        );
    }
}

#[test]
fn mouse_move_255_bytes_are_complete_and_256_refuses_before_packet_mutation() {
    let full = (0..85)
        .map(|_| MouseMoveRecord::Absolute {
            duplicates: 0,
            x: 0,
            y: 0,
        })
        .collect::<Vec<_>>();
    let send = Send::event_mouse_move(&full).unwrap();
    let expected_body = [0x80, 0, 0].repeat(85);
    assert_289_packet_golden(send, ClientProt::EVENT_MOUSE_MOVE, &expected_body);

    let mut overflow = (0..84)
        .map(|_| MouseMoveRecord::Absolute {
            duplicates: 0,
            x: 0,
            y: 0,
        })
        .collect::<Vec<_>>();
    overflow.extend([
        MouseMoveRecord::Delta {
            duplicates: 0,
            dx: 0,
            dy: 0,
        },
        MouseMoveRecord::Delta {
            duplicates: 0,
            dx: 0,
            dy: 0,
        },
    ]);
    let seed = [1, 2, 3, 4];
    let mut packet = Packet::new(vec![0xa5; 32]);
    packet.pos = 5;
    packet.random = Some(Isaac::new(&seed));
    let prefix = packet.data()[..packet.pos].to_vec();
    let error = Send::event_mouse_move(&overflow).unwrap_err();
    assert_eq!(
        error,
        PacketError::BodyTooLong {
            length: 256,
            max: 255,
        }
    );
    assert_eq!(packet.pos, 5);
    assert_eq!(&packet.data()[..packet.pos], prefix);

    Send::if_button(0x1234)
        .unwrap()
        .write_for_revision(ClientRevision::R289, &mut packet)
        .unwrap();
    let mut control = Packet::new(vec![0xa5; 32]);
    control.pos = 5;
    control.random = Some(Isaac::new(&seed));
    Send::if_button(0x1234)
        .unwrap()
        .write_for_revision(ClientRevision::R289, &mut control)
        .unwrap();
    assert_eq!(
        &packet.data()[..packet.pos],
        &control.data()[..control.pos],
        "refusing 256 variable-body bytes consumes neither cursor nor ISAAC"
    );
}

#[test]
fn movement_accepts_24_signed_offsets_and_keeps_full_minimap_trailer() {
    let offsets = [(-1_i8, 2_i8); 24];
    let mut gameclick_body = vec![1, 0x12, 0x34, 0x56, 0x78];
    for _ in &offsets {
        gameclick_body.extend_from_slice(&[0xff, 2]);
    }
    assert_eq!(gameclick_body.len(), 53);
    assert_289_packet_golden(
        Send::move_gameclick(true, 0x1234, 0x5678, &offsets).unwrap(),
        ClientProt::MOVE_GAMECLICK,
        &gameclick_body,
    );

    let trailer = MinimapTrailer {
        click_x: -12,
        click_y: 34,
        camera_yaw: 0x1234,
        camera_anticheat_angle: 0x56,
        minimap_zoom: 0x78,
        player_x: 0x9abc,
        player_z: 0xdef0,
        nearest: true,
    };
    let mut minimap_body = gameclick_body;
    minimap_body.extend_from_slice(&[
        0xf4, 0x22, 0x12, 0x34, 57, 0x56, 0x78, 89, 0x9a, 0xbc, 0xde, 0xf0, 1, 63,
    ]);
    assert_eq!(minimap_body.len(), 67);
    assert_289_packet_golden(
        Send::move_minimapclick(true, 0x1234, 0x5678, &offsets, trailer).unwrap(),
        ClientProt::MOVE_MINIMAPCLICK,
        &minimap_body,
    );
}

#[test]
fn typed_sends_match_real_client_producers_on_both_revisions() {
    let seed = [1, 2, 3, 4];
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let mut client = Client::new_with_revision(cfg(), revision);
        client.ingame = true;
        client.out.random = Some(Isaac::new(&seed));
        client.set_menu(0, MiniMenuAction::IF_BUTTON, 0, 0, 0x1234);
        assert!(client.do_action(0));
        let client_bytes = client.out.data()[..client.out.pos].to_vec();
        let mut typed = Client::new_with_revision(cfg(), revision);
        typed.out.random = Some(Isaac::new(&seed));
        Send::if_button(0x1234)
            .unwrap()
            .write_for_revision(revision, &mut typed.out)
            .unwrap();
        assert_eq!(&typed.out.data()[..typed.out.pos], client_bytes);

        let mut client = Client::new_with_revision(cfg(), revision);
        client.ingame = true;
        client.out.random = Some(Isaac::new(&seed));
        client.set_menu(0, MiniMenuAction::CLOSE_BUTTON, 0, 0, 0);
        assert!(client.do_action(0));
        let client_bytes = client.out.data()[..client.out.pos].to_vec();
        let mut typed = Client::new_with_revision(cfg(), revision);
        typed.out.random = Some(Isaac::new(&seed));
        Send::close_modal()
            .write_for_revision(revision, &mut typed.out)
            .unwrap();
        assert_eq!(&typed.out.data()[..typed.out.pos], client_bytes);

        let mut client = Client::new_with_revision(cfg(), revision);
        client.dialog_input_open = true;
        client.dialog_input = "-27".into();
        client.out.random = Some(Isaac::new(&seed));
        client.consume_chat_key(13);
        let client_bytes = client.out.data()[..client.out.pos].to_vec();
        let mut typed = Client::new_with_revision(cfg(), revision);
        typed.out.random = Some(Isaac::new(&seed));
        Send::count_dialog(-27)
            .write_for_revision(revision, &mut typed.out)
            .unwrap();
        assert_eq!(&typed.out.data()[..typed.out.pos], client_bytes);
        assert_eq!(&client_bytes[1..], &[0xff, 0xff, 0xff, 0xe5]);
    }
}
/// Revision-289 direct host writers use the primary-source packet rows and
/// preserve each existing payload builder.
#[test]
fn revision_289_direct_host_writers_match_primary_bytes() {
    let mut c = Client::new_with_revision(cfg(), ClientRevision::R289);
    c.ingame = true;
    c.set_cheat_admission(client::CheatAdmission::Granted);

    Send::if_button(0x1234)
        .unwrap()
        .write_for_revision(c.revision(), &mut c.out)
        .unwrap();
    assert_eq!(&c.out.data()[..c.out.pos], &[86, 0x12, 0x34]);

    c.out.pos = 0;
    assert!(close_modal(&mut c));
    assert_eq!(&c.out.data()[..c.out.pos], &[93]);

    c.out.pos = 0;
    assert!(answer_count(&mut c, 0x0102_0304));
    assert_eq!(&c.out.data()[..c.out.pos], &[180, 1, 2, 3, 4]);

    c.out.pos = 0;
    assert_eq!(cheat(&mut c, "ping"), client::CheatSend::Sent);
    assert_eq!(
        &c.out.data()[..c.out.pos],
        &[34, 5, b'p', b'i', b'n', b'g', 10]
    );
}

#[test]
fn revision_289_invalid_builder_refuses_before_any_mutation() {
    let seed = [1, 2, 3, 4];
    let mut c = Client::new_with_revision(cfg(), ClientRevision::R289);
    c.out.random = Some(Isaac::new(&seed));
    c.menu_action[0] = MiniMenuAction::OP_PLAYER2;
    c.menu_param_a[0] = 7;
    c.local_player = Some(ClientPlayer::at(5, 6));

    assert!(
        Send::if_button(65_536).is_err(),
        "child exceeds unsigned word"
    );
    assert_eq!(c.out.pos, 0, "no packet bytes");
    assert_eq!(c.menu_action[0], MiniMenuAction::OP_PLAYER2);
    assert_eq!(c.menu_param_a[0], 7);
    assert_eq!(c.local_player.as_ref().unwrap().route_x[0], 5);
    assert_eq!(c.local_player.as_ref().unwrap().route_z[0], 6);

    Send::if_button(0x1234)
        .unwrap()
        .write_for_revision(c.revision(), &mut c.out)
        .unwrap();
    let actual = c.out.data()[..c.out.pos].to_vec();
    let mut control = Client::new_with_revision(cfg(), ClientRevision::R289);
    control.out.random = Some(Isaac::new(&seed));
    Send::if_button(0x1234)
        .unwrap()
        .write_for_revision(control.revision(), &mut control.out)
        .unwrap();
    assert_eq!(
        actual,
        control.out.data()[..control.out.pos],
        "the refusal must not consume ISAAC"
    );
}

/// `close_modal` writes the CLOSE_MODAL opcode through the ISAAC sink.
#[test]
fn close_modal_writes_close_modal_opcode() {
    let mut r = Recorder::default();
    assert!(close_modal(&mut r));
    assert_eq!(r.out.0, vec![OutByte::Enc(ClientProt::CLOSE_MODAL.id)]);
}

/// `answer_count` writes RESUME_P_COUNTDIALOG + the amount.
#[test]
fn answer_count_writes_count_dialog() {
    let mut r = Recorder::default();
    assert!(answer_count(&mut r, 1500));
    assert_eq!(
        r.out.0,
        vec![
            OutByte::Enc(ClientProt::RESUME_P_COUNTDIALOG.id),
            OutByte::P4(1500),
        ]
    );
}

/// `login` routes through the driver's login handshake.
#[test]
fn login_dispatches_driver_login() {
    let mut r = Recorder::default();
    assert!(login(&mut r, "bot", "hunter2", false));
    assert_eq!(r.logins, 1);
}

/// The real `Client` driver: `set_run` reaches the client's `doAction`
/// IF_BUTTON arm and writes the opcode + child through `out` (no raw
/// opcode inject that skips ISAAC).
#[test]
fn client_driver_set_run_writes_if_button_payload() {
    let mut c = Client::new(cfg());
    c.ingame = true;
    assert!(set_run(&mut c, true));
    assert_eq!(
        c.out.data()[..3],
        [
            ClientProt::IF_BUTTON.id as u8,
            (RUN_ORB_IFACE >> 8) as u8,
            RUN_ORB_IFACE as u8,
        ]
    );
    assert_eq!(c.out.pos, 3);
}

/// The real `Client` driver: `walk` writes MOVE_GAMECLICK (type 0) via
/// `tryMove`, ISAAC-encrypted like the client's own walk.
#[test]
fn client_driver_walk_writes_move_gameclick() {
    let mut c = Client::new(cfg());
    c.ingame = true;
    c.local_player = Some(ClientPlayer::at(5, 5));
    c.out.random = Some(Isaac::new(&[1, 2, 3, 4]));
    assert!(walk(&mut c, 10, 10));
    // (207 + -621246914) & 0xff = 13, then size + ctrl + absolute tile.
    assert_eq!(&c.out.data()[..7], &[13, 5, 0, 0, 10, 0, 10]);
    assert_eq!(c.out.pos, 7);
}

/// The real R377 Client producers' encrypted walk and NPC frames are decoded
/// by the selected 377 wire metadata, including variable-byte movement.
#[test]
fn revision_377_direct_client_frames_are_traced_with_wire_metadata() {
    let mut c = Client::new_with_revision(cfg(), ClientRevision::R377);
    c.ingame = true;
    c.local_player = Some(ClientPlayer::at(5, 5));
    c.npc[7] = Some(Box::new(ClientNpc::at(5, 5)));
    c.out.random = Some(Isaac::new(&[1, 2, 3, 4]));

    let checkpoint = PacketCheckpoint::capture(&c);
    assert!(walk(&mut c, 10, 10));
    let mut traced = Vec::new();
    assert!(Driver::trace_packets(&c, checkpoint, &mut |opcode| traced.push(opcode)));
    assert_eq!(traced, [ClientProt377::MOVE_GAMECLICK.id as u8]);

    c.set_menu(0, MiniMenuAction::OP_NPC1, 7, 0, 0);
    let checkpoint = PacketCheckpoint::capture(&c);
    assert!(Driver::do_action(&mut c, 0));
    traced.clear();
    assert!(Driver::trace_packets(&c, checkpoint, &mut |opcode| traced.push(opcode)));
    assert!(
        traced.contains(&(ClientProt377::OPNPC1.id as u8)),
        "R377 NPC action frame must be recognized"
    );
}

#[test]
fn revision_377_trace_refuses_unknown_wire_opcodes() {
    let mut c = Client::new_with_revision(cfg(), ClientRevision::R377);
    c.out.random = Some(Isaac::new(&[1, 2, 3, 4]));
    let checkpoint = PacketCheckpoint::capture(&c);
    c.out.p1_enc(i32::from(u8::MAX));

    let mut traced = Vec::new();
    assert!(!Driver::trace_packets(&c, checkpoint, &mut |opcode| traced.push(opcode)));
    assert!(traced.is_empty());
}

/// The real `Client` driver: the close dispatch runs `Client::close_modal`
/// (the doAction CLOSE_BUTTON arm), which clears the local modal ids and
/// writes CLOSE_MODAL through `out`.
#[test]
fn client_driver_close_button_clears_local_modal_state() {
    let mut c = Client::new(cfg());
    c.ingame = true;
    c.main_modal_id = 100;
    c.side_modal_id = 200;
    c.chat_modal_id = 300;
    c.set_menu(0, MiniMenuAction::CLOSE_BUTTON, 0, 0, 0);
    assert!(c.do_action(0));
    assert_eq!(c.main_modal_id, -1, "local main modal cleared");
    assert_eq!(c.side_modal_id, -1, "local side modal cleared");
    assert_eq!(c.chat_modal_id, -1, "local chat modal cleared");
    assert_eq!(c.out.data()[0] as i32, ClientProt::CLOSE_MODAL.id & 0xff);
    assert_eq!(c.out.pos, 1);
}

/// The real `Client` driver: `click_side_tab` flips `active_icon` and the
/// redraw flags for a bound tab and refuses an unbound one (the client's
/// `handle_tab_clicks` behavior, no packet).
#[test]
fn client_driver_click_side_tab_flips_active_icon() {
    let mut c = Client::new(cfg());
    c.side_icon[5] = 700;
    assert!(c.click_side_tab(5));
    assert_eq!(c.active_icon, 5);
    assert!(c.redraw_side);
    assert!(c.redraw_icons);
    assert_eq!(c.out.pos, 0, "a local flip sends nothing");

    assert!(!c.click_side_tab(9), "unbound tab is refused");
    assert_eq!(c.active_icon, 5, "the failed click does not flip");
    assert!(!c.click_side_tab(14), "out-of-range tab is refused");
}

/// Every `ClientProt` constant has a `LEGAL_SEND` row (same count), every
/// row is a real `ClientProt`, and opcode ids are unique.
#[test]
fn legal_send_covers_every_client_prot() {
    assert_eq!(LEGAL_SEND.len(), ALL_CLIENT_PROTS.len());

    for prot in ALL_CLIENT_PROTS {
        assert!(
            LEGAL_SEND
                .iter()
                .any(|row| row.id == prot.id && row.length == prot.length),
            "LEGAL_SEND is missing a row for {:?}",
            prot
        );
    }
    for row in LEGAL_SEND {
        assert!(
            ALL_CLIENT_PROTS
                .iter()
                .any(|prot| prot.id == row.id && prot.length == row.length),
            "LEGAL_SEND row is not a ClientProt: {:?}",
            row
        );
    }

    let mut ids: Vec<i32> = LEGAL_SEND.iter().map(|row| row.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), LEGAL_SEND.len(), "duplicate opcode ids");
    assert_eq!(
        legal_row(ClientProt::IF_BUTTON),
        LegalSend { id: 9, length: 2 }
    );
}

#[test]
fn legal_send_rows_are_selected_for_revision_289() {
    let rows = legal_sends_for(ClientRevision::R289);
    assert_eq!(rows.len(), ALL_CLIENT_PROTS_289.len());
    for (index, (named, expected)) in ALL_CLIENT_PROTS_289.iter().enumerate() {
        assert_eq!(ALL_CLIENT_PROTS[index], *named, "fixture name at {index}");
        assert_eq!(rows[index], *expected, "revision-289 row for {named:?}");
    }
    assert_eq!(legal_sends_for(ClientRevision::R274), LEGAL_SEND);
}

#[test]
fn legal_send_rows_are_selected_for_revision_377() {
    let rows = legal_sends_for(ClientRevision::R377);
    assert_eq!(rows.len(), 77, "only known semantic identities are listed");
    assert!(rows
        .iter()
        .all(|row| (0..=i32::from(u8::MAX)).contains(&row.id)));

    let mut ids: Vec<_> = rows.iter().map(|row| row.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), rows.len(), "R377 wire opcode ids are unique");
    assert!(rows.contains(&LegalSend { id: 28, length: -1 }));
    assert!(rows.contains(&LegalSend { id: 112, length: 2 }));
    assert!(rows.contains(&LegalSend { id: 78, length: 4 }));
    assert!(rows.contains(&LegalSend { id: 187, length: 1 }));
}

#[test]
fn revision_377_packet_metadata_uses_pinned_wire_rows_and_known_semantics() {
    assert_eq!(
        packet_metadata(ClientRevision::R377, ClientProt377::MOVE_GAMECLICK.id as u8),
        Some(PacketMetadata {
            opcode: 28,
            named: ClientProt::MOVE_GAMECLICK,
            length: -1,
            category: PacketCategory::UserEvent,
        })
    );
    assert_eq!(
        packet_metadata(ClientRevision::R377, ClientProt377::OPNPC1.id as u8),
        Some(PacketMetadata {
            opcode: 112,
            named: ClientProt::OPNPC1,
            length: 2,
            category: PacketCategory::UserEvent,
        })
    );

    let focus = packet_metadata(
        ClientRevision::R377,
        ClientProt377::EVENT_HAS_WINDOW.id as u8,
    )
    .unwrap();
    assert_eq!(focus.named, ClientProt::EVENT_APPLET_FOCUS);
    assert_eq!(focus.length, 4);
    assert_eq!(focus.category, PacketCategory::ClientEvent);

    let applet_focus = packet_metadata(
        ClientRevision::R377,
        ClientProt377::EVENT_APPLET_FOCUS.id as u8,
    )
    .unwrap();
    assert_eq!(applet_focus.named, ClientProt::EVENT_APPLET_FOCUS);
    assert_eq!(applet_focus.length, 1);
    assert_eq!(applet_focus.category, PacketCategory::ClientEvent);

    let unsupported = [
        ClientProt377::EVENT_SYNTH_ERROR,
        ClientProt377::SEND_SNAPSHOT,
        ClientProt377::RESUME_P_NAMEDIALOG,
    ];
    for wire_row in ClientProt377::ALL {
        let observed = packet_metadata(ClientRevision::R377, wire_row.id as u8);
        if unsupported
            .iter()
            .any(|unmapped| unmapped.id == wire_row.id)
        {
            assert_eq!(observed, None, "unmapped R377 row {wire_row:?}");
        } else {
            let observed = observed.expect("known R377 wire row has metadata");
            assert_eq!(observed.opcode, wire_row.id as u8);
            assert_eq!(observed.length, wire_row.length, "wire row {wire_row:?}");
        }
    }

    for unmapped in unsupported {
        assert_eq!(
            packet_metadata(ClientRevision::R377, unmapped.id as u8),
            None,
            "unmapped R377 semantic {unmapped:?} fails closed"
        );
    }
}

#[test]
fn revision_377_typed_writer_refuses_before_output_or_cipher_mutation() {
    let seed = [1, 2, 3, 4];
    let prefix = Send::if_button(0x1234).unwrap();
    let next = Send::if_button(0x5678).unwrap();
    let unsupported = Send::event_mouse_click(1, false, 2, 3).unwrap();
    assert_eq!(
        packet_metadata(
            ClientRevision::R377,
            ClientProt377::EVENT_MOUSE_CLICK.id as u8
        )
        .unwrap()
        .named,
        ClientProt::EVENT_MOUSE_CLICK,
        "wire observation metadata does not grant typed Send admission"
    );

    let mut actual = Client::new_with_revision(cfg(), ClientRevision::R377);
    actual.out.random = Some(Isaac::new(&seed));
    prefix
        .write_for_revision(ClientRevision::R377, &mut actual.out)
        .unwrap();
    let before = actual.out.data()[..actual.out.pos].to_vec();
    let before_pos = actual.out.pos;
    assert!(unsupported
        .write_for_revision(ClientRevision::R377, &mut actual.out)
        .is_err());
    assert_eq!(actual.out.pos, before_pos);
    assert_eq!(&actual.out.data()[..actual.out.pos], before);
    next.write_for_revision(ClientRevision::R377, &mut actual.out)
        .unwrap();

    let mut control = Client::new_with_revision(cfg(), ClientRevision::R377);
    control.out.random = Some(Isaac::new(&seed));
    prefix
        .write_for_revision(ClientRevision::R377, &mut control.out)
        .unwrap();
    next.write_for_revision(ClientRevision::R377, &mut control.out)
        .unwrap();
    assert_eq!(
        &actual.out.data()[..actual.out.pos],
        &control.out.data()[..control.out.pos],
        "refusal must not advance R377 ISAAC"
    );
}

fn legal_row(prot: ClientProt) -> LegalSend {
    *LEGAL_SEND
        .iter()
        .find(|row| row.id == prot.id && row.length == prot.length)
        .unwrap()
}

/// Settle moved out of the interact suite with task 10: the v1 evidence
/// structs (`item_delta`/`xp_gained` array folds, `modal_delta`, the
/// `done()` budget struct) were replaced by the pollable
/// `api::settle::Settle`/`Outcome` + the eleven evidence predicates, which
/// `tests/settle.rs` covers.

#[test]
fn logout_presses_cc_logout_iface_and_missing_is_false() {
    use api::interact::{logout, CC_LOGOUT};
    use client::config::IfType;
    let empty: Vec<Option<Box<IfType>>> = Vec::new();
    let mut rec = Recorder::default();
    assert!(!logout(&mut rec, &empty));
    assert!(rec.actions.is_empty());
    assert!(rec.menus.is_empty());

    let mut ifaces: Vec<Option<Box<IfType>>> = vec![None; 10];
    let com = IfType {
        client_code: CC_LOGOUT,
        ..Default::default()
    };
    ifaces[7] = Some(Box::new(com));
    let mut rec = Recorder::default();
    assert!(logout(&mut rec, &ifaces));
    assert_eq!(rec.actions, vec![0]);
    assert_eq!(rec.menus, vec![(0, MiniMenuAction::IF_BUTTON, 0, 0, 7)]);
}

/// Wire types: every `OpTarget` and `WireCommand` variant constructs with a
/// distinct discriminant, `SendResult` carries either a sent command or a
/// refusal reason, and every `SendReason` variant gets a match arm (the
/// exhaustive `match` is the compile-time count check).
#[test]
fn wire_command_kinds_and_reasons_compile_and_match() {
    use api::interact::{OpTarget, SendReason, SendResult, WireCommand};
    use api::snapshot::{
        ActorView, GroundItemView, ItemActionFamily, ItemContainer, ItemView, LocLayer, LocView,
        NpcView, PlayerView, WorldTile,
    };
    use std::collections::HashSet;
    use std::mem::discriminant;

    let tile = WorldTile {
        x: 1,
        z: 2,
        level: 0,
    };
    let npc = NpcView {
        index: 0,
        r#type: None,
        name: None,
        actions: Vec::new(),
        tile,
        distance: 0,
        animation: 0,
        animation_frame: 0,
        pose_animation: 0,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: 0,
        spot_animation_stamp: 0,
        health: 0,
        total_health: 0,
        face_entity: 0,
        target: None,
        moving: false,
        running: false,
        in_combat: false,
        level: 0,
        size: 0,
        network: tile,
        x: 0,
        z: 0,
        yaw: 0,
    };
    let player = PlayerView {
        index: 0,
        network: tile,
        actor: ActorView {
            name: None,
            actions: Vec::new(),
            tile,
            distance: 0,
            animation: 0,
            animation_frame: 0,
            pose_animation: 0,
            orientation: 0,
            target_orientation: 0,
            overhead_text: None,
            spot_animation: 0,
            spot_animation_stamp: 0,
            health: 0,
            total_health: 0,
            face_entity: 0,
            target: None,
            moving: false,
            running: false,
            in_combat: false,
        },
        combat_level: 0,
        skill_level: 0,
        headicons: 0,
        weapon: None,
    };
    let loc = LocView {
        typecode: 0,
        info: 0,
        id: 0,
        name: None,
        description: None,
        actions: Vec::new(),
        tile,
        distance: 0,
        layer: LocLayer::Ground,
        shape: 0,
        angle: 0,
        width: 0,
        length: 0,
        footprint_width: 0,
        footprint_length: 0,
        block_walk: false,
        block_range: false,
        active: false,
        animation: 0,
        map_function: 0,
        map_scene: 0,
        force_approach: 0,
    };
    let gi = GroundItemView {
        def: item_def(),
        count: 0,
        actions: Vec::new(),
        tile,
        distance: 0,
    };
    let item = ItemView {
        def: item_def(),
        container: ItemContainer::Inventory,
        action_family: ItemActionFamily::Held,
        slot: 0,
        count: 1,
        actions: Vec::new(),
        component_id: 0,
    };

    let targets = [
        OpTarget::Npc(&npc),
        OpTarget::Player(&player),
        OpTarget::Loc(&loc),
        OpTarget::GroundItem(&gi),
        OpTarget::Item(&item),
    ];
    let distinct = targets.iter().map(discriminant).collect::<HashSet<_>>();
    assert_eq!(
        distinct.len(),
        targets.len(),
        "OpTarget discriminants collide"
    );

    let commands = [
        WireCommand::Op {
            target: OpTarget::Npc(&npc),
            operation: 1,
        },
        WireCommand::UseItem {
            select: &item,
            target: OpTarget::Loc(&loc),
        },
        WireCommand::UseWidget {
            component_id: 12,
            target: OpTarget::Item(&item),
        },
        WireCommand::Button {
            component_id: 13,
            button_type: 14,
        },
        WireCommand::Continue { component_id: 15 },
        WireCommand::Close,
        WireCommand::Count { value: 16 },
        WireCommand::Walk { tile },
        WireCommand::WalkNearest { tile },
        WireCommand::SideTab { tab: 17 },
        WireCommand::Login {
            username: "u".into(),
            password: "p".into(),
        },
        WireCommand::ClearLocalModal { component_id: 18 },
    ];
    let distinct = commands.iter().map(discriminant).collect::<HashSet<_>>();
    assert_eq!(
        distinct.len(),
        commands.len(),
        "WireCommand discriminants collide"
    );

    let reasons = [
        SendReason::NotAttached,
        SendReason::NotIngame,
        SendReason::SceneUnavailable,
        SendReason::OffScene,
        SendReason::LevelMismatch,
        SendReason::StaleTarget,
        SendReason::InvalidAction,
        SendReason::UnsupportedTarget,
        SendReason::ComponentNotVisible,
        SendReason::ClientSideOnly,
        SendReason::TargetMaskMismatch,
        SendReason::CountDialogOpen,
        SendReason::NoCountDialog,
        SendReason::InvalidCount,
        SendReason::NoModalOpen,
        SendReason::NoContinue,
        SendReason::NoChoice,
        SendReason::Unreachable,
        SendReason::InvalidTab,
        SendReason::AlreadyIngame,
        SendReason::DriverRejected,
        SendReason::AmbiguousShopName,
    ];
    let distinct = reasons.iter().map(discriminant).collect::<HashSet<_>>();
    assert_eq!(
        distinct.len(),
        reasons.len(),
        "SendReason discriminants collide"
    );

    match (SendResult::Sent {
        tick: 7,
        command: WireCommand::Close,
    }) {
        SendResult::Sent { tick, command } => {
            assert_eq!(tick, 7);
            assert!(matches!(command, WireCommand::Close));
        }
        SendResult::Refused { .. } => panic!("Sent refused"),
    }
    match (SendResult::Refused {
        tick: 8,
        reason: SendReason::Unreachable,
    }) {
        SendResult::Refused { tick, reason } => {
            assert_eq!(tick, 8);
            assert_eq!(reason, SendReason::Unreachable);
        }
        SendResult::Sent { .. } => panic!("Refused sent"),
    }
}

fn item_def() -> ItemDefView {
    ItemDefView {
        id: 0,
        name: None,
        stackable: false,
        members: false,
        base_value: 0,
        noted: false,
        certificate_link: -1,
        certificate_template: -1,
    }
}

// ---- Task 9: Interactions orchestration (ActionResolution/TargetIdentity) ----

/// A planted client attached to a local socket pair (the snapshot.rs
/// pattern): the bound listener plus connected `ClientStream` mark the
/// slot attached, with the scene ready (`ingame && scene_state == 2`).
struct Scene {
    _listener: std::net::TcpListener,
    client: Client,
}

fn configured_client() -> Client {
    configured_client_revision(ClientRevision::R274)
}

fn configured_client_revision(revision: ClientRevision) -> Client {
    let mut c = Client::new_with_revision(cfg(), revision);
    c.ingame = true;
    c.scene_state = SCENE_READY;
    c.map_build_base_x = 3200;
    c.map_build_base_z = 3200;
    c
}

#[cfg(feature = "embedded-game-data")]
#[test]
fn builtin_gatherer_knife_dispatch_refuses_non_knife_request_with_invalid_shape() {
    if api::test_support::local_asset_path(
        "",
        concat!(env!("CARGO_MANIFEST_DIR"), "/data/game-data/289.json"),
        "revision 289 game data for built-in Gatherer Knife dispatch test",
    )
    .is_none()
    {
        return;
    }
    use api::interact::server_ordered::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[derive(Default)]
    struct Observer(AtomicU64);
    impl client::io::PacketObserver for Observer {
        fn packet_body_length(&self, opcode: u8) -> i16 {
            i16::try_from(
                api::prot::packet_metadata(ClientRevision::R289, opcode)
                    .unwrap()
                    .length,
            )
            .unwrap()
        }
        fn packet_committed(&self, _: u8, _: usize) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
        fn committed_packet_count(&self) -> Option<u64> {
            Some(self.0.load(Ordering::Relaxed))
        }
    }

    let selected = api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap();
    let catalog = selected.server_ordered_catalog().unwrap();
    let request = ServerOrderedRequest::CloseModal {
        expected_root: ExpectedModalRoot::Bank,
        reason: CloseModalReason::TerminalBankExit,
    };
    // The same valid content request passes through generic dispatch. Only the
    // built-in KnifeArm entry point must reject it, before changing the cipher.
    for builtin in [false, true] {
        let mut scene = scene_revision(ClientRevision::R289);
        let client = &mut scene.client;
        let seed = [17, 29, 41, 53];
        client.out.set_observer(Some(Arc::new(Observer::default())));
        client.out.random = Some(Isaac::new(&seed));
        client.gens.player_info = 1;
        let mut snapshot = GameSnapshot::new();
        snapshot.rebuild(client);
        let mut input = ServerOrderedInputState::default();
        input.observe_tick(1);
        let mut authority = || Ok(());
        let context = ServerOrderedDispatchContext {
            request_id: 1,
            dispatch_tick: 1,
            input: input.snapshot(),
            debug: None,
            authority: &mut authority,
        };
        let receipt = if builtin {
            ServerOrderedInputs::dispatch_builtin_gatherer_knife(
                catalog,
                ClientRevision::R289,
                &snapshot,
                client,
                &request,
                context,
            )
        } else {
            ServerOrderedInputs::dispatch(
                catalog,
                ClientRevision::R289,
                &snapshot,
                client,
                &request,
                context,
            )
        };
        if builtin {
            assert_eq!(receipt.terminal, Some(ServerOrderedError::InvalidShape));
            assert_eq!((receipt.dispatched_prefix, receipt.wire_events), (0, 0));
            assert_eq!(client.out.pos, 0);
            let mut actual = client.out.random.clone().unwrap();
            let mut expected = Isaac::new(&seed);
            for _ in 0..16 {
                assert_eq!(actual.next_int(), expected.next_int());
            }
        } else {
            assert_eq!(receipt.terminal, None);
            assert_eq!((receipt.dispatched_prefix, receipt.wire_events), (1, 1));
            assert_eq!(client.out.pos, 1);
        }
    }
}

fn scene() -> Scene {
    scene_revision(ClientRevision::R274)
}

fn scene_revision(revision: ClientRevision) -> Scene {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let stream =
        client::io::ClientStream::connect(&addr.ip().to_string(), addr.port()).expect("connect");
    let mut c = configured_client_revision(revision);
    c.stream = Some(stream);
    Scene {
        _listener: listener,
        client: c,
    }
}

/// Bump every gen and rebuild every family into a fresh snapshot.
fn rebuild(c: &mut Client) -> GameSnapshot {
    c.bump_gens(ServerProt::REBUILD_NORMAL);
    let mut snap = GameSnapshot::new();
    snap.rebuild(c);
    snap
}

fn set_iface(c: &mut Client, id: usize, com: IfType) {
    c.set_iface(id, com);
}

fn set_iface_mut(c: &mut Client, id: usize, m: IfTypeMut) {
    c.set_iface_mut(id, m);
}

/// Plant an npc type whose menu ops the snapshot's npc view carries.
fn plant_npc_type(c: &mut Client, id: i32, name: &str, ops: &[&str]) {
    let cache = Arc::get_mut(&mut c.cache).expect("sole cache owner");
    while cache.npcs.len() <= id as usize {
        cache.npcs.push(NpcType::default());
    }
    cache.npcs[id as usize] = NpcType {
        id,
        name: name.into(),
        op: ops.iter().map(|s| Some((*s).to_string())).collect(),
        ..Default::default()
    };
}

/// Plant one live npc at `slot` (pixel (50, 50) * 128 → world tile
/// (3250, 3250)).
fn plant_npc(c: &mut Client, slot: usize, id: i32) {
    let mut npc = ClientNpc::default();
    npc.entity.x = 50 * 128;
    npc.entity.z = 50 * 128;
    npc.r#type = Some(id as usize);
    c.npc[slot] = Some(Box::new(npc));
    c.npc_ids = vec![slot as i32];
    c.npc_count = 1;
}

/// The inventory tab (side tab 3) holding one item (stored id 4 → obj 3).
fn plant_inventory(c: &mut Client) {
    set_iface(
        c,
        500,
        IfType {
            id: 500,
            r#type: ComponentType::TYPE_INV,
            obj_ops: true,
            ..Default::default()
        },
    );
    set_iface_mut(
        c,
        500,
        IfTypeMut {
            link_obj_type: Some(vec![4, 0]),
            link_obj_number: Some(vec![1, 0]),
            ..Default::default()
        },
    );
    c.side_icon[3] = 500;
}

/// A main modal (root 100) with a BUTTON_TARGET widget (101, npc mask),
/// a plain BUTTON_OK (102), a client-code BUTTON_OK (103) and a
/// player-only-mask target widget (104).
fn plant_modal(c: &mut Client) {
    set_iface(
        c,
        100,
        IfType {
            id: 100,
            layer_id: 100,
            r#type: ComponentType::TYPE_LAYER,
            children: Some(vec![101, 102, 103, 104]),
            ..Default::default()
        },
    );
    set_iface(
        c,
        101,
        IfType {
            id: 101,
            layer_id: 100,
            r#type: ComponentType::TYPE_TEXT,
            target_mask: 0x2,
            ..Default::default()
        },
    );
    set_iface_mut(
        c,
        101,
        IfTypeMut {
            button_type: ButtonType::BUTTON_TARGET,
            ..Default::default()
        },
    );
    set_iface(
        c,
        102,
        IfType {
            id: 102,
            layer_id: 100,
            r#type: ComponentType::TYPE_TEXT,
            ..Default::default()
        },
    );
    set_iface_mut(
        c,
        102,
        IfTypeMut {
            button_type: ButtonType::BUTTON_OK,
            ..Default::default()
        },
    );
    set_iface(
        c,
        103,
        IfType {
            id: 103,
            layer_id: 100,
            r#type: ComponentType::TYPE_TEXT,
            client_code: 205,
            ..Default::default()
        },
    );
    set_iface_mut(
        c,
        103,
        IfTypeMut {
            button_type: ButtonType::BUTTON_OK,
            ..Default::default()
        },
    );
    set_iface(
        c,
        104,
        IfType {
            id: 104,
            layer_id: 100,
            r#type: ComponentType::TYPE_TEXT,
            target_mask: 0x8,
            ..Default::default()
        },
    );
    set_iface_mut(
        c,
        104,
        IfTypeMut {
            button_type: ButtonType::BUTTON_TARGET,
            ..Default::default()
        },
    );
    c.main_modal_id = 100;
}

/// The player-controls overlay (root 0): children 3/4 = retaliate
/// on/off, 5/6 = run off/on (the `controls_pair` indices).
fn plant_controls(c: &mut Client) {
    set_iface(
        c,
        0,
        IfType {
            id: 0,
            r#type: ComponentType::TYPE_LAYER,
            children: Some(vec![1, 2, 3, 4, 5, 6]),
            ..Default::default()
        },
    );
    set_iface(
        c,
        1,
        IfType {
            id: 1,
            r#type: ComponentType::TYPE_TEXT,
            ..Default::default()
        },
    );
    set_iface_mut(
        c,
        1,
        IfTypeMut {
            text: "Player controls".into(),
            ..Default::default()
        },
    );
    set_iface(
        c,
        2,
        IfType {
            id: 2,
            r#type: ComponentType::TYPE_TEXT,
            ..Default::default()
        },
    );
    set_iface_mut(
        c,
        2,
        IfTypeMut {
            text: "Auto retaliate".into(),
            ..Default::default()
        },
    );
    for id in 3..=6 {
        set_iface(
            c,
            id,
            IfType {
                id: id as i32,
                r#type: ComponentType::TYPE_TEXT,
                ..Default::default()
            },
        );
        set_iface_mut(
            c,
            id,
            IfTypeMut {
                button_type: ButtonType::BUTTON_TOGGLE,
                ..Default::default()
            },
        );
    }
    c.side_icon[0] = 0;
}

fn fixture_npc(actions: &[&str]) -> NpcView {
    NpcView {
        index: 7,
        r#type: Some(9),
        name: Some("Goblin".into()),
        actions: actions.iter().map(|s| Some((*s).to_string())).collect(),
        tile: WorldTile {
            x: 3250,
            z: 3250,
            level: 0,
        },
        distance: 5,
        animation: 0,
        animation_frame: 0,
        pose_animation: 0,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: 0,
        health: 7,
        total_health: 7,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: false,
        level: 2,
        size: 1,
        network: WorldTile {
            x: 3250,
            z: 3250,
            level: 0,
        },
        x: 0,
        z: 0,
        yaw: 0,
    }
}

/// `operation_of` scans the target's labels in menu order (trimmed,
/// case-insensitive), skipping empty and "hidden" slots, capped at
/// `MAX_OPERATIONS`.
#[test]
fn operation_of_matches_label_case_insensitively_skipping_hidden() {
    let npc = fixture_npc(&["Attack", "  Hidden ", "", "Pickpocket", "Examine", "Sixth"]);
    let target = OpTarget::Npc(&npc);

    assert_eq!(operation_of(&target, "Attack"), Some(1));
    assert_eq!(
        operation_of(&target, "  attack  "),
        Some(1),
        "trimmed case-insensitive"
    );
    assert_eq!(
        operation_of(&target, "Pickpocket"),
        Some(4),
        "hidden/empty slots are skipped"
    );
    assert_eq!(operation_of(&target, "Examine"), Some(5));
    assert_eq!(
        operation_of(&target, "Sixth"),
        None,
        "beyond MAX_OPERATIONS"
    );
    assert_eq!(operation_of(&target, "Nope"), None);
    assert_eq!(MAX_OPERATIONS, 5);
}

/// `offers_operation` accepts only the 1..=MAX_OPERATIONS range with a
/// usable action in that slot.
#[test]
fn offers_operation_guards_range_and_usable_slots() {
    let npc = fixture_npc(&["Attack", "hidden", "Examine"]);
    let target = OpTarget::Npc(&npc);
    assert!(offers_operation(&target, 1));
    assert!(!offers_operation(&target, 2), "hidden slot");
    assert!(offers_operation(&target, 3));
    assert!(!offers_operation(&target, 4), "no fourth action");
    assert!(!offers_operation(&target, 0), "operations are 1-based");
    assert!(!offers_operation(&target, 6), "past MAX_OPERATIONS");
}

/// Recording driver + planted snapshot: walk to a same-level in-scene
/// tile sends a `Walk` through `try_move`; an off-scene tile is refused
/// with `OffScene` before the driver sees it.
#[test]
fn interactions_walk_refuses_off_scene_and_sends_when_ok() {
    let mut s = scene();
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder {
        route: Some((50, 50)),
        base: (3200, 3200),
        ..Recorder::default()
    };
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.walk(WorldTile {
            x: 3210,
            z: 3212,
            level: 0,
        }) {
            SendResult::Sent { tick, command } => {
                assert_eq!(tick, snap.tick() as u64);
                assert!(matches!(
                    command,
                    WireCommand::Walk { tile } if tile == WorldTile { x: 3210, z: 3212, level: 0 }
                ));
            }
            SendResult::Refused { reason, .. } => panic!("in-scene walk refused: {reason:?}"),
        }
        match ix.walk(WorldTile {
            x: 3500,
            z: 3212,
            level: 0,
        }) {
            SendResult::Refused { tick, reason } => {
                assert_eq!(tick, snap.tick() as u64);
                assert_eq!(reason, SendReason::OffScene);
            }
            SendResult::Sent { .. } => panic!("off-scene walk sent"),
        }
    }
    assert_eq!(rec.moves, vec![(50, 50, 10, 12, false, 0, 0, 0, 0, 0, 0)]);
}

/// `interact` resolves a label (and a raw operation) to an op number,
/// then dispatches the matching `MiniMenuAction` opcode through
/// `set_menu`/`do_action` with the npc slot as menu param `a`.
#[test]
fn interact_dispatches_npc_op_through_menu() {
    let mut s = scene();
    plant_npc_type(
        &mut s.client,
        9,
        "Goblin",
        &["Attack", "Pickpocket", "Examine"],
    );
    plant_npc(&mut s.client, 7, 9);
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.interact(
            OpTarget::Npc(&snap.npcs()[0]),
            ActionSpec::Label("Pickpocket".into()),
        ) {
            SendResult::Sent { tick, command } => {
                assert_eq!(tick, snap.tick() as u64);
                assert!(matches!(command, WireCommand::Op { operation: 2, .. }));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
        match ix.interact(OpTarget::Npc(&snap.npcs()[0]), ActionSpec::Operation(1)) {
            SendResult::Sent { command, .. } => {
                assert!(matches!(command, WireCommand::Op { operation: 1, .. }));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
    }
    assert_eq!(rec.actions, vec![0, 0]);
    assert_eq!(
        rec.menus,
        vec![
            (0, MiniMenuAction::OP_NPC2, 7, 0, 0),
            (0, MiniMenuAction::OP_NPC1, 7, 0, 0),
        ]
    );
}

/// A loc target dispatches through the scene coords with the packed
/// typecode as menu param `a` (the `interact_with_loc` contract).
#[test]
fn interact_dispatches_loc_op_through_scene_coords() {
    let mut s = scene();
    let typecode = 0x4000_0000 + (1 << 14) + 3 + (4 << 7);
    s.client
        .world
        .set_wall(0, 3, 4, 0, 0, 0, typecode, 1 << 6, 0, 0, 0, 0);
    let loc_id = (typecode >> 14) & 0x7fff;
    {
        let cache = Arc::get_mut(&mut s.client.cache).expect("sole cache owner");
        while cache.locs.len() <= loc_id as usize {
            cache.locs.push(LocType::default());
        }
        cache.locs[loc_id as usize] = LocType {
            id: loc_id,
            name: "Door".into(),
            op: vec![Some("Open".into()), None, None, None, None],
            ..Default::default()
        };
    }
    let snap = rebuild(&mut s.client);
    let loc = &snap.locs()[0];
    assert_eq!(
        loc.tile,
        WorldTile {
            x: 3203,
            z: 3204,
            level: 0
        }
    );
    let mut rec = Recorder {
        base: (3200, 3200),
        ..Recorder::default()
    };
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.interact(OpTarget::Loc(loc), ActionSpec::Label("Open".into())) {
            SendResult::Sent { command, .. } => {
                assert!(matches!(command, WireCommand::Op { operation: 1, .. }));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
    }
    assert_eq!(rec.actions, vec![0]);
    assert_eq!(
        rec.menus,
        vec![(0, MiniMenuAction::OP_LOC1, typecode, 3, 4)]
    );
}

/// Nearest scene loc with `Use-quickly` on the player's plane. A closer
/// loc with `Bank`, a Banker NPC Talk-to, and a Use-quickly on another
/// plane are never chosen. None on the plane refuses closed.
#[test]
fn open_nearest_booth_clicks_use_quickly_on_the_same_plane() {
    let mut s = scene();
    s.client.local_player = Some(ClientPlayer::at(5, 5));
    let blocked_id = 2216;
    let near_id = 2213;
    let far_id = 2214;
    let bank_id = 2215;
    let blocked_tc = 0x4000_0000 + (blocked_id << 14) + 1 + (2 << 7);
    let near_tc = 0x4000_0000 + (near_id << 14) + 1 + (2 << 7);
    let far_tc = 0x4000_0000 + (far_id << 14) + 1 + (2 << 7);
    let bank_tc = 0x4000_0000 + (bank_id << 14) + 1 + (2 << 7);
    s.client
        .world
        .set_decor(0, 5, 6, 0, 0, 0, blocked_tc, 0, 0, 0, 0, 0, 0, 0);
    s.client
        .world
        .set_wall(0, 6, 5, 0, 0, 0, near_tc, 10, 0, 0, 0, 0);
    s.client
        .world
        .set_wall(0, 20, 5, 0, 0, 0, far_tc, 10, 0, 0, 0, 0);
    s.client
        .world
        .set_wall(0, 5, 6, 0, 0, 0, bank_tc, 10, 0, 0, 0, 0);
    {
        let cache = Arc::get_mut(&mut s.client.cache).expect("sole cache owner");
        while cache.locs.len() <= blocked_id as usize {
            cache.locs.push(LocType::default());
        }
        cache.locs[blocked_id as usize] = LocType {
            id: blocked_id,
            name: "Bank booth".into(),
            op: vec![None, Some("Use-quickly".into()), None, None, None],
            forceapproach: 4,
            ..Default::default()
        };
        cache.locs[near_id as usize] = LocType {
            id: near_id,
            name: "Bank booth".into(),
            op: vec![None, Some("Use-quickly".into()), None, None, None],
            ..Default::default()
        };
        cache.locs[far_id as usize] = LocType {
            id: far_id,
            name: "Bank booth".into(),
            op: vec![None, Some("Use-quickly".into()), None, None, None],
            ..Default::default()
        };
        cache.locs[bank_id as usize] = LocType {
            id: bank_id,
            name: "Bank booth".into(),
            op: vec![Some("Bank".into()), None, None, None, None],
            ..Default::default()
        };
    }
    plant_npc_type(&mut s.client, 494, "Banker", &["Talk-to", "Bank"]);
    plant_npc(&mut s.client, 2, 494);
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder {
        base: (3200, 3200),
        ..Recorder::default()
    };
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.open_nearest_booth() {
            SendResult::Sent { command, .. } => {
                assert!(matches!(command, WireCommand::Op { operation: 2, .. }));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
    }
    assert_eq!(
        rec.menus,
        vec![(0, MiniMenuAction::OP_LOC2, near_tc, 6, 5)],
        "nearest ready Use-quickly tie on the same plane, never blocked face / Bank / Talk-to"
    );

    let mut exact = Recorder {
        base: (3200, 3200),
        ..Recorder::default()
    };
    {
        let mut ix = Interactions::new(&snap, &mut exact);
        assert!(matches!(
            ix.open_booth_at(
                WorldTile {
                    x: 3206,
                    z: 3205,
                    level: 0,
                },
                near_id
            ),
            SendResult::Sent { .. }
        ));
        assert!(matches!(
            ix.open_booth_at(
                WorldTile {
                    x: 3206,
                    z: 3205,
                    level: 0,
                },
                near_id + 1
            ),
            SendResult::Refused {
                reason: SendReason::StaleTarget,
                ..
            }
        ));
        assert!(matches!(
            ix.open_booth_at(
                WorldTile {
                    x: 3205,
                    z: 3206,
                    level: 0,
                },
                blocked_id
            ),
            SendResult::Refused {
                reason: SendReason::Unreachable,
                ..
            }
        ));
        assert!(matches!(
            ix.open_booth_at(
                WorldTile {
                    x: 3205,
                    z: 3206,
                    level: 0,
                },
                near_id
            ),
            SendResult::Refused {
                reason: SendReason::StaleTarget,
                ..
            }
        ));
        assert!(matches!(
            ix.open_named_booth_at(
                WorldTile {
                    x: 3205,
                    z: 3206,
                    level: 0,
                },
                bank_id,
                "Bank booth",
                "Bank"
            ),
            SendResult::Sent { .. }
        ));
        assert!(matches!(
            ix.open_named_booth_at(
                WorldTile {
                    x: 3205,
                    z: 3206,
                    level: 0,
                },
                bank_id,
                "Bank booth",
                "Use-quickly"
            ),
            SendResult::Refused {
                reason: SendReason::StaleTarget,
                ..
            }
        ));
        assert!(matches!(
            ix.open_named_booth_at(
                WorldTile {
                    x: 3205,
                    z: 3206,
                    level: 0,
                },
                bank_id,
                "Wrong chest",
                "Bank"
            ),
            SendResult::Refused {
                reason: SendReason::StaleTarget,
                ..
            }
        ));
    }
    assert_eq!(
        exact.menus,
        vec![
            (0, MiniMenuAction::OP_LOC2, near_tc, 6, 5),
            (0, MiniMenuAction::OP_LOC1, bank_tc, 5, 6),
        ],
        "exact default and named access never retarget to another loc or op"
    );

    let mut s = scene();
    s.client.local_player = Some(ClientPlayer::at(5, 5));
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.open_nearest_booth(),
            SendResult::Refused {
                reason: SendReason::StaleTarget,
                ..
            }
        ));
    }
    assert!(rec.actions.is_empty(), "none on the plane fails closed");
}

/// Out of reach: refuse Unreachable instead of Use-quickly or a signum walk.
#[test]
fn open_nearest_booth_refuses_when_not_operable() {
    let mut s = scene();
    s.client.local_player = Some(ClientPlayer::at(5, 5));
    let booth_id = 2213;
    let far_tc = 0x4000_0000 + (booth_id << 14) + 1 + (2 << 7);
    s.client
        .world
        .set_wall(0, 20, 5, 0, 0, 0, far_tc, 10, 0, 0, 0, 0);
    {
        let cache = Arc::get_mut(&mut s.client.cache).expect("sole cache owner");
        while cache.locs.len() <= booth_id as usize {
            cache.locs.push(LocType::default());
        }
        cache.locs[booth_id as usize] = LocType {
            id: booth_id,
            name: "Bank booth".into(),
            op: vec![None, Some("Use-quickly".into()), None, None, None],
            ..Default::default()
        };
    }
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder {
        base: (3200, 3200),
        route: Some((5, 5)),
        ..Recorder::default()
    };
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.open_nearest_booth() {
            SendResult::Refused {
                reason: SendReason::Unreachable,
                ..
            } => {}
            other => panic!("far booth must refuse Unreachable, got {other:?}"),
        }
    }
    assert!(
        rec.menus.is_empty(),
        "must not Use-quickly from 15 tiles away: menus={:?}",
        rec.menus
    );
    assert!(
        rec.moves.is_empty(),
        "API OpenBooth is op-only and must not walk"
    );
}

/// Diagonal Chebyshev-1 is not test_loc ready: refuse, no walk, no OPLOC.
#[test]
fn open_named_booth_diagonal_is_unreachable() {
    let mut s = scene();
    s.client.local_player = Some(ClientPlayer::at(5, 5));
    let booth_id = 2213;
    let tc = 0x4000_0000 + (booth_id << 14) + 1 + (2 << 7);
    s.client
        .world
        .set_wall(0, 6, 6, 0, 0, 0, tc, 10, 0, 0, 0, 0);
    {
        let cache = Arc::get_mut(&mut s.client.cache).expect("sole cache owner");
        while cache.locs.len() <= booth_id as usize {
            cache.locs.push(LocType::default());
        }
        cache.locs[booth_id as usize] = LocType {
            id: booth_id,
            name: "Bank booth".into(),
            op: vec![None, Some("Use-quickly".into()), None, None, None],
            ..Default::default()
        };
    }
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder {
        base: (3200, 3200),
        ..Recorder::default()
    };
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.open_named_booth_at(
                WorldTile {
                    x: 3206,
                    z: 3206,
                    level: 0,
                },
                booth_id,
                "Bank booth",
                "Use-quickly"
            ),
            SendResult::Refused {
                reason: SendReason::Unreachable,
                ..
            }
        ));
    }
    assert!(rec.menus.is_empty());
    assert!(rec.moves.is_empty());
}

/// A ground-item target dispatches through the scene coords with the obj
/// id as menu param `a`.
#[test]
fn interact_dispatches_ground_item_op_through_scene_coords() {
    let mut s = scene();
    let bones_id = {
        let cache = Arc::get_mut(&mut s.client.cache).expect("sole cache owner");
        let id = cache.objs.len() as i32;
        cache.objs.push(ObjType {
            id,
            name: "Bones".into(),
            op: [Some("Take".into()), None, None, None, None],
            ..Default::default()
        });
        id
    };
    let mut list = LinkList::new();
    list.push(ClientObj::new(bones_id, 2));
    s.client.ground_obj[0][10][12] = Some(Box::new(list));
    let snap = rebuild(&mut s.client);
    let gi = &snap.ground_items()[0];
    assert_eq!(
        gi.tile,
        WorldTile {
            x: 3210,
            z: 3212,
            level: 0
        }
    );
    let mut rec = Recorder {
        base: (3200, 3200),
        ..Recorder::default()
    };
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.interact(OpTarget::GroundItem(gi), ActionSpec::Label("Take".into())) {
            SendResult::Sent { command, .. } => {
                assert!(matches!(command, WireCommand::Op { operation: 1, .. }));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
    }
    assert_eq!(rec.actions, vec![0]);
    assert_eq!(
        rec.menus,
        vec![(0, MiniMenuAction::OP_OBJ1, bones_id, 10, 12)]
    );
}

/// `use_item_on` first arms the held item (`USEHELD_START`) then aims the
/// target kind (`USEHELD_ONNPC`), both through `set_menu`/`do_action`.
#[test]
fn use_item_on_selects_held_item_then_aims_target() {
    let mut s = scene();
    plant_npc_type(&mut s.client, 9, "Goblin", &["Attack"]);
    plant_npc(&mut s.client, 7, 9);
    plant_inventory(&mut s.client);
    let snap = rebuild(&mut s.client);
    assert_eq!(snap.inventory()[0].def.id, 3);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.use_item_on(&snap.inventory()[0], OpTarget::Npc(&snap.npcs()[0])) {
            SendResult::Sent { tick, command } => {
                assert_eq!(tick, snap.tick() as u64);
                assert!(matches!(command, WireCommand::UseItem { .. }));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
    }
    assert_eq!(rec.actions, vec![0, 0]);
    assert_eq!(
        rec.menus,
        vec![
            (0, MiniMenuAction::USEHELD_START, 3, 0, 500),
            (0, MiniMenuAction::USEHELD_ONNPC, 7, 0, 0),
        ]
    );
}

/// `Interactions::wear` resolves the held item by obj id and dispatches
/// its Wear op (or Wield for weapons) — the BankBudget session's arm.
#[test]
fn wear_dispatches_the_held_wear_op() {
    let mut s = scene();
    plant_inventory(&mut s.client);
    {
        let cache = Arc::get_mut(&mut s.client.cache).expect("sole cache owner");
        cache.objs.resize(4, ObjType::default());
        cache.objs[3] = ObjType {
            id: 3,
            iop: [Some("Wear".into()), None, None, None, None],
            ..Default::default()
        };
    }
    let snap = rebuild(&mut s.client);
    assert_eq!(snap.inventory()[0].def.id, 3);
    assert_eq!(snap.inventory()[0].actions[0].as_deref(), Some("Wear"));
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.wear(3) {
            SendResult::Sent { tick, command } => {
                assert_eq!(tick, snap.tick() as u64);
                assert!(matches!(command, WireCommand::Op { operation: 1, .. }));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
    }
    assert_eq!(rec.actions, vec![0]);
    assert_eq!(
        rec.menus,
        vec![(0, MiniMenuAction::OP_HELD1, 3, 0, 500)],
        "OP_HELD1 at the held item id/slot/component"
    );
}

/// Two pack slots hold the same obj; `wear_at` acts on the requested slot
/// and refuses one the pack does not hold.
#[test]
fn wear_at_selects_the_requested_pack_slot() {
    let mut s = scene();
    plant_inventory(&mut s.client);
    {
        let cache = Arc::get_mut(&mut s.client.cache).expect("sole cache owner");
        cache.objs.resize(4, ObjType::default());
        cache.objs[3] = ObjType {
            id: 3,
            iop: [Some("Wear".into()), None, None, None, None],
            ..Default::default()
        };
    }
    set_iface_mut(
        &mut s.client,
        500,
        IfTypeMut {
            link_obj_type: Some(vec![4, 4]),
            link_obj_number: Some(vec![1, 1]),
            ..Default::default()
        },
    );
    let snap = rebuild(&mut s.client);
    assert_eq!(snap.inventory().len(), 2);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(ix.wear_at(3, Some(1)), SendResult::Sent { .. }));
        assert!(matches!(
            ix.wear_at(3, Some(5)),
            SendResult::Refused {
                reason: SendReason::StaleTarget,
                ..
            }
        ));
    }
    assert_eq!(
        rec.menus,
        vec![(0, MiniMenuAction::OP_HELD1, 3, 1, 500)],
        "the requested pack slot, never the first row with that id"
    );
    assert_eq!(rec.actions, vec![0]);
}

/// Weapons menu their op as Wield; `wear` accepts that label too.
#[test]
fn wear_accepts_a_wield_weapon_menu() {
    let mut s = scene();
    plant_inventory(&mut s.client);
    {
        let cache = Arc::get_mut(&mut s.client.cache).expect("sole cache owner");
        cache.objs.resize(4, ObjType::default());
        cache.objs[3] = ObjType {
            id: 3,
            iop: [Some("Wield".into()), None, None, None, None],
            ..Default::default()
        };
    }
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(ix.wear(3), SendResult::Sent { .. }));
    }
    assert_eq!(
        rec.menus,
        vec![(0, MiniMenuAction::OP_HELD1, 3, 0, 500)],
        "a Wield weapon wears through the same op"
    );
}

/// `wear` fails closed: a non-wearable item (no Wear/Wield slot) is
/// `InvalidAction`, and an item that is not held is `StaleTarget`.
#[test]
fn wear_refuses_non_wearable_and_missing_items() {
    let mut s = scene();
    plant_inventory(&mut s.client); // no iop: only a Drop slot
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.wear(3),
            SendResult::Refused {
                reason: SendReason::InvalidAction,
                ..
            }
        ));
        assert!(matches!(
            ix.wear(999),
            SendResult::Refused {
                reason: SendReason::StaleTarget,
                ..
            }
        ));
    }
    assert!(rec.actions.is_empty(), "nothing sent");
    assert!(rec.menus.is_empty());
}

/// The worn-items tab (side tab 4): a layer (710) wrapping the worn
/// TYPE_INV component (711) whose own `iop` is `ops`, with obj 5 (stored
/// 6) worn in slot 3.
fn plant_worn(c: &mut Client, ops: [Option<String>; 5]) {
    set_iface(
        c,
        710,
        IfType {
            id: 710,
            layer_id: 710,
            r#type: ComponentType::TYPE_LAYER,
            children: Some(vec![711]),
            ..Default::default()
        },
    );
    set_iface(
        c,
        711,
        IfType {
            id: 711,
            layer_id: 710,
            r#type: ComponentType::TYPE_INV,
            iop: ops,
            ..Default::default()
        },
    );
    set_iface_mut(
        c,
        711,
        IfTypeMut {
            link_obj_type: Some(vec![0, 0, 0, 6]),
            link_obj_number: Some(vec![0, 0, 0, 1]),
            ..Default::default()
        },
    );
    c.side_icon[4] = 710;
}

/// `unequip` sends the worn component's `Remove` op — INV_BUTTON at the
/// worn row's id/slot/component, never the obj's held ops (whose menu is
/// Wear). An item that is held but not worn is `StaleTarget`, and `wear`
/// on that held item still sends its held Wear op.
#[test]
fn unequip_sends_remove_on_the_worn_component_row() {
    let mut s = scene();
    plant_inventory(&mut s.client); // obj 3 held in inv slot 0
    plant_worn(
        &mut s.client,
        [
            Some("Operate".into()),
            Some("Remove".into()),
            None,
            None,
            None,
        ],
    );
    {
        let cache = Arc::get_mut(&mut s.client.cache).expect("sole cache owner");
        cache.objs.resize(6, ObjType::default());
        cache.objs[3] = ObjType {
            id: 3,
            iop: [Some("Wear".into()), None, None, None, None],
            ..Default::default()
        };
        cache.objs[5] = ObjType {
            id: 5,
            iop: [Some("Wear".into()), None, None, None, None],
            ..Default::default()
        };
    }
    let snap = rebuild(&mut s.client);
    let worn = snap.equipment();
    assert_eq!(worn.len(), 1);
    assert_eq!(
        (worn[0].def.id, worn[0].slot, worn[0].component_id),
        (5, 3, 711)
    );
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.unequip(5) {
            SendResult::Sent { tick, command } => {
                assert_eq!(tick, snap.tick() as u64);
                assert!(matches!(command, WireCommand::Op { operation: 2, .. }));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
        assert!(
            matches!(
                ix.unequip(3),
                SendResult::Refused {
                    reason: SendReason::StaleTarget,
                    ..
                }
            ),
            "a held item that is not worn is stale"
        );
        assert!(matches!(ix.wear(3), SendResult::Sent { .. }));
    }
    assert_eq!(rec.actions, vec![0, 0]);
    assert_eq!(
        rec.menus,
        vec![
            (0, MiniMenuAction::INV_BUTTON2, 5, 3, 711),
            (0, MiniMenuAction::OP_HELD1, 3, 0, 500),
        ],
        "Remove is INV_BUTTON2 on the worn row; Wear stays OP_HELD1 on the held row"
    );
}

/// A worn row whose component menu has no Remove slot is `InvalidAction`
/// and sends nothing.
#[test]
fn unequip_refuses_a_worn_row_without_remove() {
    let mut s = scene();
    plant_worn(&mut s.client, [None, None, None, None, None]);
    let snap = rebuild(&mut s.client);
    assert_eq!(snap.equipment().len(), 1);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.unequip(5),
            SendResult::Refused {
                reason: SendReason::InvalidAction,
                ..
            }
        ));
    }
    assert!(rec.actions.is_empty(), "nothing sent");
    assert!(rec.menus.is_empty());
}

/// `press` dispatches a BUTTON_OK through IF_BUTTON and refuses the
/// target-verb and client-code arms before the driver sees them.
#[test]
fn press_dispatches_button_and_refuses_target_client_side_only() {
    let mut s = scene();
    plant_modal(&mut s.client);
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        let widget_ok = snap
            .widgets()
            .iter()
            .find(|w| w.component_id == 102)
            .unwrap();
        match ix.press(widget_ok) {
            SendResult::Sent { tick, command } => {
                assert_eq!(tick, snap.tick() as u64);
                assert!(matches!(
                    command,
                    WireCommand::Button {
                        component_id: 102,
                        button_type: 1
                    }
                ));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
        let widget_target = snap
            .widgets()
            .iter()
            .find(|w| w.component_id == 101)
            .unwrap();
        assert!(matches!(
            ix.press(widget_target),
            SendResult::Refused {
                reason: SendReason::InvalidAction,
                ..
            }
        ));
        let widget_code = snap
            .widgets()
            .iter()
            .find(|w| w.component_id == 103)
            .unwrap();
        assert!(matches!(
            ix.press(widget_code),
            SendResult::Refused {
                reason: SendReason::ClientSideOnly,
                ..
            }
        ));
    }
    assert_eq!(rec.actions, vec![0]);
    assert_eq!(rec.menus, vec![(0, MiniMenuAction::IF_BUTTON, 0, 0, 102)]);
}
/// `if_button` preserves the script-level IF_BUTTON contract even when the
/// interface metadata labels the component as a toggle.
#[test]
fn if_button_ignores_generic_button_type_for_server_script_controls() {
    let mut s = scene();
    plant_modal(&mut s.client);
    set_iface_mut(
        &mut s.client,
        102,
        IfTypeMut {
            button_type: ButtonType::BUTTON_TOGGLE,
            ..Default::default()
        },
    );
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        let widget = snap
            .widgets()
            .iter()
            .find(|w| w.component_id == 102)
            .unwrap();
        assert!(matches!(ix.if_button(widget), SendResult::Sent { .. }));
    }
    assert_eq!(rec.actions, vec![0]);
    assert_eq!(rec.menus, vec![(0, MiniMenuAction::IF_BUTTON, 0, 0, 102)]);
}

/// `use_widget_on` opens the target-button arm (`TGT_BUTTON`) then aims
/// the target kind (`TGT_NPC`), and refuses on a target-mask mismatch.
#[test]
fn use_widget_on_aims_target_after_target_button() {
    let mut s = scene();
    plant_npc_type(&mut s.client, 9, "Goblin", &["Attack"]);
    plant_npc(&mut s.client, 7, 9);
    plant_modal(&mut s.client);
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        let widget = snap
            .widgets()
            .iter()
            .find(|w| w.component_id == 101)
            .unwrap();
        match ix.use_widget_on(widget, OpTarget::Npc(&snap.npcs()[0])) {
            SendResult::Sent { tick, command } => {
                assert_eq!(tick, snap.tick() as u64);
                assert!(matches!(
                    command,
                    WireCommand::UseWidget {
                        component_id: 101,
                        ..
                    }
                ));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
        let wrong_mask = snap
            .widgets()
            .iter()
            .find(|w| w.component_id == 104)
            .unwrap();
        assert!(matches!(
            ix.use_widget_on(wrong_mask, OpTarget::Npc(&snap.npcs()[0])),
            SendResult::Refused {
                reason: SendReason::TargetMaskMismatch,
                ..
            }
        ));
    }
    assert_eq!(rec.actions, vec![0, 0]);
    assert_eq!(
        rec.menus,
        vec![
            (0, MiniMenuAction::TGT_BUTTON, 0, 0, 101),
            (0, MiniMenuAction::TGT_NPC, 7, 0, 0),
        ]
    );
}

/// `continue_dialog` sends the chat modal's PAUSE_BUTTON and refuses with
/// `NoContinue` when no continue component is open.
#[test]
fn continue_dialog_sends_pause_button_and_refuses_without_chat_modal() {
    let mut s = scene();
    set_iface(
        &mut s.client,
        200,
        IfType {
            id: 200,
            layer_id: 200,
            r#type: ComponentType::TYPE_LAYER,
            children: Some(vec![201]),
            ..Default::default()
        },
    );
    set_iface(
        &mut s.client,
        201,
        IfType {
            id: 201,
            layer_id: 200,
            r#type: ComponentType::TYPE_TEXT,
            ..Default::default()
        },
    );
    set_iface_mut(
        &mut s.client,
        201,
        IfTypeMut {
            button_type: ButtonType::BUTTON_CONTINUE,
            ..Default::default()
        },
    );
    s.client.chat_modal_id = 200;
    let snap = rebuild(&mut s.client);
    assert_eq!(snap.chat_continue_component_id(), 201);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.continue_dialog(None) {
            SendResult::Sent { tick, command } => {
                assert_eq!(tick, snap.tick() as u64);
                assert!(matches!(
                    command,
                    WireCommand::Continue { component_id: 201 }
                ));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
    }
    assert!(rec.menus.is_empty());
    assert_eq!(rec.native_rows, vec![(MiniMenuAction::PAUSE_BUTTON, 201)]);

    let mut s = scene();
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.continue_dialog(None),
            SendResult::Refused {
                reason: SendReason::NoContinue,
                ..
            }
        ));
    }
    assert!(rec.actions.is_empty());
}

#[test]
fn explicit_continue_resumes_main_modal_pause_without_changing_ordinary_press() {
    let mut s = scene();
    plant_modal(&mut s.client);
    set_iface_mut(
        &mut s.client,
        104,
        IfTypeMut {
            button_type: ButtonType::BUTTON_CONTINUE,
            ..Default::default()
        },
    );
    let snap = rebuild(&mut s.client);
    assert_eq!(snap.chat_continue_component_id(), -1);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.continue_dialog(Some(104)),
            SendResult::Sent {
                command: WireCommand::Continue { component_id: 104 },
                ..
            }
        ));
        let ordinary = snap
            .widgets()
            .iter()
            .find(|w| w.component_id == 102)
            .unwrap();
        assert!(matches!(
            ix.press(ordinary),
            SendResult::Sent {
                command: WireCommand::Button {
                    component_id: 102,
                    button_type: 1
                },
                ..
            }
        ));
    }
    assert_eq!(rec.native_rows, vec![(MiniMenuAction::PAUSE_BUTTON, 104)]);
    assert_eq!(rec.menus, vec![(0, MiniMenuAction::IF_BUTTON, 0, 0, 102)]);
}

#[test]
fn explicit_continue_refuses_every_non_pause_button_type() {
    for button_type in [-1, 0, 1, 2, 3, 4, 5, 7, i32::MAX] {
        let mut s = scene();
        plant_modal(&mut s.client);
        set_iface_mut(
            &mut s.client,
            102,
            IfTypeMut {
                button_type,
                ..Default::default()
            },
        );
        let snap = rebuild(&mut s.client);
        let mut rec = Recorder::default();
        assert!(
            matches!(
                Interactions::new(&snap, &mut rec).continue_dialog(Some(102)),
                SendResult::Refused {
                    reason: SendReason::InvalidAction,
                    ..
                }
            ),
            "button type {button_type}"
        );
        assert!(rec.menus.is_empty());
        assert!(rec.actions.is_empty());
    }
}

#[test]
fn explicit_continue_refuses_hidden_ancestors_closed_roots_and_client_code() {
    for (hidden, closed, client_code, reason) in [
        (Some(102), false, false, SendReason::ComponentNotVisible),
        (Some(100), false, false, SendReason::ComponentNotVisible),
        (None, true, false, SendReason::StaleTarget),
        (None, false, true, SendReason::ClientSideOnly),
    ] {
        let mut s = scene();
        plant_modal(&mut s.client);
        let component_id = if client_code { 103 } else { 102 };
        set_iface_mut(
            &mut s.client,
            component_id,
            IfTypeMut {
                button_type: ButtonType::BUTTON_CONTINUE,
                hide: hidden == Some(component_id),
                ..Default::default()
            },
        );
        if hidden == Some(100) {
            set_iface_mut(
                &mut s.client,
                100,
                IfTypeMut {
                    hide: true,
                    ..Default::default()
                },
            );
        }
        if closed {
            s.client.main_modal_id = -1;
        }
        let snap = rebuild(&mut s.client);
        let mut rec = Recorder::default();
        assert!(matches!(
            Interactions::new(&snap, &mut rec).continue_dialog(Some(component_id as i32)),
            SendResult::Refused { reason: actual, .. } if actual == reason
        ));
        assert!(rec.menus.is_empty());
        assert!(rec.actions.is_empty());
    }
}

/// `answer_choice` presses the chat modal's `option`-th BUTTON_OK choice
/// (the `p_choiceN` option an edge's `option` names) and refuses with
/// `NoChoice` when no such choice is up.
#[test]
fn answer_choice_presses_the_chat_option_button_and_refuses_without_one() {
    let mut s = scene();
    set_iface(
        &mut s.client,
        200,
        IfType {
            id: 200,
            layer_id: 200,
            r#type: ComponentType::TYPE_LAYER,
            children: Some(vec![201, 202]),
            ..Default::default()
        },
    );
    for (id, text) in [
        (201usize, "Yes please, I'd like to go to Brimhaven."),
        (202, "No thanks."),
    ] {
        set_iface(
            &mut s.client,
            id,
            IfType {
                id: id as i32,
                layer_id: 200,
                r#type: ComponentType::TYPE_TEXT,
                ..Default::default()
            },
        );
        set_iface_mut(
            &mut s.client,
            id,
            IfTypeMut {
                button_type: ButtonType::BUTTON_OK,
                text: text.into(),
                ..Default::default()
            },
        );
    }
    s.client.chat_modal_id = 200;
    let snap = rebuild(&mut s.client);
    assert_eq!(snap.chat_options().len(), 2);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.answer_choice(1) {
            SendResult::Sent { tick, command } => {
                assert_eq!(tick, snap.tick() as u64);
                assert!(matches!(
                    command,
                    WireCommand::Button {
                        component_id: 201,
                        button_type: ButtonType::BUTTON_OK
                    }
                ));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
        // Out-of-range option: no such choice.
        assert!(matches!(
            ix.answer_choice(3),
            SendResult::Refused {
                reason: SendReason::NoChoice,
                ..
            }
        ));
    }
    assert!(rec.menus.is_empty());
    assert_eq!(rec.native_rows, vec![(MiniMenuAction::IF_BUTTON, 201)]);

    // No chat modal: the second choice is refused, never a fake send.
    let mut s = scene();
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.answer_choice(1),
            SendResult::Refused {
                reason: SendReason::NoChoice,
                ..
            }
        ));
    }
    assert!(rec.actions.is_empty());
}

/// `close_modal` dispatches CLOSE_BUTTON through the driver (so the real
/// client's `close_modal` clears the local modal ids and writes
/// CLOSE_MODAL) and refuses with `NoModalOpen` when all four roots are
/// closed.
#[test]
fn close_modal_dispatches_close_button_and_refuses_with_none_open() {
    let mut s = scene();
    plant_modal(&mut s.client);
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.close_modal() {
            SendResult::Sent { command, .. } => assert!(matches!(command, WireCommand::Close)),
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
    }
    assert_eq!(rec.actions, vec![0]);
    assert_eq!(rec.menus, vec![(0, MiniMenuAction::CLOSE_BUTTON, 0, 0, 0)]);
    assert!(rec.out.0.is_empty(), "the client-local close clears state");

    let mut s = scene();
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.close_modal(),
            SendResult::Refused {
                reason: SendReason::NoModalOpen,
                ..
            }
        ));
    }
    assert!(rec.actions.is_empty());
    assert!(rec.out.0.is_empty());
}

/// CLOSE_BUTTON is how the client clears an enter-amount dialog (`doAction`
/// always drops `dialog_input_open`). Refusing close while that dialog is
/// up leaves the bank stuck after Withdraw-X.
#[test]
fn close_modal_sends_while_count_dialog_open() {
    let mut s = scene();
    plant_modal(&mut s.client);
    s.client.dialog_input_open = true;
    let snap = rebuild(&mut s.client);
    assert!(snap.count_dialog_open());
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.close_modal() {
            SendResult::Sent { command, .. } => assert!(matches!(command, WireCommand::Close)),
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
    }
    assert_eq!(rec.menus, vec![(0, MiniMenuAction::CLOSE_BUTTON, 0, 0, 0)]);
}

/// An enter-amount prompt that the content opened after `if_close` has no
/// modal root. Close still sends, so a survival drink that the prompt blocks
/// can run (`Player.ts:760-766` clears `protect` before the modal check).
#[test]
fn close_modal_sends_for_a_count_dialog_with_no_modal_root() {
    let mut s = scene();
    s.client.dialog_input_open = true;
    let snap = rebuild(&mut s.client);
    assert!(snap.count_dialog_open());
    assert_eq!(snap.modals().main, -1);
    assert_eq!(snap.modals().chat, -1);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.close_modal() {
            SendResult::Sent { command, .. } => assert!(matches!(command, WireCommand::Close)),
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
    }
    assert_eq!(rec.menus, vec![(0, MiniMenuAction::CLOSE_BUTTON, 0, 0, 0)]);
}

/// `doAction` clears the enter-amount dialog before the next op. A second
/// Withdraw-X (Alcher nature runes after noted stock) must not refuse
/// `CountDialogOpen`.
#[test]
fn bank_withdraw_sends_while_count_dialog_open() {
    let mut s = scene();
    set_iface(
        &mut s.client,
        600,
        IfType {
            id: 600,
            layer_id: 600,
            r#type: ComponentType::TYPE_LAYER,
            children: Some(vec![601]),
            ..Default::default()
        },
    );
    set_iface(
        &mut s.client,
        601,
        IfType {
            id: 601,
            layer_id: 600,
            r#type: ComponentType::TYPE_INV,
            iop: [
                Some("Withdraw 1".into()),
                Some("Withdraw 5".into()),
                Some("Withdraw 10".into()),
                Some("Withdraw All".into()),
                Some("Withdraw X".into()),
            ],
            ..Default::default()
        },
    );
    set_iface_mut(
        &mut s.client,
        601,
        IfTypeMut {
            link_obj_type: Some(vec![4, 0]),
            link_obj_number: Some(vec![1, 0]),
            ..Default::default()
        },
    );
    s.client.main_modal_id = 600;
    s.client.dialog_input_open = true;
    let snap = rebuild(&mut s.client);
    assert!(snap.count_dialog_open());
    let item = snap.bank().first().expect("planted withdraw row").clone();
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.interact(
            OpTarget::Item(&item),
            ActionSpec::Label("Withdraw X".into()),
        ) {
            SendResult::Sent { .. } => {}
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
    }
}

/// `answer_count` writes RESUME_P_COUNTDIALOG for a valid count and
/// refuses when no count dialog is open or the count is negative.
#[test]
fn answer_count_writes_resume_p_countdialog_and_refuses_bad_states() {
    let mut s = scene();
    s.client.dialog_input_open = true;
    let snap = rebuild(&mut s.client);
    assert!(snap.count_dialog_open());
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.answer_count(1500) {
            SendResult::Sent { tick, command } => {
                assert_eq!(tick, snap.tick() as u64);
                assert!(matches!(command, WireCommand::Count { value: 1500 }));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
        assert!(matches!(
            ix.answer_count(-1),
            SendResult::Refused {
                reason: SendReason::InvalidCount,
                ..
            }
        ));
    }
    assert_eq!(
        rec.out.0,
        vec![
            OutByte::Enc(ClientProt::RESUME_P_COUNTDIALOG.id),
            OutByte::P4(1500),
        ]
    );

    let mut s = scene();
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.answer_count(5),
            SendResult::Refused {
                reason: SendReason::NoCountDialog,
                ..
            }
        ));
    }
    assert!(rec.out.0.is_empty());
}

/// The real client must dismiss a submitted amount prompt before the next
/// bank request. A recorder-only packet assertion missed this Alcher failure.
#[test]
fn answer_count_closes_real_client_prompt_before_next_withdrawal() {
    // These locally observed prompt fields need no synthetic server packet or
    // revision-specific publication outcome to build a fresh snapshot.
    let rebuild = |client: &mut Client| {
        let mut snapshot = GameSnapshot::new();
        snapshot.rebuild(client);
        snapshot
    };
    for (revision, opcode) in [(ClientRevision::R274, 102), (ClientRevision::R289, 180)] {
        let mut s = scene_revision(revision);
        s.client.apply_p_countdialog();
        s.client.redraw_chat = false;
        let before = rebuild(&mut s.client);
        assert!(before.count_dialog_open());
        assert!(matches!(
            Interactions::new(&before, &mut s.client).answer_count(-1),
            SendResult::Refused {
                reason: SendReason::InvalidCount,
                ..
            }
        ));
        assert!(
            s.client.dialog_input_open,
            "a refused count leaves the prompt open"
        );
        assert!(!s.client.redraw_chat);
        assert_eq!(s.client.out.pos, 0);

        assert!(matches!(
            Interactions::new(&before, &mut s.client).answer_count(27),
            SendResult::Sent { .. }
        ));
        assert_eq!(
            &s.client.out.data()[..s.client.out.pos],
            &[opcode, 0, 0, 0, 27]
        );
        assert!(
            s.client.redraw_chat,
            "same local redraw as keyboard submission"
        );
        let after = rebuild(&mut s.client);
        assert!(
            !after.count_dialog_open(),
            "next script bank call is not vetoed by a stale prompt"
        );
        s.client.apply_p_countdialog();
        assert!(
            rebuild(&mut s.client).count_dialog_open(),
            "a later server prompt still opens normally"
        );
    }
}

/// `click_side_tab` routes the tab through `Driver::click_side_tab` (the
/// client-local side-icon flip) and refuses an unavailable tab before the
/// driver sees it.
#[test]
fn click_side_tab_dispatches_driver_hook_and_refuses_unavailable_tab() {
    let mut s = scene();
    plant_inventory(&mut s.client);
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.click_side_tab(3) {
            SendResult::Sent { tick, command } => {
                assert_eq!(tick, snap.tick() as u64);
                assert!(matches!(command, WireCommand::SideTab { tab: 3 }));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
        assert!(matches!(
            ix.click_side_tab(99),
            SendResult::Refused {
                reason: SendReason::InvalidTab,
                ..
            }
        ));
    }
    assert_eq!(rec.side_tabs, vec![3]);
    assert!(rec.out.0.is_empty(), "no wire send for a local flip");
}

/// `login` refuses while ingame and routes the handshake through
/// `Driver::login` once logged out.
#[test]
fn login_refuses_when_ingame_and_sends_when_logged_out() {
    let mut s = scene();
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.login("bot", "hunter2"),
            SendResult::Refused {
                reason: SendReason::AlreadyIngame,
                ..
            }
        ));
    }
    assert_eq!(rec.logins, 0);

    let mut s = scene();
    s.client.ingame = false;
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.login("bot", "hunter2") {
            SendResult::Sent { tick, command } => {
                assert_eq!(tick, snap.tick() as u64);
                assert!(matches!(
                    command,
                    WireCommand::Login { ref username, .. } if username == "bot"
                ));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
    }
    assert_eq!(rec.logins, 1);
}

/// `clear_local_modal` refuses when the named component is not an open
/// root and dispatches CLOSE_BUTTON (the client-local close) when it is.
#[test]
fn clear_local_modal_refuses_when_modal_not_open_and_closes_when_open() {
    let mut s = scene();
    plant_modal(&mut s.client);
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.clear_local_modal(999),
            SendResult::Refused {
                reason: SendReason::NoModalOpen,
                ..
            }
        ));
        match ix.clear_local_modal(100) {
            SendResult::Sent { command, .. } => {
                assert!(matches!(
                    command,
                    WireCommand::ClearLocalModal { component_id: 100 }
                ));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
    }
    assert_eq!(rec.actions, vec![0]);
    assert_eq!(rec.menus, vec![(0, MiniMenuAction::CLOSE_BUTTON, 0, 0, 0)]);
    assert!(rec.out.0.is_empty(), "the client-local close clears state");
}

/// `set_run`/`set_retaliate` press the on/off toggle components of the
/// controls overlay with the live button type.
#[test]
fn set_run_and_retaliate_press_the_toggle_components() {
    let mut s = scene();
    plant_controls(&mut s.client);
    let snap = rebuild(&mut s.client);
    let run = snap.run_controls().expect("run toggle pair");
    assert_eq!((run.on_component_id, run.off_component_id), (6, 5));
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.set_run(true) {
            SendResult::Sent { tick, command } => {
                assert_eq!(tick, snap.tick() as u64);
                assert!(matches!(
                    command,
                    WireCommand::Button {
                        component_id: 6,
                        button_type: 4
                    }
                ));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
        assert!(matches!(ix.set_run(false), SendResult::Sent { .. }));
        assert!(matches!(ix.set_retaliate(true), SendResult::Sent { .. }));
        assert!(matches!(ix.set_retaliate(false), SendResult::Sent { .. }));
    }
    assert_eq!(
        rec.menus,
        vec![
            (0, MiniMenuAction::TOGGLE_BUTTON, 0, 0, 6),
            (0, MiniMenuAction::TOGGLE_BUTTON, 0, 0, 5),
            (0, MiniMenuAction::TOGGLE_BUTTON, 0, 0, 3),
            (0, MiniMenuAction::TOGGLE_BUTTON, 0, 0, 4),
        ]
    );
}

/// The m8aq precondition order: not attached, not ingame, count dialog
/// open (unless answering the count), scene not ready.
#[test]
fn interact_refuses_when_not_attached_not_ingame_or_count_dialog_open() {
    let npc = fixture_npc(&["Attack"]);
    let attack = ActionSpec::Label("Attack".into());

    let mut c = configured_client();
    let snap = rebuild(&mut c);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.interact(OpTarget::Npc(&npc), attack.clone()),
            SendResult::Refused {
                reason: SendReason::NotAttached,
                ..
            }
        ));
    }

    let mut s = scene();
    s.client.ingame = false;
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.interact(OpTarget::Npc(&npc), attack.clone()),
            SendResult::Refused {
                reason: SendReason::NotIngame,
                ..
            }
        ));
    }

    let mut s = scene();
    s.client.dialog_input_open = true;
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.interact(OpTarget::Npc(&npc), attack.clone()),
            SendResult::Refused {
                reason: SendReason::CountDialogOpen,
                ..
            }
        ));
        assert!(matches!(
            ix.walk(WorldTile {
                x: 3210,
                z: 3212,
                level: 0
            }),
            SendResult::Refused {
                reason: SendReason::CountDialogOpen,
                ..
            }
        ));
    }

    let mut s = scene();
    s.client.scene_state = 1;
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.interact(OpTarget::Npc(&npc), attack),
            SendResult::Refused {
                reason: SendReason::SceneUnavailable,
                ..
            }
        ));
    }
    assert!(rec.actions.is_empty());
}

/// `interact` refuses an unresolvable action, a stale target and an item
/// target with no action family; tile-addressed targets also get the
/// level/off-scene checks before identity.
#[test]
fn interact_refuses_invalid_action_stale_target_and_unsupported() {
    let mut s = scene();
    plant_npc_type(&mut s.client, 9, "Goblin", &["Attack"]);
    plant_npc(&mut s.client, 7, 9);
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        let npc = &snap.npcs()[0];

        assert!(matches!(
            ix.interact(OpTarget::Npc(npc), ActionSpec::Label("Bark".into())),
            SendResult::Refused {
                reason: SendReason::InvalidAction,
                ..
            }
        ));
        assert!(matches!(
            ix.interact(OpTarget::Npc(npc), ActionSpec::Operation(9)),
            SendResult::Refused {
                reason: SendReason::InvalidAction,
                ..
            }
        ));

        let mut gone = npc.clone();
        gone.index = 99;
        assert!(matches!(
            ix.interact(OpTarget::Npc(&gone), ActionSpec::Label("Attack".into())),
            SendResult::Refused {
                reason: SendReason::StaleTarget,
                ..
            }
        ));

        let item = ItemView {
            def: item_def(),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::None,
            slot: 0,
            count: 1,
            actions: Vec::new(),
            component_id: 0,
        };
        assert!(matches!(
            ix.interact(OpTarget::Item(&item), ActionSpec::Label("Wield".into())),
            SendResult::Refused {
                reason: SendReason::UnsupportedTarget,
                ..
            }
        ));
    }
    assert!(rec.actions.is_empty());
    assert!(rec.menus.is_empty());
}

/// `still_present` re-checks the target's identity against the snapshot
/// per kind: npc slot+id, remote player slot+name (never the self slot),
/// loc typecode/layer/tile, ground-item id/tile, item id/slot/component.
#[test]
fn still_present_matches_identity_per_kind() {
    let mut s = scene();
    // npc
    plant_npc_type(&mut s.client, 9, "Goblin", &["Attack"]);
    plant_npc(&mut s.client, 7, 9);
    // remote player
    let mut other = ClientPlayer::at(15, 16);
    other.entity.x = 100;
    other.entity.z = 150;
    other.name = Some("Other".into());
    other.combat_level = 3;
    other.skill_level = 5;
    s.client.players[3] = Some(Box::new(other));
    s.client.player_ids = vec![3];
    s.client.player_count = 1;
    // a loc (wall) and a ground-item stack
    let typecode = 0x4000_0000 + (1 << 14) + 3 + (4 << 7);
    s.client
        .world
        .set_wall(0, 3, 4, 0, 0, 0, typecode, 1 << 6, 0, 0, 0, 0);
    let bones_id = {
        let cache = Arc::get_mut(&mut s.client.cache).expect("sole cache owner");
        let id = cache.objs.len() as i32;
        cache.objs.push(ObjType {
            id,
            name: "Bones".into(),
            ..Default::default()
        });
        id
    };
    let mut list = LinkList::new();
    list.push(ClientObj::new(bones_id, 2));
    s.client.ground_obj[0][10][12] = Some(Box::new(list));
    plant_inventory(&mut s.client);
    let snap = rebuild(&mut s.client);

    let npc = &snap.npcs()[0];
    assert!(still_present(&OpTarget::Npc(npc), &snap));
    let mut slot_moved = npc.clone();
    slot_moved.index = 99;
    assert!(!still_present(&OpTarget::Npc(&slot_moved), &snap));
    let mut id_changed = npc.clone();
    id_changed.r#type = Some(999);
    assert!(!still_present(&OpTarget::Npc(&id_changed), &snap));

    let player = &snap.players()[0];
    assert!(still_present(&OpTarget::Player(player), &snap));
    let mut renamed = player.clone();
    renamed.actor.name = Some("Renamed".into());
    assert!(
        !still_present(&OpTarget::Player(&renamed), &snap),
        "player name mismatch"
    );

    let loc = &snap.locs()[0];
    assert!(still_present(&OpTarget::Loc(loc), &snap));
    let mut loc_moved = loc.clone();
    loc_moved.tile.x += 1;
    assert!(
        !still_present(&OpTarget::Loc(&loc_moved), &snap),
        "loc tile moved"
    );
    let mut loc_layer = loc.clone();
    loc_layer.layer = LocLayer::Ground;
    assert!(
        !still_present(&OpTarget::Loc(&loc_layer), &snap),
        "loc layer changed"
    );

    let gi = &snap.ground_items()[0];
    assert!(still_present(&OpTarget::GroundItem(gi), &snap));
    let mut gi_moved = gi.clone();
    gi_moved.tile.z += 1;
    assert!(
        !still_present(&OpTarget::GroundItem(&gi_moved), &snap),
        "ground-item tile moved"
    );

    let item = &snap.inventory()[0];
    assert!(still_present(&OpTarget::Item(item), &snap));
    let mut item_slot = item.clone();
    item_slot.slot = 5;
    assert!(
        !still_present(&OpTarget::Item(&item_slot), &snap),
        "item slot moved"
    );

    // the self slot is never a present player target
    let mut s2 = scene();
    s2.client.self_slot = 3;
    let mut other = ClientPlayer::at(15, 16);
    other.name = Some("Other".into());
    s2.client.players[3] = Some(Box::new(other));
    s2.client.player_ids = vec![3];
    s2.client.player_count = 1;
    let snap2 = rebuild(&mut s2.client);
    assert!(
        !still_present(&OpTarget::Player(&snap2.players()[0]), &snap2),
        "the self slot is never a target"
    );
}

/// `set_note_mode` presses the bank Note (on) / Item (off) toggle buttons
/// discovered on the open main modal; missing controls refuse closed.
#[test]
fn set_note_mode_presses_bank_note_toggle_and_refuses_without_controls() {
    let mut s = scene();
    plant_npc_type(&mut s.client, 9, "Goblin", &["Attack"]);
    // Bank main modal 600: withdraw 601 + Note 602 + Item 603.
    set_iface(
        &mut s.client,
        600,
        IfType {
            id: 600,
            layer_id: 600,
            r#type: ComponentType::TYPE_LAYER,
            children: Some(vec![601, 602, 603]),
            ..Default::default()
        },
    );
    set_iface(
        &mut s.client,
        601,
        IfType {
            id: 601,
            layer_id: 600,
            r#type: ComponentType::TYPE_INV,
            iop: [
                Some("Withdraw 1".into()),
                Some("Withdraw 5".into()),
                Some("Withdraw 10".into()),
                Some("Withdraw All".into()),
                None,
            ],
            ..Default::default()
        },
    );
    set_iface_mut(
        &mut s.client,
        601,
        IfTypeMut {
            link_obj_type: Some(vec![4, 0]),
            link_obj_number: Some(vec![1, 0]),
            ..Default::default()
        },
    );
    for (id, text) in [(602, "Note"), (603, "Item")] {
        set_iface(
            &mut s.client,
            id,
            IfType {
                id: id as i32,
                layer_id: 600,
                r#type: ComponentType::TYPE_TEXT,
                ..Default::default()
            },
        );
        set_iface_mut(
            &mut s.client,
            id,
            IfTypeMut {
                button_type: ButtonType::BUTTON_TOGGLE,
                text: text.into(),
                ..Default::default()
            },
        );
    }
    s.client.main_modal_id = 600;
    let snap = rebuild(&mut s.client);
    assert!(snap.bank_note_controls().is_some());
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.set_note_mode(true) {
            SendResult::Sent { tick, command } => {
                assert_eq!(tick, snap.tick() as u64);
                assert!(matches!(
                    command,
                    WireCommand::Button {
                        component_id: 602,
                        button_type: ButtonType::BUTTON_TOGGLE
                    }
                ));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
        assert!(matches!(ix.set_note_mode(false), SendResult::Sent { .. }));
    }
    assert_eq!(
        rec.menus,
        vec![
            (0, MiniMenuAction::TOGGLE_BUTTON, 0, 0, 602),
            (0, MiniMenuAction::TOGGLE_BUTTON, 0, 0, 603),
        ]
    );

    let mut s = scene();
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.set_note_mode(true),
            SendResult::Refused {
                reason: SendReason::ComponentNotVisible,
                ..
            }
        ));
    }
    assert!(rec.actions.is_empty());
}

/// 274 `bank_main.if`: Note/Item are unpressable TYPE_TEXT labels sitting
/// on TYPE_GRAPHIC SELECT boxes (`bankcert`). The snapshot must map those
/// boxes, not refuse because the labels have `button_type == 0`.
#[test]
fn set_note_mode_presses_select_graphics_under_note_item_labels() {
    let mut s = scene();
    set_iface(
        &mut s.client,
        600,
        IfType {
            id: 600,
            layer_id: 600,
            r#type: ComponentType::TYPE_LAYER,
            children: Some(vec![601, 693, 694, 696, 698]),
            child_x: Some(vec![0, 364, 291, 315, 387]),
            child_y: Some(vec![0, 291, 291, 301, 301]),
            ..Default::default()
        },
    );
    set_iface(
        &mut s.client,
        601,
        IfType {
            id: 601,
            layer_id: 600,
            r#type: ComponentType::TYPE_INV,
            iop: [
                Some("Withdraw 1".into()),
                Some("Withdraw 5".into()),
                Some("Withdraw 10".into()),
                Some("Withdraw All".into()),
                None,
            ],
            ..Default::default()
        },
    );
    set_iface_mut(
        &mut s.client,
        601,
        IfTypeMut {
            link_obj_type: Some(vec![4, 0]),
            link_obj_number: Some(vec![1, 0]),
            ..Default::default()
        },
    );
    for (id, text) in [(693, ""), (694, "")] {
        set_iface(
            &mut s.client,
            id,
            IfType {
                id: id as i32,
                layer_id: 600,
                r#type: ComponentType::TYPE_GRAPHIC,
                width: 72,
                height: 36,
                ..Default::default()
            },
        );
        set_iface_mut(
            &mut s.client,
            id,
            IfTypeMut {
                button_type: ButtonType::BUTTON_SELECT,
                text: text.into(),
                ..Default::default()
            },
        );
    }
    for (id, w, text) in [(696, 24, "Item"), (698, 27, "Note")] {
        set_iface(
            &mut s.client,
            id,
            IfType {
                id: id as i32,
                layer_id: 600,
                r#type: ComponentType::TYPE_TEXT,
                width: w,
                height: 14,
                ..Default::default()
            },
        );
        set_iface_mut(
            &mut s.client,
            id,
            IfTypeMut {
                text: text.into(),
                ..Default::default()
            },
        );
    }
    s.client.main_modal_id = 600;
    let snap = rebuild(&mut s.client);
    let controls = snap
        .bank_note_controls()
        .expect("Note/Item labels must bind the SELECT graphics");
    assert_eq!(controls.on_component_id, 693, "Note sits on com_93 graphic");
    assert_eq!(
        controls.off_component_id, 694,
        "Item sits on com_94 graphic"
    );
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.set_note_mode(true) {
            SendResult::Sent { command, .. } => {
                assert!(matches!(
                    command,
                    WireCommand::Button {
                        component_id: 693,
                        ..
                    }
                ));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
    }
    assert_eq!(
        rec.menus,
        vec![(0, MiniMenuAction::SELECT_BUTTON, 0, 0, 693)]
    );
}

/// `create_interactions` wires the same snapshot + driver pair.
#[test]
fn create_interactions_wires_snapshot_and_driver() {
    let mut s = scene();
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    let mut ix = create_interactions(&snap, &mut rec);
    assert!(matches!(
        ix.close_modal(),
        SendResult::Refused {
            reason: SendReason::NoModalOpen,
            ..
        }
    ));
}

#[test]
fn revision_289_named_host_interactions_match_primary_bytes() {
    let mut source = scene();
    source.client.map_build_base_x = 0;
    source.client.map_build_base_z = 0;
    source.client.local_player = Some(ClientPlayer::at(5, 5));

    plant_npc_type(&mut source.client, 9, "Goblin", &["Attack"]);
    plant_npc(&mut source.client, 7, 9);

    let mut other = ClientPlayer::at(5, 5);
    other.name = Some("Other".into());
    source.client.players[3] = Some(Box::new(other));
    source.client.player_ids = vec![3];
    source.client.player_count = 1;
    source.client.player_op[1] = Some("Trade".into());

    let typecode = 0x4000_0000 + (1 << 14) + 3 + (4 << 7);
    source
        .client
        .world
        .set_wall(0, 3, 4, 0, 0, 0, typecode, 1 << 6, 0, 0, 0, 0);
    {
        let cache = Arc::get_mut(&mut source.client.cache).expect("sole cache owner");
        while cache.locs.len() < 2 {
            cache.locs.push(LocType::default());
        }
        cache.locs[1] = LocType {
            id: 1,
            name: "Door".into(),
            op: vec![Some("Open".into()), None, None, None, None],
            ..Default::default()
        };
        cache.objs.resize(5, ObjType::default());
        cache.objs[3] = ObjType {
            id: 3,
            name: "Knife".into(),
            iop: [Some("Use".into()), None, None, None, None],
            ..Default::default()
        };
        cache.objs[4] = ObjType {
            id: 4,
            name: "Bones".into(),
            op: [Some("Take".into()), None, None, None, None],
            ..Default::default()
        };
    }
    plant_inventory(&mut source.client);
    let mut ground = LinkList::new();
    ground.push(ClientObj::new(4, 1));
    source.client.ground_obj[0][10][12] = Some(Box::new(ground));
    plant_modal(&mut source.client);
    let snap = rebuild(&mut source.client);

    let mut npc_driver = Client::new_with_revision(cfg(), ClientRevision::R289);
    npc_driver.ingame = true;
    npc_driver.local_player = Some(ClientPlayer::at(5, 5));
    npc_driver.npc[7] = Some(Box::new(ClientNpc::at(5, 5)));
    assert!(matches!(
        Interactions::new(&snap, &mut npc_driver)
            .interact(OpTarget::Npc(&snap.npcs()[0]), ActionSpec::Operation(1),),
        SendResult::Sent { .. }
    ));
    assert!(npc_driver.out.data()[..npc_driver.out.pos].ends_with(&[252, 0, 7]));

    let mut player_driver = Client::new_with_revision(cfg(), ClientRevision::R289);
    player_driver.ingame = true;
    player_driver.local_player = Some(ClientPlayer::at(5, 5));
    player_driver.players[3] = Some(Box::new(ClientPlayer::at(5, 5)));
    assert!(matches!(
        Interactions::new(&snap, &mut player_driver).interact(
            OpTarget::Player(&snap.players()[0]),
            ActionSpec::Operation(2),
        ),
        SendResult::Sent { .. }
    ));
    assert!(
        player_driver.out.data()[..player_driver.out.pos].ends_with(&[51, 0, 3]),
        "R289 OPPLAYER2 legitimately uses numeric id 51"
    );

    let loc = snap.locs().iter().find(|loc| loc.id == 1).unwrap();
    let mut loc_driver = Client::new_with_revision(cfg(), ClientRevision::R289);
    loc_driver.ingame = true;
    loc_driver.local_player = Some(ClientPlayer::at(3, 4));
    loc_driver
        .world
        .set_wall(0, 3, 4, 0, 0, 0, typecode, 1 << 6, 0, 0, 0, 0);
    assert!(matches!(
        Interactions::new(&snap, &mut loc_driver)
            .interact(OpTarget::Loc(loc), ActionSpec::Operation(1)),
        SendResult::Sent { .. }
    ));
    assert!(loc_driver.out.data()[..loc_driver.out.pos].ends_with(&[10, 0, 3, 0, 4, 0, 1]));

    let ground_item = snap
        .ground_items()
        .iter()
        .find(|item| item.def.id == 4)
        .unwrap();
    let mut ground_driver = Client::new_with_revision(cfg(), ClientRevision::R289);
    ground_driver.ingame = true;
    ground_driver.local_player = Some(ClientPlayer::at(10, 12));
    assert!(matches!(
        Interactions::new(&snap, &mut ground_driver)
            .interact(OpTarget::GroundItem(ground_item), ActionSpec::Operation(1),),
        SendResult::Sent { .. }
    ));
    assert!(ground_driver.out.data()[..ground_driver.out.pos].ends_with(&[97, 0, 10, 0, 12, 0, 4]));

    let held = snap
        .inventory()
        .iter()
        .find(|item| item.def.id == 3)
        .unwrap();
    let mut item_driver = Client::new_with_revision(cfg(), ClientRevision::R289);
    item_driver.ingame = true;
    assert!(matches!(
        Interactions::new(&snap, &mut item_driver)
            .interact(OpTarget::Item(held), ActionSpec::Operation(1),),
        SendResult::Sent { .. }
    ));
    assert!(item_driver.out.data()[..item_driver.out.pos].ends_with(&[76, 0, 3, 0, 0, 1, 244]));

    let widget = snap
        .widgets()
        .iter()
        .find(|widget| widget.component_id == 102)
        .unwrap();
    let mut widget_driver = Client::new_with_revision(cfg(), ClientRevision::R289);
    widget_driver.ingame = true;
    assert!(matches!(
        Interactions::new(&snap, &mut widget_driver).press(widget),
        SendResult::Sent { .. }
    ));
    assert_eq!(
        &widget_driver.out.data()[..widget_driver.out.pos],
        &[86, 0, 102]
    );

    let mut refused_driver = Client::new_with_revision(cfg(), ClientRevision::R289);
    refused_driver.ingame = true;
    assert!(matches!(
        Interactions::new(&snap, &mut refused_driver).interact(
            OpTarget::Npc(&snap.npcs()[0]),
            ActionSpec::Operation(MAX_OPERATIONS + 1),
        ),
        SendResult::Refused {
            reason: SendReason::InvalidAction,
            ..
        }
    ));
    assert_eq!(refused_driver.out.pos, 0);
}

#[test]
fn pending_door_step_is_one_cardinal_packet_with_normal_gates() {
    let mut s = scene();
    s.client.local_player = Some(ClientPlayer::at(5, 5));
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    let tile = WorldTile {
        x: 3205,
        z: 3206,
        level: 0,
    };
    assert!(matches!(
        Interactions::new(&snap, &mut rec).pending_door_step(tile),
        SendResult::Sent { .. }
    ));
    assert_eq!(
        rec.out.0,
        vec![
            OutByte::Enc(ClientProt::MOVE_GAMECLICK.id),
            OutByte::P1(5),
            OutByte::P1(0),
            OutByte::P2(3205),
            OutByte::P2(3206)
        ]
    );
    assert!(rec.moves.is_empty());
    for dest in [
        WorldTile {
            x: 3205,
            z: 3205,
            level: 0,
        },
        WorldTile {
            x: 3206,
            z: 3206,
            level: 0,
        },
        WorldTile {
            x: 3205,
            z: 3207,
            level: 0,
        },
        WorldTile { level: 1, ..tile },
    ] {
        let mut rec = Recorder::default();
        assert!(matches!(
            Interactions::new(&snap, &mut rec).pending_door_step(dest),
            SendResult::Refused { .. }
        ));
        assert!(rec.out.0.is_empty());
    }
    s.client.scene_state = 1;
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    assert!(matches!(
        Interactions::new(&snap, &mut rec).pending_door_step(tile),
        SendResult::Refused { .. }
    ));
    assert!(rec.out.0.is_empty());
}

#[test]
fn revision_289_pending_door_step_matches_primary_bytes() {
    let mut s = scene();
    s.client.local_player = Some(ClientPlayer::at(5, 5));
    let snap = rebuild(&mut s.client);
    let mut driver = Client::new_with_revision(cfg(), ClientRevision::R289);
    let tile = WorldTile {
        x: 3205,
        z: 3206,
        level: 0,
    };

    assert!(matches!(
        Interactions::new(&snap, &mut driver).pending_door_step(tile),
        SendResult::Sent { .. }
    ));
    assert_eq!(
        &driver.out.data()[..driver.out.pos],
        &[234, 5, 0, 12, 133, 12, 134]
    );
}

#[test]
fn selected_pending_door_step_matches_client_movement_bytes() {
    let seed = [1, 2, 3, 4];
    for revision in [ClientRevision::R289, ClientRevision::R377] {
        let mut s = scene_revision(revision);
        s.client.local_player = Some(ClientPlayer::at(5, 5));
        s.client.gens.player += 1;
        let mut snap = GameSnapshot::new();
        snap.rebuild(&s.client);
        let tile = WorldTile {
            x: 3205,
            z: 3206,
            level: 0,
        };
        let mut control = configured_client_revision(revision);
        control.local_player = Some(ClientPlayer::at(5, 5));
        control.out.random = Some(Isaac::new(&seed));
        assert!(walk(&mut control, tile.x, tile.z));
        let mut driver = configured_client_revision(revision);
        driver.out.random = Some(Isaac::new(&seed));
        let result = Interactions::new(&snap, &mut driver).pending_door_step(tile);
        assert!(
            matches!(result, SendResult::Sent { .. }),
            "{revision:?} door step must not be DriverRejected: {result:?}"
        );
        assert_eq!(
            &driver.out.data()[..driver.out.pos],
            &control.out.data()[..control.out.pos],
            "{revision:?} door step must match the native one-tile movement codec"
        );
        assert_eq!(
            driver.out.pos, 7,
            "one opcode, one length and five body bytes"
        );
    }
}

#[test]
fn unbound_377_driver_refuses_pending_door_step_without_writing() {
    let mut driver = Recorder {
        revision: ClientRevision::R377,
        ..Recorder::default()
    };
    assert!(!driver.send_pending_door_step(3205, 3206));
    assert!(driver.out.0.is_empty());
}

#[test]
fn pending_door_packet_matches_client_one_tile_walk() {
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let mut c = Client::new_with_revision(cfg(), revision);
        c.ingame = true;
        c.local_player = Some(ClientPlayer::at(5, 5));
        c.out.random = Some(Isaac::new(&[1, 2, 3, 4]));
        assert!(walk(&mut c, 5, 6));
        let expected = c.out.data()[..c.out.pos].to_vec();
        c.out.pos = 0;
        c.out.random = Some(Isaac::new(&[1, 2, 3, 4]));
        Send::move_gameclick(false, 5, 6, &[])
            .unwrap()
            .write_for_revision(revision, &mut c.out)
            .unwrap();
        assert_eq!(&c.out.data()[..c.out.pos], expected);
    }
}

/// The shop main modal (3824) with its stock TYPE_INV (3900, two rows) and
/// the shop side interface (3822) with the player pack TYPE_INV (3823, one
/// row that shares a name with a stock row).
fn plant_shop(c: &mut Client) {
    let cache = Arc::get_mut(&mut c.cache).expect("sole cache owner");
    cache.objs.resize(7, ObjType::default());
    cache.objs[4] = ObjType {
        id: 4,
        name: "Pot".into(),
        ..Default::default()
    };
    cache.objs[5] = ObjType {
        id: 5,
        name: "Rope".into(),
        ..Default::default()
    };
    // The pack's own "Pot": a different object id under the same name.
    cache.objs[6] = ObjType {
        id: 6,
        name: "Pot".into(),
        ..Default::default()
    };
    set_iface(
        c,
        3824,
        IfType {
            id: 3824,
            layer_id: 3824,
            r#type: ComponentType::TYPE_LAYER,
            ..Default::default()
        },
    );
    set_iface(
        c,
        3900,
        IfType {
            id: 3900,
            layer_id: 3824,
            r#type: ComponentType::TYPE_INV,
            iop: [
                Some("Value".into()),
                Some("Buy 1".into()),
                Some("Buy 5".into()),
                Some("Buy 10".into()),
                None,
            ],
            ..Default::default()
        },
    );
    set_iface_mut(
        c,
        3900,
        IfTypeMut {
            link_obj_type: Some(vec![5, 6, 0]),
            link_obj_number: Some(vec![100, 3, 0]),
            ..Default::default()
        },
    );
    set_iface(
        c,
        3822,
        IfType {
            id: 3822,
            layer_id: 3822,
            r#type: ComponentType::TYPE_LAYER,
            ..Default::default()
        },
    );
    set_iface(
        c,
        3823,
        IfType {
            id: 3823,
            layer_id: 3822,
            r#type: ComponentType::TYPE_INV,
            iop: [
                Some("Value".into()),
                Some("Sell 1".into()),
                Some("Sell 5".into()),
                Some("Sell 10".into()),
                None,
            ],
            ..Default::default()
        },
    );
    set_iface_mut(
        c,
        3823,
        IfTypeMut {
            link_obj_type: Some(vec![7, 0]),
            link_obj_number: Some(vec![2, 0]),
            ..Default::default()
        },
    );
    c.main_modal_id = 3824;
    c.side_modal_id = 3822;
}

/// A shop whose two stock slots both display "Priest gown" under different
/// obj ids: the robe (428) in the lower slot, the top (426) above it. The
/// biohazard step asks for the top by id; nothing may pick the robe for it.
fn plant_shop_shared_display_name(c: &mut Client) {
    let cache = Arc::get_mut(&mut c.cache).expect("sole cache owner");
    if cache.objs.len() < 429 {
        cache.objs.resize(429, ObjType::default());
    }
    cache.objs[426] = ObjType {
        id: 426,
        name: "Priest gown".into(),
        ..Default::default()
    };
    cache.objs[428] = ObjType {
        id: 428,
        name: "Priest gown".into(),
        ..Default::default()
    };
    set_iface(
        c,
        3824,
        IfType {
            id: 3824,
            layer_id: 3824,
            r#type: ComponentType::TYPE_LAYER,
            ..Default::default()
        },
    );
    set_iface(
        c,
        3900,
        IfType {
            id: 3900,
            layer_id: 3824,
            r#type: ComponentType::TYPE_INV,
            iop: [
                Some("Value".into()),
                Some("Buy 1".into()),
                Some("Buy 5".into()),
                Some("Buy 10".into()),
                None,
            ],
            ..Default::default()
        },
    );
    set_iface_mut(
        c,
        3900,
        IfTypeMut {
            link_obj_type: Some(vec![429, 427, 0]),
            link_obj_number: Some(vec![10, 10, 0]),
            ..Default::default()
        },
    );
    c.main_modal_id = 3824;
    c.side_modal_id = -1;
}

/// Two stock slots share the display name "Priest gown" (the biohazard top
/// 426 and robe 428). Buy acts on the requested obj id's own row, and a
/// name-only caller refuses naming both candidates instead of guessing.
#[test]
fn a_shared_display_name_never_selects_a_shop_row() {
    let mut s = scene();
    plant_shop_shared_display_name(&mut s.client);
    let snap = rebuild(&mut s.client);
    assert!(snap.shop().open);
    assert_eq!(snap.shop().stock.len(), 2);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.shop_buy(
            ShopRow {
                id: 426,
                slot: 1,
                component: 3900,
            },
            1,
        ) {
            SendResult::Sent { .. } => {}
            SendResult::Refused { reason, .. } => panic!("the top refused: {reason:?}"),
        }
        match ix.shop_buy_by_name("Priest gown", 1) {
            Err(ShopNameError::Ambiguous(candidates)) => {
                let ids = candidates.iter().map(|c| c.id).collect::<Vec<_>>();
                assert_eq!(ids, vec![428, 426], "every candidate is named");
                assert!(candidates.iter().all(|c| c.name == "Priest gown"));
            }
            other => panic!("a shared display name must refuse, got {other:?}"),
        }
    }
    assert_eq!(
        rec.menus,
        vec![(0, MiniMenuAction::INV_BUTTON2, 426, 1, 3900)],
        "the top's own row, never the first same-name slot"
    );
    assert_eq!(rec.actions, vec![0]);
}

/// Two held pack rows share the display name "Priest gown" (obj 426 at slot
/// 0, obj 428 at slot 1). The exact obj id selects its own row; a name-only
/// selector refuses naming both candidates instead of guessing.
#[test]
fn a_shared_display_name_never_selects_a_pack_row() {
    let mut snap = GameSnapshot::new();
    let held = |id: i32, slot: i32| ItemView {
        def: ItemDefView {
            id,
            name: Some("Priest gown".into()),
            ..item_def()
        },
        container: ItemContainer::Inventory,
        action_family: ItemActionFamily::Held,
        slot,
        count: 1,
        actions: vec![Some("Wear".into())],
        component_id: 500,
    };
    snap.seed_inventory(vec![held(426, 0), held(428, 1)], 28);

    assert_eq!(
        api::interact::pack_row_by_id(&snap, 426, Some(0)),
        Ok(PackRow { id: 426, slot: 0 }),
        "the exact obj id selects its own row"
    );
    assert_eq!(
        api::interact::pack_row_by_id(&snap, 426, None),
        Ok(PackRow { id: 426, slot: 0 }),
        "without a slot the first row of that obj is kept"
    );
    assert_eq!(
        api::interact::pack_row_by_id(&snap, 426, Some(1)),
        Err(PackNameError::NoMatch),
        "a wrong slot never falls back to the same id elsewhere"
    );
    match api::interact::pack_row_by_name(&snap, "priest GOWN") {
        Err(PackNameError::Ambiguous(candidates)) => {
            let ids = candidates.iter().map(|c| c.id).collect::<Vec<_>>();
            assert_eq!(ids, vec![426, 428], "every candidate is named");
            assert!(candidates.iter().all(|c| c.name == "Priest gown"));
        }
        other => panic!("a shared display name must refuse, got {other:?}"),
    }
    assert_eq!(
        api::interact::pack_row_by_name(&snap, "Shark"),
        Err(PackNameError::NoMatch)
    );
}

/// `Shop.buy` presses only the stock container's fixed Buy 1/5/10 slots:
/// the shared-name pack row is never the target, and a non-fixed amount or a
/// row that is gone refuses before any packet.
#[test]
fn shop_buy_presses_buy_slots_on_the_stock_container_only() {
    let mut s = scene();
    plant_shop(&mut s.client);
    let snap = rebuild(&mut s.client);
    assert!(snap.shop().open);
    assert_eq!(snap.shop().stock.len(), 2);
    assert!(snap.shop().player_available);
    let pot = ShopRow {
        id: 4,
        slot: 0,
        component: 3900,
    };
    let rope = ShopRow {
        id: 5,
        slot: 1,
        component: 3900,
    };
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        for (row, chunk, operation) in [(pot, 1, 2), (rope, 10, 4)] {
            match ix.shop_buy(row, chunk) {
                SendResult::Sent { command, .. } => {
                    assert!(
                        matches!(command, WireCommand::Op { operation: op, .. } if op == operation),
                        "Buy {chunk} must use iop[{operation}]"
                    );
                }
                SendResult::Refused { reason, .. } => panic!("{row:?} refused: {reason:?}"),
            }
        }
        assert!(matches!(
            ix.shop_buy(pot, 7),
            SendResult::Refused {
                reason: SendReason::InvalidCount,
                ..
            }
        ));
        // The same display name on the pack row never stands in for a stock
        // row; a name-only lookup of a missing row also refuses.
        assert!(matches!(
            ix.shop_buy_by_name("Shark", 1),
            Err(ShopNameError::NoMatch)
        ));
        assert!(matches!(
            ix.shop_buy(
                ShopRow {
                    id: 99,
                    slot: 0,
                    component: 3900,
                },
                1
            ),
            SendResult::Refused {
                reason: SendReason::StaleTarget,
                ..
            }
        ));
    }
    assert_eq!(
        rec.menus,
        vec![
            (0, MiniMenuAction::INV_BUTTON2, 4, 0, 3900),
            (0, MiniMenuAction::INV_BUTTON4, 5, 1, 3900),
        ],
        "Buy 1 then Buy 10 as inv-button ops at the stock rows' own id/slot and component 3900"
    );
    assert_eq!(rec.actions, vec![0, 0]);
}

/// `Shop.sell` presses only the shop's player pack (3823) rows, even when
/// the stock holds the same name.
#[test]
fn shop_sell_presses_sell_slots_on_the_shop_player_pack() {
    let mut s = scene();
    plant_shop(&mut s.client);
    let snap = rebuild(&mut s.client);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        match ix.shop_sell(
            ShopRow {
                id: 6,
                slot: 0,
                component: 3823,
            },
            5,
        ) {
            SendResult::Sent { command, .. } => {
                assert!(matches!(command, WireCommand::Op { operation: 3, .. }));
            }
            SendResult::Refused { reason, .. } => panic!("refused: {reason:?}"),
        }
        // The stock's own "Pot"/"Rope" rows are not in the player pack: Sell
        // never falls back to them, by id or by name.
        assert!(matches!(
            ix.shop_sell(
                ShopRow {
                    id: 5,
                    slot: 1,
                    component: 3900,
                },
                1
            ),
            SendResult::Refused {
                reason: SendReason::StaleTarget,
                ..
            }
        ));
        assert!(matches!(
            ix.shop_sell_by_name("Rope", 1),
            Err(ShopNameError::NoMatch)
        ));
    }
    assert_eq!(
        rec.menus,
        vec![(0, MiniMenuAction::INV_BUTTON3, 6, 0, 3823)],
        "Sell 5 acts on the pack's own Pot row at component 3823"
    );
    assert_eq!(rec.actions, vec![0]);
}

/// Both shop transfers refuse before any packet while the shop modal is down.
#[test]
fn shop_ops_refuse_without_an_open_shop() {
    let mut s = scene();
    let snap = rebuild(&mut s.client);
    let pot = ShopRow {
        id: 4,
        slot: 0,
        component: 3900,
    };
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.shop_buy(pot, 1),
            SendResult::Refused {
                reason: SendReason::NoModalOpen,
                ..
            }
        ));
        assert!(matches!(
            ix.shop_sell(pot, 1),
            SendResult::Refused {
                reason: SendReason::NoModalOpen,
                ..
            }
        ));
        assert!(matches!(
            ix.shop_buy_by_name("Pot", 1),
            Ok(SendResult::Refused {
                reason: SendReason::NoModalOpen,
                ..
            })
        ));
        assert!(matches!(
            ix.shop_sell_by_name("Pot", 1),
            Ok(SendResult::Refused {
                reason: SendReason::NoModalOpen,
                ..
            })
        ));
    }
    assert!(rec.menus.is_empty() && rec.actions.is_empty());
}

/// A shop whose side interface was never decoded posts no player pack: Sell
/// fails closed on the empty container instead of guessing the backpack.
#[test]
fn shop_sell_refuses_without_a_posted_player_pack() {
    let mut s = scene();
    let cache = Arc::get_mut(&mut s.client.cache).expect("sole cache owner");
    cache.objs.resize(7, ObjType::default());
    cache.objs[4] = ObjType {
        id: 4,
        name: "Pot".into(),
        ..Default::default()
    };
    set_iface(
        &mut s.client,
        3824,
        IfType {
            id: 3824,
            layer_id: 3824,
            r#type: ComponentType::TYPE_LAYER,
            ..Default::default()
        },
    );
    set_iface(
        &mut s.client,
        3900,
        IfType {
            id: 3900,
            layer_id: 3824,
            r#type: ComponentType::TYPE_INV,
            iop: [
                Some("Value".into()),
                Some("Buy 1".into()),
                Some("Buy 5".into()),
                Some("Buy 10".into()),
                None,
            ],
            ..Default::default()
        },
    );
    set_iface_mut(
        &mut s.client,
        3900,
        IfTypeMut {
            link_obj_type: Some(vec![4, 0]),
            link_obj_number: Some(vec![100, 0]),
            ..Default::default()
        },
    );
    s.client.main_modal_id = 3824;
    s.client.side_modal_id = -1;
    let snap = rebuild(&mut s.client);
    assert!(snap.shop().open);
    assert!(!snap.shop().player_available);
    let mut rec = Recorder::default();
    {
        let mut ix = Interactions::new(&snap, &mut rec);
        assert!(matches!(
            ix.shop_sell_by_name("Pot", 1),
            Err(ShopNameError::NoMatch)
        ));
    }
    assert!(rec.menus.is_empty() && rec.actions.is_empty());
}

#[test]
fn nearest_booth_real_diagonal_ties_choose_only_an_operable_nearest() {
    for has_orthogonal_tie in [true, false] {
        let mut s = scene();
        s.client.local_player = Some(ClientPlayer::at(5, 5));
        // Scene sweep sees (4,4) before (5,4), matching the native bank
        // row's diagonal-before-orthogonal ordering. Both are distance one.
        let placements = [(2213, 4, 4), (2214, 6, 4), (2215, 7, 5), (2216, 5, 4)];
        for (id, x, z) in placements {
            if id == 2216 && !has_orthogonal_tie {
                continue;
            }
            let typecode = 0x4000_0000 + (id << 14) + x + (z << 7);
            s.client
                .world
                .set_wall(0, x, z, 0, 0, 0, typecode, 10, 0, 0, 0, 0);
            let cache = Arc::get_mut(&mut s.client.cache).expect("sole cache owner");
            while cache.locs.len() <= id as usize {
                cache.locs.push(LocType::default());
            }
            cache.locs[id as usize] = LocType {
                id,
                name: "Bank booth".into(),
                op: vec![None, Some("Use-quickly".into()), None, None, None],
                ..Default::default()
            };
        }
        let snap = rebuild(&mut s.client);
        let old_selection = snap.nearest_use_quickly_booth().expect("nearest booth");
        assert_eq!(
            old_selection.id, 2213,
            "first nearest must really be diagonal"
        );
        assert_eq!(
            old_selection.tile,
            WorldTile {
                x: 3204,
                z: 3204,
                level: 0
            }
        );
        let mut rec = Recorder {
            base: (3200, 3200),
            ..Recorder::default()
        };
        let mut ix = Interactions::new(&snap, &mut rec);
        // The pre-fix path selected this exact diagonal and refused. Exact
        // APIs must still refuse it, even when another booth is reachable.
        assert!(matches!(
            ix.open_booth_at(old_selection.tile, old_selection.id),
            SendResult::Refused {
                reason: SendReason::Unreachable,
                ..
            }
        ));
        let result = ix.open_nearest_booth();
        if has_orthogonal_tie {
            assert!(matches!(result, SendResult::Sent { .. }));
            let expected_typecode = 0x4000_0000 + (2216 << 14) + 5 + (4 << 7);
            assert_eq!(
                rec.menus,
                vec![(0, MiniMenuAction::OP_LOC2, expected_typecode, 5, 4)]
            );
        } else {
            assert!(matches!(
                result,
                SendResult::Refused {
                    reason: SendReason::Unreachable,
                    ..
                }
            ));
            assert!(
                rec.menus.is_empty(),
                "no eligible nearest tie must dispatch nothing"
            );
        }
    }
}

fn idle_npc_snapshot() -> GameSnapshot {
    let mut s = scene();
    plant_npc_type(
        &mut s.client,
        9,
        "Guard",
        &["Attack", "Pickpocket", "Examine"],
    );
    plant_npc(&mut s.client, 7, 9);
    rebuild(&mut s.client)
}

fn idle_client(revision: ClientRevision) -> Client {
    let mut c = Client::new_with_revision(cfg(), revision);
    c.ingame = true;
    c.local_player = Some(ClientPlayer::at(5, 5));
    c.npc[7] = Some(Box::new(ClientNpc::at(5, 5)));
    c.shell.idle_cycles = 4500;
    c.last_outbound = std::time::Instant::now();
    c
}

fn idle_timer_opcode(revision: ClientRevision) -> u8 {
    client::io::map_client_prot(revision, ClientProt::IDLE_TIMER).id as u8
}

fn game_loop_wrote_idle_timer(c: &Client) -> bool {
    c.out.data()[..c.out.pos].contains(&idle_timer_opcode(c.revision()))
}

/// Successful OPNPC through the real Client driver resets shell idle on
/// both shared revision bindings.
#[test]
fn successful_opnpc_resets_idle_on_real_client_driver() {
    let snap = idle_npc_snapshot();
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let mut driver = idle_client(revision);
        assert!(matches!(
            Interactions::new(&snap, &mut driver).interact(
                OpTarget::Npc(&snap.npcs()[0]),
                ActionSpec::Label("Pickpocket".into()),
            ),
            SendResult::Sent { .. }
        ));
        assert!(driver.out.pos > 0, "{revision:?} must emit OPNPC");
        assert_eq!(
            driver.shell.idle_cycles, 0,
            "{revision:?} accepted OPNPC must count as input"
        );
    }
}

/// Refused/unsupported/noop/local/background writes must not look like input.
#[test]
fn rejected_noop_and_background_paths_do_not_reset_idle() {
    let snap = idle_npc_snapshot();
    let mut refused = idle_client(ClientRevision::R289);
    assert!(matches!(
        Interactions::new(&snap, &mut refused).interact(
            OpTarget::Npc(&snap.npcs()[0]),
            ActionSpec::Operation(MAX_OPERATIONS + 1),
        ),
        SendResult::Refused {
            reason: SendReason::InvalidAction,
            ..
        }
    ));
    assert_eq!(refused.out.pos, 0);
    assert_eq!(refused.shell.idle_cycles, 4500);

    let mut no_route = idle_client(ClientRevision::R289);
    no_route.local_player = None;
    assert!(!walk(&mut no_route, 10, 10));
    assert_eq!(no_route.shell.idle_cycles, 4500);

    let mut tab = idle_client(ClientRevision::R289);
    tab.side_icon[5] = 700;
    assert!(tab.click_side_tab(5));
    assert_eq!(tab.out.pos, 0);
    assert_eq!(tab.shell.idle_cycles, 4500);

    let mut cheater = idle_client(ClientRevision::R289);
    cheater.set_cheat_admission(client::CheatAdmission::Granted);
    assert_eq!(cheat(&mut cheater, "ping"), client::CheatSend::Sent);
    assert!(cheater.out.pos > 0, "cheat still writes CLIENT_CHEAT");
    assert_eq!(cheater.shell.idle_cycles, 4500);

    let mut keepalive = idle_client(ClientRevision::R289);
    keepalive.shell.idle_cycles = 100;
    keepalive.last_outbound = std::time::Instant::now() - std::time::Duration::from_secs(1);
    keepalive.out.pos = 0;
    keepalive.game_loop();
    assert_eq!(keepalive.shell.idle_cycles, 101);
    assert!(
        !game_loop_wrote_idle_timer(&keepalive),
        "NO_TIMEOUT must not reset idle or emit IDLE_TIMER"
    );
}

/// Close/walk free functions are input-class when the driver accepts them.
#[test]
fn accepted_walk_and_close_reset_idle_on_real_client_driver() {
    let mut walker = idle_client(ClientRevision::R289);
    assert!(walk(&mut walker, 6, 6));
    assert_eq!(walker.shell.idle_cycles, 0);

    let mut closer = idle_client(ClientRevision::R274);
    assert!(close_modal(&mut closer));
    assert_eq!(closer.shell.idle_cycles, 0);
}

/// Near-threshold OPNPC prevents a false IDLE_TIMER; an inactive client
/// still emits one. Threshold and packet identity stay client-owned.
#[test]
fn active_opnpc_avoids_idle_timer_inactive_client_still_emits() {
    let snap = idle_npc_snapshot();
    let mut active = idle_client(ClientRevision::R289);
    assert!(matches!(
        Interactions::new(&snap, &mut active)
            .interact(OpTarget::Npc(&snap.npcs()[0]), ActionSpec::Operation(2),),
        SendResult::Sent { .. }
    ));
    assert_eq!(active.shell.idle_cycles, 0);
    active.out.pos = 0;
    active.last_outbound = std::time::Instant::now();
    active.game_loop();
    assert_eq!(active.shell.idle_cycles, 1);
    assert!(
        !game_loop_wrote_idle_timer(&active),
        "accepted OPNPC must not still trip IDLE_TIMER"
    );

    let mut idle = idle_client(ClientRevision::R289);
    idle.out.pos = 0;
    idle.last_outbound = std::time::Instant::now();
    idle.game_loop();
    assert_eq!(idle.shell.idle_cycles, 4001);
    assert!(
        game_loop_wrote_idle_timer(&idle),
        "inactive 289 client must still reach IDLE_TIMER"
    );

    let mut legacy = idle_client(ClientRevision::R274);
    legacy.out.pos = 0;
    legacy.last_outbound = std::time::Instant::now();
    legacy.game_loop();
    assert_eq!(legacy.shell.idle_cycles, 4001);
    assert!(
        game_loop_wrote_idle_timer(&legacy),
        "inactive 274 client must still reach IDLE_TIMER"
    );
}

#[test]
fn native_menu_refusals_never_fall_back_to_synthetic_rows() {
    let mut s = scene();
    plant_npc_type(&mut s.client, 9, "Guide", &["Talk-to"]);
    plant_npc(&mut s.client, 7, 9);
    set_iface(
        &mut s.client,
        200,
        IfType {
            id: 200,
            layer_id: 200,
            r#type: ComponentType::TYPE_LAYER,
            children: Some(vec![201, 202]),
            ..Default::default()
        },
    );
    for (id, button_type, text) in [
        (201, ButtonType::BUTTON_CONTINUE, "Continue"),
        (202, ButtonType::BUTTON_OK, "Yes."),
    ] {
        set_iface(
            &mut s.client,
            id,
            IfType {
                id: id as i32,
                layer_id: 200,
                r#type: ComponentType::TYPE_TEXT,
                ..Default::default()
            },
        );
        set_iface_mut(
            &mut s.client,
            id,
            IfTypeMut {
                button_type,
                text: text.into(),
                ..Default::default()
            },
        );
    }
    s.client.chat_modal_id = 200;
    let snap = rebuild(&mut s.client);
    for reason in [
        SendReason::MenuUnavailable,
        SendReason::MenuAmbiguous,
        SendReason::MenuIneligible,
        SendReason::StaleSession,
        SendReason::StaleScene,
        SendReason::StaleTarget,
    ] {
        let mut rec = Recorder {
            native_refusal: Some(reason),
            ..Default::default()
        };
        {
            let mut ix = Interactions::new(&snap, &mut rec);
            for result in [
                ix.interact(OpTarget::Npc(&snap.npcs()[0]), ActionSpec::Operation(1)),
                ix.answer_choice(1),
                ix.continue_dialog(None),
            ] {
                assert!(matches!(
                    result,
                    SendResult::Refused { reason: actual, .. } if actual == reason
                ));
            }
        }
        assert_eq!(rec.native_rows.len(), 3);
        assert!(rec.menus.is_empty());
        assert!(rec.actions.is_empty());
    }
}
