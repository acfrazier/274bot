//! Per-row effects for the legal named outbound packets.
//!
//! [`effects`] accepts a validated [`Send`](super::Send), not a selected
//! [`ClientProt`](client::io::ClientProt). `Send` retains the named packet identity while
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

use super::Send;
use client::io::ClientProt;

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
/// Each row is proven from the engine handler for that packet; effects the handler
/// cannot produce stay [`Effect::No`], and content-scripted outcomes use
/// [`Effect::DependsOnContent`].
const KNOWN: [(ClientProt, PacketEffects); 82] = [
    (ClientProt::NO_TIMEOUT, NO_EFFECTS),
    (ClientProt::IDLE_TIMER, LOGOUT_ONLY),
    (ClientProt::EVENT_MOUSE_CLICK, NO_EFFECTS),
    (ClientProt::EVENT_MOUSE_MOVE, NO_EFFECTS),
    (ClientProt::EVENT_APPLET_FOCUS, NO_EFFECTS),
    (ClientProt::EVENT_CAMERA_POSITION, NO_EFFECTS),
    (ClientProt::ANTICHEAT_OPLOGIC1, NO_EFFECTS),
    (ClientProt::ANTICHEAT_OPLOGIC2, NO_EFFECTS),
    (ClientProt::ANTICHEAT_OPLOGIC3, NO_EFFECTS),
    (ClientProt::ANTICHEAT_OPLOGIC4, NO_EFFECTS),
    (ClientProt::ANTICHEAT_OPLOGIC5, NO_EFFECTS),
    (ClientProt::ANTICHEAT_OPLOGIC6, NO_EFFECTS),
    (ClientProt::ANTICHEAT_OPLOGIC7, NO_EFFECTS),
    (ClientProt::ANTICHEAT_OPLOGIC8, NO_EFFECTS),
    (ClientProt::ANTICHEAT_OPLOGIC9, NO_EFFECTS),
    (ClientProt::ANTICHEAT_CYCLELOGIC1, NO_EFFECTS),
    (ClientProt::ANTICHEAT_CYCLELOGIC2, NO_EFFECTS),
    (ClientProt::ANTICHEAT_CYCLELOGIC3, NO_EFFECTS),
    (ClientProt::ANTICHEAT_CYCLELOGIC4, NO_EFFECTS),
    (ClientProt::ANTICHEAT_CYCLELOGIC5, NO_EFFECTS),
    (ClientProt::ANTICHEAT_CYCLELOGIC6, NO_EFFECTS),
    (ClientProt::ANTICHEAT_CYCLELOGIC7, NO_EFFECTS),
    (ClientProt::OPOBJ1, CONTENT_DEPENDENT),
    (ClientProt::OPOBJ2, CONTENT_DEPENDENT),
    (ClientProt::OPOBJ3, CONTENT_DEPENDENT),
    (ClientProt::OPOBJ4, CONTENT_DEPENDENT),
    (ClientProt::OPOBJ5, CONTENT_DEPENDENT),
    (ClientProt::OPOBJT, CONTENT_DEPENDENT),
    (ClientProt::OPOBJU, CONTENT_DEPENDENT),
    (ClientProt::OPNPC1, CONTENT_DEPENDENT),
    (ClientProt::OPNPC2, CONTENT_DEPENDENT),
    (ClientProt::OPNPC3, CONTENT_DEPENDENT),
    (ClientProt::OPNPC4, CONTENT_DEPENDENT),
    (ClientProt::OPNPC5, CONTENT_DEPENDENT),
    (ClientProt::OPNPCT, CONTENT_DEPENDENT),
    (ClientProt::OPNPCU, CONTENT_DEPENDENT),
    (ClientProt::OPLOC1, CONTENT_DEPENDENT),
    (ClientProt::OPLOC2, CONTENT_DEPENDENT),
    (ClientProt::OPLOC3, CONTENT_DEPENDENT),
    (ClientProt::OPLOC4, CONTENT_DEPENDENT),
    (ClientProt::OPLOC5, CONTENT_DEPENDENT),
    (ClientProt::OPLOCT, CONTENT_DEPENDENT),
    (ClientProt::OPLOCU, CONTENT_DEPENDENT),
    (ClientProt::OPPLAYER1, PLAYER_CONTENT_DEPENDENT),
    (ClientProt::OPPLAYER2, PLAYER_CONTENT_DEPENDENT),
    (ClientProt::OPPLAYER3, PLAYER_CONTENT_DEPENDENT),
    (ClientProt::OPPLAYER4, PLAYER_CONTENT_DEPENDENT),
    (ClientProt::OPPLAYER5, PLAYER_CONTENT_DEPENDENT),
    (ClientProt::OPPLAYERT, PLAYER_CONTENT_DEPENDENT),
    (ClientProt::OPPLAYERU, PLAYER_CONTENT_DEPENDENT),
    (ClientProt::OPHELD1, CONTENT_DEPENDENT),
    (ClientProt::OPHELD2, CONTENT_DEPENDENT),
    (ClientProt::OPHELD3, CONTENT_DEPENDENT),
    (ClientProt::OPHELD4, CONTENT_DEPENDENT),
    (ClientProt::OPHELD5, CONTENT_DEPENDENT),
    (ClientProt::OPHELDT, CONTENT_DEPENDENT),
    (ClientProt::OPHELDU, CONTENT_DEPENDENT),
    (ClientProt::INV_BUTTON1, CONTENT_DEPENDENT),
    (ClientProt::INV_BUTTON2, CONTENT_DEPENDENT),
    (ClientProt::INV_BUTTON3, CONTENT_DEPENDENT),
    (ClientProt::INV_BUTTON4, CONTENT_DEPENDENT),
    (ClientProt::INV_BUTTON5, CONTENT_DEPENDENT),
    (ClientProt::IF_BUTTON, CONTENT_DEPENDENT),
    (ClientProt::RESUME_PAUSEBUTTON, CONTENT_DEPENDENT),
    (ClientProt::CLOSE_MODAL, CONTENT_DEPENDENT),
    (ClientProt::RESUME_P_COUNTDIALOG, CONTENT_DEPENDENT),
    (ClientProt::TUT_CLICKSIDE, CONTENT_DEPENDENT),
    (ClientProt::MAP_BUILD_COMPLETE, NO_EFFECTS),
    (ClientProt::MOVE_OPCLICK, CONTENT_DEPENDENT),
    (ClientProt::REPORT_ABUSE, ALL_EFFECTS),
    (ClientProt::MOVE_MINIMAPCLICK, CONTENT_DEPENDENT),
    (ClientProt::INV_BUTTOND, CONTENT_DEPENDENT),
    (ClientProt::IGNORELIST_DEL, PERSISTENT_AND_CROSS_PLAYER),
    (ClientProt::IGNORELIST_ADD, PERSISTENT_AND_CROSS_PLAYER),
    (ClientProt::IDK_SAVEDESIGN, PERSISTENT_AND_CROSS_PLAYER),
    (ClientProt::CHAT_SETMODE, PERSISTENT_AND_CROSS_PLAYER),
    (ClientProt::MESSAGE_PRIVATE, ALL_EFFECTS),
    (ClientProt::FRIENDLIST_DEL, PERSISTENT_AND_CROSS_PLAYER),
    (ClientProt::FRIENDLIST_ADD, PERSISTENT_AND_CROSS_PLAYER),
    (ClientProt::CLIENT_CHEAT, ALL_EFFECTS),
    (ClientProt::MESSAGE_PUBLIC, PUBLIC_MESSAGE),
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
/// use client::io::{map_client_prot, ClientProt, ClientRevision};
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
