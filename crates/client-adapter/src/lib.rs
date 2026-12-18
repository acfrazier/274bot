//! Sole workspace adapter over `crates/client`.
//!
//! With `default-features = false`, exposes only read-only offline cache,
//! collision, map, and content-identity decoders (`nav-planner` / `nav-bake`).
//! With the default `live` feature enabled, exposes the adapted `Client`
//! handle, `api::interact::Driver` and `api::prot::Out` implementations,
//! snapshot decoders (`SnapshotExt`), lifecycle classification, and render /
//! profiling / transport surfaces.

#![cfg_attr(not(test), deny(clippy::disallowed_macros))]

pub mod convert;
pub mod obj_names;

pub use api::{CheatAdmission, CheatRefusal, CheatSend, ClientRevision, Transport};
pub use client::config;
pub use client::content_identity;
pub use client::map_cache;
pub use convert::{
    from_client_cheat_admission, from_client_cheat_send, from_client_gens, from_client_revision,
    from_client_transport, to_client_cheat_admission, to_client_revision, to_client_transport,
};
pub use obj_names::{item_def_from_obj, loc_def_from_loc, loc_defs_from_locs, obj_names_from_objs};

/// Collision, map, and loc placement flags (plus live scene entities under `live`).
pub mod dash3d {
    #[cfg(feature = "live")]
    pub use client::dash3d::{
        client_entity, store, ClientNpc, ClientObj, ClientPlayer, CollisionMap, LocLayer, Model,
    };
    pub use client::dash3d::{CollisionFlag, LocAngle, LocShape, MapFlag};
}

/// Sprite types needed by offline map rendering (plus full graphics under `live`).
pub mod graphics {
    pub use client::graphics::Pix8;
    #[cfg(feature = "live")]
    pub use client::graphics::{Pix32, Pix3DDraw, PixMap};
}

/// Archive and revision types (plus protocol/stream primitives under `live`).
pub mod io {
    pub use api::ClientRevision;
    pub use client::io::ClientRevision as RawClientRevision;
    pub use client::io::JagFile;
    #[cfg(feature = "live")]
    pub use client::io::{
        cache_289, client_prot_289, client_stream, map_client_prot, ondemand, ClientProt,
        ClientProt289, ClientProt377, ClientStream, Isaac, OnDemand, Packet, PacketObserver,
        ServerProt, ServerProt289,
    };
}

#[cfg(feature = "live")]
mod client_handle;
#[cfg(feature = "live")]
pub mod driver;
#[cfg(feature = "live")]
pub mod lifecycle;
#[cfg(feature = "live")]
pub mod query;
#[cfg(feature = "live")]
pub mod render;
#[cfg(feature = "scenario-observe")]
pub mod scenario_observe;
#[cfg(feature = "live")]
pub mod snapshot;

#[cfg(feature = "live")]
pub use client_handle::{Client, JagFetch};
#[cfg(feature = "live")]
pub use driver::{capture_packet_checkpoint, logout, logout_iface_id, PacketSink};
#[cfg(feature = "live")]
pub use lifecycle::{classify_session_end, classify_transport_failure};
#[cfg(feature = "live")]
pub use query::menu_has_entry;
#[cfg(feature = "live")]
pub use snapshot::SnapshotExt;

#[cfg(feature = "live")]
pub use client::{
    active_pair, core, debug_enabled, login_rsa, profiling, render_debug_enabled, session, sound,
    tls, transport, unpack, util, ClientAdoptionError, ClientSessionConfig, ClientSessionProfile,
    JAVA_LOGIN_RSAE, JAVA_LOGIN_RSAN, PROD_LOGIN_RSAE, PROD_LOGIN_RSAN,
};

#[cfg(feature = "live")]
pub mod client_types {
    //! Live client support types re-exported from `crates/client`.
    pub use client::client::client::{
        AssetFetchError, LocalAnimationUpdate, MainModalPacketState, SessionExitReason,
    };
    #[cfg(feature = "scenario-observe")]
    pub use client::client::DecodedDomainWatermark;
    pub use client::client::{
        present, skill, Client as RawClient, ClientConfig, ClientGens, ClientNpc, ClientPlayer,
        GameShell, LoginError, LoginStage, LoginTransportError, MiniMenuAction, Skill, APPLET_H,
        APPLET_W,
    };
}

#[cfg(all(test, feature = "live"))]
mod parity_tests {
    use api::prot::{map_client_prot as api_map, ClientProt as ApiProt};
    use api::ClientRevision;
    use client::io::{map_client_prot as client_map, ClientProt as RawProt};

    use crate::convert::to_client_revision;

    #[test]
    fn api_and_client_protocol_tables_match_across_revisions() {
        let pairs: &[(ApiProt, RawProt)] = &[
            (ApiProt::NO_TIMEOUT, RawProt::NO_TIMEOUT),
            (ApiProt::IDLE_TIMER, RawProt::IDLE_TIMER),
            (ApiProt::EVENT_MOUSE_CLICK, RawProt::EVENT_MOUSE_CLICK),
            (ApiProt::EVENT_MOUSE_MOVE, RawProt::EVENT_MOUSE_MOVE),
            (ApiProt::EVENT_APPLET_FOCUS, RawProt::EVENT_APPLET_FOCUS),
            (
                ApiProt::EVENT_CAMERA_POSITION,
                RawProt::EVENT_CAMERA_POSITION,
            ),
            (ApiProt::OPOBJ1, RawProt::OPOBJ1),
            (ApiProt::OPOBJ2, RawProt::OPOBJ2),
            (ApiProt::OPOBJ3, RawProt::OPOBJ3),
            (ApiProt::OPOBJ4, RawProt::OPOBJ4),
            (ApiProt::OPOBJ5, RawProt::OPOBJ5),
            (ApiProt::OPOBJT, RawProt::OPOBJT),
            (ApiProt::OPOBJU, RawProt::OPOBJU),
            (ApiProt::OPNPC1, RawProt::OPNPC1),
            (ApiProt::OPNPC2, RawProt::OPNPC2),
            (ApiProt::OPNPC3, RawProt::OPNPC3),
            (ApiProt::OPNPC4, RawProt::OPNPC4),
            (ApiProt::OPNPC5, RawProt::OPNPC5),
            (ApiProt::OPNPCT, RawProt::OPNPCT),
            (ApiProt::OPNPCU, RawProt::OPNPCU),
            (ApiProt::OPLOC1, RawProt::OPLOC1),
            (ApiProt::OPLOC2, RawProt::OPLOC2),
            (ApiProt::OPLOC3, RawProt::OPLOC3),
            (ApiProt::OPLOC4, RawProt::OPLOC4),
            (ApiProt::OPLOC5, RawProt::OPLOC5),
            (ApiProt::OPLOCT, RawProt::OPLOCT),
            (ApiProt::OPLOCU, RawProt::OPLOCU),
            (ApiProt::OPPLAYER1, RawProt::OPPLAYER1),
            (ApiProt::OPPLAYER2, RawProt::OPPLAYER2),
            (ApiProt::OPPLAYER3, RawProt::OPPLAYER3),
            (ApiProt::OPPLAYER4, RawProt::OPPLAYER4),
            (ApiProt::OPPLAYER5, RawProt::OPPLAYER5),
            (ApiProt::OPPLAYERT, RawProt::OPPLAYERT),
            (ApiProt::OPPLAYERU, RawProt::OPPLAYERU),
            (ApiProt::OPHELD1, RawProt::OPHELD1),
            (ApiProt::OPHELD2, RawProt::OPHELD2),
            (ApiProt::OPHELD3, RawProt::OPHELD3),
            (ApiProt::OPHELD4, RawProt::OPHELD4),
            (ApiProt::OPHELD5, RawProt::OPHELD5),
            (ApiProt::OPHELDT, RawProt::OPHELDT),
            (ApiProt::OPHELDU, RawProt::OPHELDU),
            (ApiProt::INV_BUTTON1, RawProt::INV_BUTTON1),
            (ApiProt::INV_BUTTON2, RawProt::INV_BUTTON2),
            (ApiProt::INV_BUTTON3, RawProt::INV_BUTTON3),
            (ApiProt::INV_BUTTON4, RawProt::INV_BUTTON4),
            (ApiProt::INV_BUTTON5, RawProt::INV_BUTTON5),
            (ApiProt::IF_BUTTON, RawProt::IF_BUTTON),
            (ApiProt::RESUME_PAUSEBUTTON, RawProt::RESUME_PAUSEBUTTON),
            (ApiProt::CLOSE_MODAL, RawProt::CLOSE_MODAL),
            (ApiProt::RESUME_P_COUNTDIALOG, RawProt::RESUME_P_COUNTDIALOG),
            (ApiProt::TUT_CLICKSIDE, RawProt::TUT_CLICKSIDE),
            (ApiProt::MAP_BUILD_COMPLETE, RawProt::MAP_BUILD_COMPLETE),
            (ApiProt::MOVE_OPCLICK, RawProt::MOVE_OPCLICK),
            (ApiProt::REPORT_ABUSE, RawProt::REPORT_ABUSE),
            (ApiProt::MOVE_MINIMAPCLICK, RawProt::MOVE_MINIMAPCLICK),
            (ApiProt::INV_BUTTOND, RawProt::INV_BUTTOND),
            (ApiProt::IGNORELIST_DEL, RawProt::IGNORELIST_DEL),
            (ApiProt::IGNORELIST_ADD, RawProt::IGNORELIST_ADD),
            (ApiProt::IDK_SAVEDESIGN, RawProt::IDK_SAVEDESIGN),
            (ApiProt::CHAT_SETMODE, RawProt::CHAT_SETMODE),
            (ApiProt::MESSAGE_PRIVATE, RawProt::MESSAGE_PRIVATE),
            (ApiProt::FRIENDLIST_DEL, RawProt::FRIENDLIST_DEL),
            (ApiProt::FRIENDLIST_ADD, RawProt::FRIENDLIST_ADD),
            (ApiProt::CLIENT_CHEAT, RawProt::CLIENT_CHEAT),
            (ApiProt::MESSAGE_PUBLIC, RawProt::MESSAGE_PUBLIC),
            (ApiProt::MOVE_GAMECLICK, RawProt::MOVE_GAMECLICK),
        ];
        for rev in [
            ClientRevision::R274,
            ClientRevision::R289,
            ClientRevision::R377,
        ] {
            for &(a, c) in pairs {
                let am = api_map(rev, a);
                let cm = client_map(to_client_revision(rev), c);
                assert_eq!((am.id, am.length), (cm.id, cm.length), "rev={rev:?}");
            }
        }
    }
}
