//! Per-row effects for the legal named outbound packets.
//!
//! [`effects`] accepts a validated [`Send`](super::Send), not a selected
//! [`ClientProt`](super::ClientProt). `Send` retains the named packet identity while
//! `write_for_revision` maps that identity to the selected wire row. This keeps revision-
//! specific opcode and length collisions out of the effects lookup.
//!
//! [`Effect`] distinguishes proven effects, proven absence, and outcomes that depend on
//! content scripts. A content-dependent effect is never reported as [`Effect::No`].
//! [`PacketEffects`] describes engine-reachable effects, not effects guaranteed by every
//! send. The two punishment marks below also include wire-valid but protocol-invalid
//! inputs.
//!
//! The table includes two server-side punishment paths that typed builders refuse:
//! malformed `REPORT_ABUSE` reasons and invalid-base-37 `MESSAGE_PRIVATE` names request
//! a 48-hour sender ban. These remain relevant when describing the engine handler,
//! although validated `Send` values cannot encode those malformed inputs.
//!
//! Citations use paths below `engine/src`.
//! Handler files are in `network/game/client/handler`. The registry is
//! `network/game/client/ClientGameProtRepository.ts`. `Player.ts` and
//! `NetworkPlayer.ts` are in `engine/entity`, `InputTracking.ts` is in
//! `engine/entity/tracking`, and `World.ts` is in `engine`.

use super::wire::ClientProt;
use super::Send;

/// Evidence status for one possible server-side effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// The engine handler can produce the effect for some input.
    ///
    /// The `REPORT_ABUSE` and `MESSAGE_PRIVATE` punishment paths also include documented
    /// wire-valid but protocol-invalid values. This does not mean every send causes the
    /// effect.
    Yes,
    /// The engine handler path establishes that this effect cannot occur.
    No,
    /// A content script may or may not produce this effect.
    ///
    /// Consumers must not treat this as absence or as a guaranteed effect.
    DependsOnContent,
}

/// What the engine can do with one named outbound packet.
///
/// Each field classifies what the engine can do with this packet. `Effect::Yes` means
/// the outcome is possible, not guaranteed for every send. The two punishment marks for
/// malformed values are wire-valid but protocol-invalid. Content-dispatched rows use
/// [`Effect::DependsOnContent`] for effects not proven directly by their handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketEffects {
    /// Whether this packet can cause an account-level punishment.
    ///
    /// The punishment may target the sender or another account.
    pub account_punishment: Effect,
    /// Whether this packet can mutate account state that survives the session.
    pub persistent: Effect,
    /// Whether this packet can act on or deliver an effect to another account.
    pub cross_player: Effect,
    /// Whether this packet can end the sender's or another account's session.
    pub logout: Effect,
}

const NO_EFFECTS: PacketEffects = PacketEffects {
    account_punishment: Effect::No,
    persistent: Effect::No,
    cross_player: Effect::No,
    logout: Effect::No,
};

const CONTENT_DEPENDENT: PacketEffects = PacketEffects {
    account_punishment: Effect::DependsOnContent,
    persistent: Effect::DependsOnContent,
    cross_player: Effect::DependsOnContent,
    logout: Effect::DependsOnContent,
};

const PLAYER_CONTENT_DEPENDENT: PacketEffects = PacketEffects {
    account_punishment: Effect::DependsOnContent,
    persistent: Effect::DependsOnContent,
    cross_player: Effect::Yes,
    logout: Effect::DependsOnContent,
};

const LOGOUT_ONLY: PacketEffects = PacketEffects {
    logout: Effect::Yes,
    ..NO_EFFECTS
};

const PERSISTENT_AND_CROSS_PLAYER: PacketEffects = PacketEffects {
    persistent: Effect::Yes,
    cross_player: Effect::Yes,
    ..NO_EFFECTS
};

const PUBLIC_MESSAGE: PacketEffects = PacketEffects {
    cross_player: Effect::Yes,
    ..NO_EFFECTS
};

const ALL_EFFECTS: PacketEffects = PacketEffects {
    account_punishment: Effect::Yes,
    persistent: Effect::Yes,
    cross_player: Effect::Yes,
    logout: Effect::Yes,
};

/// Per-row [`PacketEffects`] for all 82 legal named packets, in
/// [`LEGAL_SEND`](super::LEGAL_SEND) order.
///
/// Each row's note records why its `No` values are supported or why its outcomes depend
/// on content. The cited engine files are read-only source evidence.
const KNOWN: [(ClientProt, PacketEffects); 82] = [
    // No: no decoder is bound for NO_TIMEOUT (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` consumes a packet only through a registered decoder.
    (ClientProt::NO_TIMEOUT, NO_EFFECTS),
    // No for punishment, persistence, and cross-player effects: the handler only sets
    // `requestIdleLogout` (`IdleTimerHandler.ts:7-13`).
    (ClientProt::IDLE_TIMER, LOGOUT_ONLY),
    // No for all four effects: this only queues session input telemetry
    // (`EventMouseClickHandler.ts:6-9`, `InputTracking.ts:75-86`).
    (ClientProt::EVENT_MOUSE_CLICK, NO_EFFECTS),
    // No for all four effects: this only queues session input telemetry
    // (`EventMouseMoveHandler.ts:6-9`, `InputTracking.ts:88-100`).
    (ClientProt::EVENT_MOUSE_MOVE, NO_EFFECTS),
    // No for all four effects: this only queues session input telemetry
    // (`EventAppletFocusHandler.ts:6-9`, `InputTracking.ts:62-73`).
    (ClientProt::EVENT_APPLET_FOCUS, NO_EFFECTS),
    // No for all four effects: this only queues session input telemetry
    // (`EventCameraPositionHandler.ts:6-9`, `InputTracking.ts:48-60`).
    (ClientProt::EVENT_CAMERA_POSITION, NO_EFFECTS),
    // No: no decoder is bound for ANTICHEAT_OPLOGIC1 (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::ANTICHEAT_OPLOGIC1, NO_EFFECTS),
    // No: no decoder is bound for ANTICHEAT_OPLOGIC2 (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::ANTICHEAT_OPLOGIC2, NO_EFFECTS),
    // No: no decoder is bound for ANTICHEAT_OPLOGIC3 (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::ANTICHEAT_OPLOGIC3, NO_EFFECTS),
    // No: no decoder is bound for ANTICHEAT_OPLOGIC4 (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::ANTICHEAT_OPLOGIC4, NO_EFFECTS),
    // No: no decoder is bound for ANTICHEAT_OPLOGIC5 (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::ANTICHEAT_OPLOGIC5, NO_EFFECTS),
    // No: no decoder is bound for ANTICHEAT_OPLOGIC6 (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::ANTICHEAT_OPLOGIC6, NO_EFFECTS),
    // No: no decoder is bound for ANTICHEAT_OPLOGIC7 (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::ANTICHEAT_OPLOGIC7, NO_EFFECTS),
    // No: no decoder is bound for ANTICHEAT_OPLOGIC8 (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::ANTICHEAT_OPLOGIC8, NO_EFFECTS),
    // No: no decoder is bound for ANTICHEAT_OPLOGIC9 (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::ANTICHEAT_OPLOGIC9, NO_EFFECTS),
    // No: no decoder is bound for ANTICHEAT_CYCLELOGIC1 (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::ANTICHEAT_CYCLELOGIC1, NO_EFFECTS),
    // No: no decoder is bound for ANTICHEAT_CYCLELOGIC2 (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::ANTICHEAT_CYCLELOGIC2, NO_EFFECTS),
    // No: no decoder is bound for ANTICHEAT_CYCLELOGIC3 (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::ANTICHEAT_CYCLELOGIC3, NO_EFFECTS),
    // No: no decoder is bound for ANTICHEAT_CYCLELOGIC4 (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::ANTICHEAT_CYCLELOGIC4, NO_EFFECTS),
    // No: no decoder is bound for ANTICHEAT_CYCLELOGIC5 (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::ANTICHEAT_CYCLELOGIC5, NO_EFFECTS),
    // No: no decoder is bound for ANTICHEAT_CYCLELOGIC6 (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::ANTICHEAT_CYCLELOGIC6, NO_EFFECTS),
    // No: no decoder is bound for ANTICHEAT_CYCLELOGIC7 (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::ANTICHEAT_CYCLELOGIC7, NO_EFFECTS),
    // Depends on content: the handler schedules the object option trigger
    // (`OpObjHandler.ts:44-48`), executed as a script by `Player.ts:1165-1176`.
    (ClientProt::OPOBJ1, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the object option trigger
    // (`OpObjHandler.ts:44-48`), executed as a script by `Player.ts:1165-1176`.
    (ClientProt::OPOBJ2, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the object option trigger
    // (`OpObjHandler.ts:44-48`), executed as a script by `Player.ts:1165-1176`.
    (ClientProt::OPOBJ3, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the object option trigger
    // (`OpObjHandler.ts:44-48`), executed as a script by `Player.ts:1165-1176`.
    (ClientProt::OPOBJ4, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the object option trigger
    // (`OpObjHandler.ts:44-48`), executed as a script by `Player.ts:1165-1176`.
    (ClientProt::OPOBJ5, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the spell-on-object trigger
    // (`OpObjTHandler.ts:48-51`), executed by `Player.ts:1165-1176`.
    (ClientProt::OPOBJT, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the item-on-object trigger
    // (`OpObjUHandler.ts:76-81`), executed by `Player.ts:1165-1176`.
    (ClientProt::OPOBJU, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the NPC option trigger
    // (`OpNpcHandler.ts:46-50`), executed as a script by `Player.ts:1165-1176`.
    (ClientProt::OPNPC1, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the NPC option trigger
    // (`OpNpcHandler.ts:46-50`), executed as a script by `Player.ts:1165-1176`.
    (ClientProt::OPNPC2, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the NPC option trigger
    // (`OpNpcHandler.ts:46-50`), executed as a script by `Player.ts:1165-1176`.
    (ClientProt::OPNPC3, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the NPC option trigger
    // (`OpNpcHandler.ts:46-50`), executed as a script by `Player.ts:1165-1176`.
    (ClientProt::OPNPC4, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the NPC option trigger
    // (`OpNpcHandler.ts:46-50`), executed as a script by `Player.ts:1165-1176`.
    (ClientProt::OPNPC5, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the spell-on-NPC trigger
    // (`OpNpcTHandler.ts:50-53`), executed by `Player.ts:1165-1176`.
    (ClientProt::OPNPCT, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the item-on-NPC trigger
    // (`OpNpcUHandler.ts:78-83`), executed by `Player.ts:1165-1176`.
    (ClientProt::OPNPCU, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the location option trigger
    // (`OpLocHandler.ts:52-56`), executed as a script by `Player.ts:1165-1176`.
    (ClientProt::OPLOC1, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the location option trigger
    // (`OpLocHandler.ts:52-56`), executed as a script by `Player.ts:1165-1176`.
    (ClientProt::OPLOC2, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the location option trigger
    // (`OpLocHandler.ts:52-56`), executed as a script by `Player.ts:1165-1176`.
    (ClientProt::OPLOC3, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the location option trigger
    // (`OpLocHandler.ts:52-56`), executed as a script by `Player.ts:1165-1176`.
    (ClientProt::OPLOC4, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the location option trigger
    // (`OpLocHandler.ts:52-56`), executed as a script by `Player.ts:1165-1176`.
    (ClientProt::OPLOC5, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the spell-on-location trigger
    // (`OpLocTHandler.ts:48-51`), executed by `Player.ts:1165-1176`.
    (ClientProt::OPLOCT, CONTENT_DEPENDENT),
    // Depends on content: the handler schedules the item-on-location trigger
    // (`OpLocUHandler.ts:76-81`), executed by `Player.ts:1165-1176`.
    (ClientProt::OPLOCU, CONTENT_DEPENDENT),
    // Cross-player is direct; the operation trigger is content-dependent
    // (`OpPlayerHandler.ts:34-40`, `Player.ts:1165-1176`).
    (ClientProt::OPPLAYER1, PLAYER_CONTENT_DEPENDENT),
    // Cross-player is direct; the operation trigger is content-dependent
    // (`OpPlayerHandler.ts:34-40`, `Player.ts:1165-1176`).
    (ClientProt::OPPLAYER2, PLAYER_CONTENT_DEPENDENT),
    // Cross-player is direct; the operation trigger is content-dependent
    // (`OpPlayerHandler.ts:34-40`, `Player.ts:1165-1176`).
    (ClientProt::OPPLAYER3, PLAYER_CONTENT_DEPENDENT),
    // Cross-player is direct; the operation trigger is content-dependent
    // (`OpPlayerHandler.ts:34-40`, `Player.ts:1165-1176`).
    (ClientProt::OPPLAYER4, PLAYER_CONTENT_DEPENDENT),
    // Cross-player is direct; the operation trigger is content-dependent
    // (`OpPlayerHandler.ts:34-40`, `Player.ts:1165-1176`).
    (ClientProt::OPPLAYER5, PLAYER_CONTENT_DEPENDENT),
    // Cross-player is direct; the spell-on-player trigger is content-dependent
    // (`OpPlayerTHandler.ts:46-49`, `Player.ts:1165-1176`).
    (ClientProt::OPPLAYERT, PLAYER_CONTENT_DEPENDENT),
    // Cross-player is direct; the item-on-player trigger is content-dependent
    // (`OpPlayerUHandler.ts:74-79`, `Player.ts:1165-1176`).
    (ClientProt::OPPLAYERU, PLAYER_CONTENT_DEPENDENT),
    // Depends on content: inventory operations resolve their configured script
    // (`OpHeldHandler.ts:65-73`).
    (ClientProt::OPHELD1, CONTENT_DEPENDENT),
    // Depends on content: inventory operations resolve their configured script
    // (`OpHeldHandler.ts:65-73`).
    (ClientProt::OPHELD2, CONTENT_DEPENDENT),
    // Depends on content: inventory operations resolve their configured script
    // (`OpHeldHandler.ts:65-73`).
    (ClientProt::OPHELD3, CONTENT_DEPENDENT),
    // Depends on content: inventory operations resolve their configured script
    // (`OpHeldHandler.ts:65-73`).
    (ClientProt::OPHELD4, CONTENT_DEPENDENT),
    // Depends on content: inventory operations resolve their configured script
    // (`OpHeldHandler.ts:65-73`).
    (ClientProt::OPHELD5, CONTENT_DEPENDENT),
    // Depends on content: the spell-on-held handler resolves and executes a script
    // (`OpHeldTHandler.ts:61-73`).
    (ClientProt::OPHELDT, CONTENT_DEPENDENT),
    // Depends on content: the item-on-held handler resolves and executes a script
    // (`OpHeldUHandler.ts:93-118`).
    (ClientProt::OPHELDU, CONTENT_DEPENDENT),
    // Depends on content: each inventory option resolves a content script
    // (`InvButtonHandler.ts:51-60`).
    (ClientProt::INV_BUTTON1, CONTENT_DEPENDENT),
    // Depends on content: each inventory option resolves a content script
    // (`InvButtonHandler.ts:51-60`).
    (ClientProt::INV_BUTTON2, CONTENT_DEPENDENT),
    // Depends on content: each inventory option resolves a content script
    // (`InvButtonHandler.ts:51-60`).
    (ClientProt::INV_BUTTON3, CONTENT_DEPENDENT),
    // Depends on content: each inventory option resolves a content script
    // (`InvButtonHandler.ts:51-60`).
    (ClientProt::INV_BUTTON4, CONTENT_DEPENDENT),
    // Depends on content: each inventory option resolves a content script
    // (`InvButtonHandler.ts:51-60`).
    (ClientProt::INV_BUTTON5, CONTENT_DEPENDENT),
    // Depends on content: the visible button resumes or selects an interface script
    // (`IfButtonHandler.ts:24-37`).
    (ClientProt::IF_BUTTON, CONTENT_DEPENDENT),
    // Depends on content: this resumes a paused script
    // (`ResumePauseButtonHandler.ts:7-13`).
    (ClientProt::RESUME_PAUSEBUTTON, CONTENT_DEPENDENT),
    // Depends on content: deferred modal close can run IF_CLOSE scripts and cancel
    // suspended scripts (`CloseModalHandler.ts:6-14`, `Player.ts:760-807,874-885`).
    (ClientProt::CLOSE_MODAL, CONTENT_DEPENDENT),
    // Depends on content: the count value is assigned to and resumes the active script
    // (`ResumePCountDialogHandler.ts:7-16`).
    (ClientProt::RESUME_P_COUNTDIALOG, CONTENT_DEPENDENT),
    // Depends on content: the tutorial tab handler dispatches the tutorial script
    // (`TutClickSideHandler.ts:16-21`).
    (ClientProt::TUT_CLICKSIDE, CONTENT_DEPENDENT),
    // No: no decoder is bound for MAP_BUILD_COMPLETE (`ClientGameProtRepository.ts:108-172`);
    // `NetworkPlayer.ts:132-149` skips unregistered packet dispatch.
    (ClientProt::MAP_BUILD_COMPLETE, NO_EFFECTS),
    // Depends on content: movement can run walk triggers
    // (`MoveClickHandler.ts:41-54`, `Player.ts:1108-1116`).
    (ClientProt::MOVE_OPCLICK, CONTENT_DEPENDENT),
    // Yes: invalid reasons ban and log out the sender; accepted reports can persist a
    // report or mute and affect the named offender (`ReportAbuseHandler.ts:14-27`).
    (ClientProt::REPORT_ABUSE, ALL_EFFECTS),
    // Depends on content: movement can run walk triggers
    // (`MoveClickHandler.ts:41-54`, `Player.ts:1108-1116`).
    (ClientProt::MOVE_MINIMAPCLICK, CONTENT_DEPENDENT),
    // Depends on content: drag options dispatch an inventory script
    // (`InvButtonDHandler.ts:46-57`).
    (ClientProt::INV_BUTTOND, CONTENT_DEPENDENT),
    // No for punishment and logout: the handler only updates the persistent ignore list
    // (`IgnoreListDelHandler.ts:8-15`, `World.ts:1576-1583`).
    (ClientProt::IGNORELIST_DEL, PERSISTENT_AND_CROSS_PLAYER),
    // No for punishment and logout: the handler only updates the persistent ignore list
    // (`IgnoreListAddHandler.ts:8-15`, `World.ts:1567-1574`).
    (ClientProt::IGNORELIST_ADD, PERSISTENT_AND_CROSS_PLAYER),
    // No for punishment and logout: this saves the sender's appearance
    // (`IdkSaveDesignHandler.ts:52-56`) and broadcasts it through the appearance mask
    // (`Player.ts:1917-1920`).
    (ClientProt::IDK_SAVEDESIGN, PERSISTENT_AND_CROSS_PLAYER),
    // No for punishment and logout: this stores chat modes and notifies the friend
    // service (`ChatSetModeHandler.ts:7-13`); save persists those modes (`Player.ts:266-267`).
    (ClientProt::CHAT_SETMODE, PERSISTENT_AND_CROSS_PLAYER),
    // Yes: malformed names ban the sender (`MessagePrivateHandler.ts:22-24`),
    // persisting `account.banned_until` (`server/login/LoginServer.ts:492-503`).
    // Valid messages reach another player through the friend service (`World.ts:1647-1659`).
    (ClientProt::MESSAGE_PRIVATE, ALL_EFFECTS),
    // No for punishment and logout: this updates the persistent friend list
    // (`FriendListDelHandler.ts:8-15`, `World.ts:1558-1565`).
    (ClientProt::FRIENDLIST_DEL, PERSISTENT_AND_CROSS_PLAYER),
    // No for punishment and logout: this updates the persistent friend list
    // (`FriendListAddHandler.ts:8-15`, `World.ts:1549-1556`).
    (ClientProt::FRIENDLIST_ADD, PERSISTENT_AND_CROSS_PLAYER),
    // Yes: staff-gated commands can save account changes, target other users, punish,
    // and terminate sessions (`ClientCheatHandler.ts:39-55,445-448,499-502,666-698`).
    (ClientProt::CLIENT_CHEAT, ALL_EFFECTS),
    // No for punishment, persistence, and logout: this updates transient chat state and
    // publishes the message to nearby players (`MessagePublicHandler.ts:14-43`).
    (ClientProt::MESSAGE_PUBLIC, PUBLIC_MESSAGE),
    // Depends on content: movement can run walk triggers
    // (`MoveClickHandler.ts:41-54`, `Player.ts:1108-1116`).
    (ClientProt::MOVE_GAMECLICK, CONTENT_DEPENDENT),
];

/// Server-side effects for one validated named packet.
///
/// Looks up the identity retained by `send`, before revision selection. The selected
/// revision's raw opcode and length are never accepted by this API. Returns `None` only
/// if a future `Send` identity is absent from the closed metadata table.
///
/// ```compile_fail
/// use api::prot::effects::effects;
/// use api::domain::ClientRevision;
/// use api::prot::{map_client_prot, ClientProt};
///
/// let selected = map_client_prot(ClientRevision::R289, ClientProt::OPPLAYER4);
/// let _ = effects(selected);
/// ```
pub fn effects(send: &Send) -> Option<PacketEffects> {
    let named = send.named_packet();
    KNOWN
        .iter()
        .find(|(prot, _)| *prot == named)
        .map(|(_, row)| *row)
}
