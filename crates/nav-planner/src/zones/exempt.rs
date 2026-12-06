//! Per-walk zone opt-outs and their bounded packed key representation.
use std::fmt;

use super::table::ZoneTable;
use super::zone::ZoneKey;
use super::MAX_ZONE_KEYS;

/// Error returned when a request cannot be represented in the bounded key
/// set or the packed 15-bit index namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooMany;

impl fmt::Display for TooMany {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("too many or out-of-range zone keys")
    }
}

impl std::error::Error for TooMany {}

/// Per-walk opt-outs. Its compact, `Copy` representation is safe to carry in
/// stored route options; `all()` is a no-work bypass rather than a full mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZoneExempt {
    all: bool,
    len: u8,
    keys: [u16; MAX_ZONE_KEYS],
}

impl ZoneExempt {
    /// No zone identities are exempt.
    pub const NONE: Self = Self {
        all: false,
        len: 0,
        keys: [0; MAX_ZONE_KEYS],
    };

    /// Exempt every zone without constructing a table-sized mask.
    pub const fn all() -> Self {
        Self {
            all: true,
            len: 0,
            keys: [0; MAX_ZONE_KEYS],
        }
    }

    /// Exempt a bounded set of packed zone or group keys.
    pub fn named(keys: &[ZoneKey]) -> Result<Self, TooMany> {
        if keys.len() > MAX_ZONE_KEYS {
            return Err(TooMany);
        }
        let mut result = Self::NONE;
        for (slot, key) in keys.iter().copied().enumerate() {
            let index = match key {
                ZoneKey::Zone(index) if index < 0x8000 => index,
                ZoneKey::Group(index) if index < 0x8000 => index | 0x8000,
                _ => return Err(TooMany),
            };
            result.keys[slot] = index;
        }
        result.len = keys.len() as u8;
        Ok(result)
    }
    /// Combine request-local exemptions without allocating. `all` dominates;
    /// duplicate keys are removed in left-then-right request order.
    pub fn union(self, other: Self) -> Result<Self, TooMany> {
        if self.all || other.all {
            return Ok(Self::all());
        }
        let mut result = Self::NONE;
        for key in self.keys().iter().chain(other.keys()) {
            if result.keys[..usize::from(result.len)].contains(key) {
                continue;
            }
            let index = usize::from(result.len);
            if index == MAX_ZONE_KEYS {
                return Err(TooMany);
            }
            result.keys[index] = *key;
            result.len += 1;
        }
        Ok(result)
    }

    /// Whether this request bypasses all table work.
    pub const fn is_all(&self) -> bool {
        self.all
    }

    /// Admission grants apply to the named zone or its canonical group only.
    /// Unlike the routing filter this has no endpoint exemption and allocates nothing.
    pub fn contains_zone(&self, index: u16, table: &ZoneTable) -> bool {
        self.all
            || self
                .keys()
                .iter()
                .any(|&key| exempt_key_covers(key, index, table))
    }

    pub(crate) fn keys(&self) -> &[u16] {
        &self.keys[..usize::from(self.len)]
    }

    /// The named keys, decoded. Empty for [`Self::NONE`] and for `all()`
    /// (which names nothing and covers everything).
    pub(crate) fn zone_keys(&self) -> impl Iterator<Item = ZoneKey> + '_ {
        self.keys().iter().map(|&key| {
            if key & 0x8000 == 0 {
                ZoneKey::Zone(key)
            } else {
                ZoneKey::Group(key & 0x7fff)
            }
        })
    }
}

impl Default for ZoneExempt {
    fn default() -> Self {
        Self::NONE
    }
}

/// Whether one packed exemption key covers the zone at `index`: a plain
/// zone key matches the index itself; a group key matches when the zone's
/// canonical group is the keyed group.
fn exempt_key_covers(key: u16, index: u16, table: &ZoneTable) -> bool {
    if key & 0x8000 == 0 {
        key == index
    } else {
        table
            .zones()
            .get(usize::from(index))
            .is_some_and(|zone| zone.group == (key & 0x7fff))
    }
}
