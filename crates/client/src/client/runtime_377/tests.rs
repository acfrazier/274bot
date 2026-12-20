//! Revision-377 runtime tests. Shared helpers plus topic submodules.
use super::*;
use crate::core::build::{DecorGeometry, Placement, SceneryFootprint};

pub(super) fn client_with_revision(cache: Cache, revision: ClientRevision) -> Client {
    let mut client = Client::from_shared_with_revision(
        ClientConfig {
            host: "127.0.0.1".into(),
            port: 43595,
            cache_dir: "/nonexistent/t2a-377-cache".into(),
            members: true,
            lowmem: true,
        },
        Arc::new(cache),
        Arc::new(Vec::new()),
        Arc::new(Vec::new()),
        revision,
    );
    client.ingame = true;
    client.local_player = Some(ClientPlayer::default());
    crate::client::client::seed_entity_arrays(&mut client);
    client
}

pub(super) fn client_with_cache(cache: Cache) -> Client {
    client_with_revision(cache, ClientRevision::R377)
}

pub(super) fn client() -> Client {
    client_with_cache(Cache::default())
}

#[cfg(test)]
#[path = "tests/audio.rs"]
mod audio;
#[cfg(test)]
#[path = "tests/interface.rs"]
mod interface;
#[cfg(test)]
#[path = "tests/loc_anim.rs"]
mod loc_anim;
#[cfg(test)]
#[path = "tests/misc.rs"]
mod misc;
#[cfg(test)]
#[path = "tests/modal.rs"]
mod modal;
#[cfg(test)]
#[path = "tests/replay.rs"]
mod replay;
#[cfg(test)]
#[path = "tests/sound_appearance.rs"]
mod sound_appearance;
#[cfg(test)]
#[path = "tests/tutorial.rs"]
mod tutorial;
#[cfg(test)]
#[path = "tests/validation.rs"]
mod validation;
