//! Pure conversions between `api` domain types and `client` internal types.

use api::{CheatAdmission, CheatRefusal, CheatSend, ClientGens, ClientRevision, Transport};

/// Convert an `api::ClientRevision` into `client::io::ClientRevision`.
pub const fn to_client_revision(rev: ClientRevision) -> client::io::ClientRevision {
    match rev {
        ClientRevision::R274 => client::io::ClientRevision::R274,
        ClientRevision::R289 => client::io::ClientRevision::R289,
        ClientRevision::R377 => client::io::ClientRevision::R377,
    }
}

/// Convert a `client::io::ClientRevision` into `api::ClientRevision`.
pub const fn from_client_revision(rev: client::io::ClientRevision) -> ClientRevision {
    match rev {
        client::io::ClientRevision::R274 => ClientRevision::R274,
        client::io::ClientRevision::R289 => ClientRevision::R289,
        client::io::ClientRevision::R377 => ClientRevision::R377,
    }
}

/// Convert an `api::Transport` into `client::Transport`.
pub const fn to_client_transport(transport: Transport) -> client::Transport {
    match transport {
        Transport::Tcp => client::Transport::Tcp,
        Transport::Wss => client::Transport::Wss,
    }
}

/// Convert a `client::Transport` into `api::Transport`.
pub const fn from_client_transport(transport: client::Transport) -> Transport {
    match transport {
        client::Transport::Tcp => Transport::Tcp,
        client::Transport::Wss => Transport::Wss,
    }
}

/// Convert an `api::CheatAdmission` into `client::CheatAdmission`.
pub const fn to_client_cheat_admission(admission: CheatAdmission) -> client::CheatAdmission {
    match admission {
        CheatAdmission::Denied => client::CheatAdmission::Denied,
        CheatAdmission::Remote(t) => client::CheatAdmission::Remote(to_client_transport(t)),
        CheatAdmission::Granted => client::CheatAdmission::Granted,
    }
}

/// Convert a `client::CheatAdmission` into `api::CheatAdmission`.
pub const fn from_client_cheat_admission(admission: client::CheatAdmission) -> CheatAdmission {
    match admission {
        client::CheatAdmission::Denied => CheatAdmission::Denied,
        client::CheatAdmission::Remote(t) => CheatAdmission::Remote(from_client_transport(t)),
        client::CheatAdmission::Granted => CheatAdmission::Granted,
    }
}

/// Convert a `client::CheatSend` into `api::CheatSend`.
pub const fn from_client_cheat_send(send: client::CheatSend) -> CheatSend {
    match send {
        client::CheatSend::Sent => CheatSend::Sent,
        client::CheatSend::Refused(r) => CheatSend::Refused(match r {
            client::CheatRefusal::NotAuthorized => CheatRefusal::NotAuthorized,
            client::CheatRefusal::NotIngame => CheatRefusal::NotIngame,
            client::CheatRefusal::RemoteProfile { transport } => CheatRefusal::RemoteProfile {
                transport: from_client_transport(transport),
            },
            client::CheatRefusal::Offline => CheatRefusal::Offline,
        }),
    }
}

/// Convert a `client::client::ClientGens` into `api::ClientGens`.
pub const fn from_client_gens(gens: client::client::ClientGens) -> ClientGens {
    ClientGens {
        npc: gens.npc,
        player: gens.player,
        inv: gens.inv,
        varp: gens.varp,
        stat: gens.stat,
        chat: gens.chat,
        scene: gens.scene,
        iface: gens.iface,
        camera: gens.camera,
        map_flag: gens.map_flag,
        world: gens.world,
        player_info: gens.player_info,
        npc_info: gens.npc_info,
        session: gens.session,
        invalidations: gens.invalidations,
    }
}
