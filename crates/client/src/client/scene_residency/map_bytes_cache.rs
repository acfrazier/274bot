use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, Weak};

use crate::client::ClientRevision;

const MAX_MAP_SQUARE_ENTRIES: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct MapSquareKey {
    revision: ClientRevision,
    is_location: bool,
    file_id: i32,
    len: usize,
    hash: u64,
}

static MAP_SQUARE_BYTES: LazyLock<Mutex<HashMap<MapSquareKey, Weak<Vec<u8>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(in crate::client::client) fn intern_map_square_bytes(
    revision: ClientRevision,
    is_location: bool,
    file_id: i32,
    bytes: Vec<u8>,
) -> Arc<Vec<u8>> {
    let hash = fnv64(bytes.as_slice());
    let key = MapSquareKey {
        revision,
        is_location,
        file_id,
        len: bytes.len(),
        hash,
    };
    let mut cache = MAP_SQUARE_BYTES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.retain(|_, entry| entry.strong_count() > 0);
    if let Some(existing) = cache.get(&key).and_then(Weak::upgrade) {
        if existing.as_slice() == bytes.as_slice() {
            return existing;
        }
        return Arc::new(bytes);
    }
    let interned = Arc::new(bytes);
    cache.insert(key, Arc::downgrade(&interned));
    while cache.len() > MAX_MAP_SQUARE_ENTRIES {
        let Some(oldest) = cache.keys().next().copied() else {
            break;
        };
        cache.remove(&oldest);
    }
    interned
}

fn fnv64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}

#[cfg(test)]
#[path = "map_bytes_cache_tests.rs"]
mod tests;
