//! Embedded game-data identities baked by the API build script.

use serde::Serialize;

/// Identity of one exact uncompressed core game-data pack embedded in this build.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct GameDataPackIdentity {
    /// Client/cache revision selected by this pack.
    pub revision: i32,
    /// Stable API-crate-relative path of the source core JSON file.
    pub path: &'static str,
    /// Lowercase SHA-256 digest of the exact uncompressed source bytes.
    pub sha256: &'static str,
    /// Number of uncompressed source bytes.
    pub bytes: u64,
}

const GAME_DATA_PACKS: &[GameDataPackIdentity] =
    include!(concat!(env!("OUT_DIR"), "/game_data_pack_identities.rs"));

/// Return the baked identity for an embedded core pack, if this build includes it.
pub fn game_data_pack(revision: i32) -> Option<GameDataPackIdentity> {
    GAME_DATA_PACKS
        .iter()
        .find(|identity| identity.revision == revision)
        .copied()
}

