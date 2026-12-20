//! Unified protocol revision descriptors, wire tables, and capability specs.
//!
//! All three supported protocol revisions (`R274`, `R289`, `R377`) are
//! described here in one place so client, IO, and render code read structured
//! revision metadata from [`ClientRevision::spec`] instead of scattering
//! ad-hoc `if revision.is_377()` / `is_289()` checks across subsystems.

use super::{ClientProt, ClientProt289, ClientProt377, ClientRevision};

/// Minimap player dot classification rule for a protocol revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MinimapDotMode {
    /// 274: online friend userhash match only.
    FriendHashOnly,
    /// 289: online friend userhash, overridden by team equality when both teams are nonzero.
    FriendHashOrTeam,
    /// 377: online friend case-insensitive name, else distinct team sprite (`mapdots5`).
    NameAndTeamSprite,
}

/// Declarative per-revision rules for non-wire behavior, UI strings, and
/// protocol capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RevisionSpec {
    /// Numeric wire version word (`274`, `289`, `377`).
    pub number: i32,
    /// Uses legacy (274/289) wire encoding rather than 377 transformed encoding.
    pub uses_legacy_wire: bool,
    /// Chat strip title for the third filter tab (`"Trade/duel"` vs `"Trade/compete"`).
    pub trade_tab_title: &'static str,
    /// Highest report-abuse reason client code (`612` on 274/289, `613` on 377).
    pub report_reason_end: i32,
    /// Client code for the moderator 48-hour mute toggle (`613` on 274/289, `620` on 377).
    pub report_mute_code: i32,
    /// Reject opening report-abuse while a main modal is already open (`289`/`377`).
    pub report_abuse_blocks_open_modal: bool,
    /// Supports tutorial chat overlay (`tut_com_message`) click/redraw handling (`274`/`289`).
    pub has_legacy_tutorial_overlay: bool,
    /// Supports Java 377 fullscreen dual-layer interfaces and resize mapping.
    pub has_fullscreen_interfaces: bool,
    /// Supports Java 377 login refusal codes `18` and `22..=26`.
    pub has_extended_login_responses: bool,
    /// Clears terrain map flags before rebuilding a scene (`377`).
    pub clears_map_flags_on_build: bool,
    /// Reports missing synth wave IDs via `EVENT_SYNTH_ERROR` (`377`).
    pub reports_synth_errors: bool,
    /// Emits `redraw_frame_packet_377` after full chrome redraw (`377`).
    pub emits_redraw_frame_packet: bool,
    /// Uses Java OnDemand keepalive (`274`/`377`).
    pub ondemand_java_keepalive: bool,
    /// OnDemand keepalive failure sets `packet_cycle = 5000` instead of reconnecting (`377`).
    pub ondemand_keepalive_delays_recovery: bool,
    /// Tracks R289 zone replay marks and ground-click trace (`289`).
    pub tracks_r289_zone_replay: bool,
    /// Enforces exact declared frame bounds on inbound legacy inventory/packet frames (`289`).
    pub strict_frame_bounds: bool,
    /// Supports extended public chat effect prefixes (`wave2:`, `shake:`, `slide:`, etc.).
    pub has_extended_chat_effects: bool,
    /// Public chat effect prefixes parsed for this revision (legacy path; R377 uses its own parser).
    pub chat_effect_prefixes: &'static [(&'static str, i32)],
    /// Uses wrapping arithmetic for stackable ground-object value sorting (`289`).
    pub wrapping_stack_cost: bool,
    /// Uses separate 377 media sprite tables (`Media377`, `headicons_hint`, 5 hitmarks).
    pub uses_split_377_media: bool,
    /// Number of hitmark sprites unpacked from `media` (`20` legacy, `5` on 377).
    pub hitmark_count: usize,
    /// Upper bound on NPC/player headicon indices (`20` legacy, `32` on 377).
    pub headicon_count: usize,
    /// `animate_interface` recurses into `TYPE_LAYER` (`377`) instead of `TYPE_UNUSED` (`274`/`289`).
    pub interface_anim_recurses_layers: bool,
    /// Padding added to interface sequence frame delays (`1` legacy, `0` on 377).
    pub interface_anim_frame_padding: i32,
    /// Rotates `TYPE_MODEL` interface components with nonzero `model_rotation` (`377`).
    pub interface_anim_rotates_models: bool,
    /// Minimap dot classification rule.
    pub minimap_dot_mode: MinimapDotMode,
}

const CHAT_EFFECTS_274: &[(&str, i32)] = &[("wave:", 1), ("scroll:", 2)];
const CHAT_EFFECTS_289: &[(&str, i32)] = &[
    ("wave2:", 2),
    ("wave:", 1),
    ("shake:", 3),
    ("scroll:", 4),
    ("slide:", 5),
];

pub const SPEC_274: RevisionSpec = RevisionSpec {
    number: 274,
    uses_legacy_wire: true,
    trade_tab_title: "Trade/duel",
    report_reason_end: 612,
    report_mute_code: 613,
    report_abuse_blocks_open_modal: false,
    has_legacy_tutorial_overlay: true,
    has_fullscreen_interfaces: false,
    has_extended_login_responses: false,
    clears_map_flags_on_build: false,
    reports_synth_errors: false,
    emits_redraw_frame_packet: false,
    ondemand_java_keepalive: true,
    ondemand_keepalive_delays_recovery: false,
    tracks_r289_zone_replay: false,
    strict_frame_bounds: false,
    has_extended_chat_effects: false,
    chat_effect_prefixes: CHAT_EFFECTS_274,
    wrapping_stack_cost: false,
    uses_split_377_media: false,
    hitmark_count: 20,
    headicon_count: 20,
    interface_anim_recurses_layers: false,
    interface_anim_frame_padding: 1,
    interface_anim_rotates_models: false,
    minimap_dot_mode: MinimapDotMode::FriendHashOnly,
};

pub const SPEC_289: RevisionSpec = RevisionSpec {
    number: 289,
    uses_legacy_wire: true,
    trade_tab_title: "Trade/duel",
    report_reason_end: 612,
    report_mute_code: 613,
    report_abuse_blocks_open_modal: true,
    has_legacy_tutorial_overlay: true,
    has_fullscreen_interfaces: false,
    has_extended_login_responses: false,
    clears_map_flags_on_build: false,
    reports_synth_errors: false,
    emits_redraw_frame_packet: false,
    ondemand_java_keepalive: false,
    ondemand_keepalive_delays_recovery: false,
    tracks_r289_zone_replay: true,
    strict_frame_bounds: true,
    has_extended_chat_effects: true,
    chat_effect_prefixes: CHAT_EFFECTS_289,
    wrapping_stack_cost: true,
    uses_split_377_media: false,
    hitmark_count: 20,
    headicon_count: 20,
    interface_anim_recurses_layers: false,
    interface_anim_frame_padding: 1,
    interface_anim_rotates_models: false,
    minimap_dot_mode: MinimapDotMode::FriendHashOrTeam,
};

pub const SPEC_377: RevisionSpec = RevisionSpec {
    number: 377,
    uses_legacy_wire: false,
    trade_tab_title: "Trade/compete",
    report_reason_end: 613,
    report_mute_code: 620,
    report_abuse_blocks_open_modal: true,
    has_legacy_tutorial_overlay: false,
    has_fullscreen_interfaces: true,
    has_extended_login_responses: true,
    clears_map_flags_on_build: true,
    reports_synth_errors: true,
    emits_redraw_frame_packet: true,
    ondemand_java_keepalive: true,
    ondemand_keepalive_delays_recovery: true,
    tracks_r289_zone_replay: false,
    strict_frame_bounds: false,
    has_extended_chat_effects: true,
    chat_effect_prefixes: CHAT_EFFECTS_289,
    wrapping_stack_cost: false,
    uses_split_377_media: true,
    hitmark_count: 5,
    headicon_count: 32,
    interface_anim_recurses_layers: true,
    interface_anim_frame_padding: 0,
    interface_anim_rotates_models: true,
    minimap_dot_mode: MinimapDotMode::NameAndTeamSprite,
};

impl ClientRevision {
    /// Static capability and behavior specification for this revision.
    pub const fn spec(self) -> &'static RevisionSpec {
        match self {
            ClientRevision::R274 => &SPEC_274,
            ClientRevision::R289 => &SPEC_289,
            ClientRevision::R377 => &SPEC_377,
        }
    }

    /// Map a canonical 274 [`ClientProt`] descriptor to this revision's wire row.
    ///
    /// - `R274`: identity.
    /// - `R289`: remaps through the complete stage-3 table (fails closed if absent).
    /// - `R377`: remaps only identical-body shared writers; returns `id: -1` for
    ///   revision-specific packets that must use the 377 outbound codec.
    pub fn map_client_prot(self, p274: ClientProt) -> ClientProt {
        match self {
            ClientRevision::R274 => p274,
            ClientRevision::R377 => map_377(p274.id).unwrap_or(ClientProt { id: -1, length: 0 }),
            ClientRevision::R289 => map_289(p274.id).unwrap_or_else(|| {
                panic!(
                    "R289 outbound fail-closed: no stage-3 mapping for 274 ClientProt id {}",
                    p274.id
                )
            }),
        }
    }
}

/// Map a 274 public [`ClientProt`] constant to the revision-selected row.
pub fn map_client_prot(revision: ClientRevision, p274: ClientProt) -> ClientProt {
    revision.map_client_prot(p274)
}

const R377_SHARED: &[(i32, ClientProt)] = &[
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

const R289_REMAP: &[(i32, ClientProt)] = &[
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

/// Build a dense `0..256` lookup table from a `(source, mapped)` remap list.
///
/// Panics at compile time if a source is outside `0..256` or duplicated, so
/// a bad table can never reach runtime.
const fn build_table(entries: &[(i32, ClientProt)]) -> [Option<ClientProt>; 256] {
    let mut table = [None; 256];
    let mut i = 0;
    while i < entries.len() {
        let (source, mapped) = entries[i];
        assert!(
            source >= 0 && source < 256,
            "protocol remap source out of range"
        );
        let idx = source as usize;
        match table[idx] {
            Some(_) => panic!("duplicate protocol remap source"),
            None => table[idx] = Some(mapped),
        }
        i += 1;
    }
    table
}

const TABLE_377: [Option<ClientProt>; 256] = build_table(R377_SHARED);
const TABLE_289: [Option<ClientProt>; 256] = build_table(R289_REMAP);

fn map_377(id: i32) -> Option<ClientProt> {
    let idx = usize::try_from(id).ok()?;
    TABLE_377.get(idx).copied().flatten()
}

fn map_289(id: i32) -> Option<ClientProt> {
    let idx = usize::try_from(id).ok()?;
    TABLE_289.get(idx).copied().flatten()
}
