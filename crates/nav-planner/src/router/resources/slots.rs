//! Packed search slots: the 28-byte record layout, its bit packing helpers
//! and the lookup result the table hands back.
use api::snapshot::WorldTile;

pub(in crate::router) const PACKED_ROOT_ID: u32 = PACKED_ID_MASK;
pub(in crate::router::resources) const PACKED_ID_BITS: u32 = 22;
pub(in crate::router::resources) const PACKED_ID_MASK: u32 = (1 << PACKED_ID_BITS) - 1;
pub(in crate::router::resources) const PACKED_STATUS_SHIFT: u32 = PACKED_ID_BITS;
pub(in crate::router::resources) const PACKED_OPEN: u32 = 1;
pub(in crate::router::resources) const PACKED_SETTLED: u32 = 2;
pub(in crate::router::resources) const PACKED_TOMBSTONE: u32 = 3;
pub(in crate::router::resources) const PACKED_BALANCE_MASK: u16 = 0x3fff;
pub(in crate::router::resources) const PACKED_ACTION_SHIFT: u32 = 14;
// Primitive fields let Vec use its zeroed-allocation specialization.
// The fields are tile coordinates, cost bits, balance/action, edge ID and state.
pub(in crate::router) type PackedSearchSlot = ([i32; 3], [u8; 8], u16, [u8; 3], [u8; 3]);
const _: () = assert!(
    std::mem::size_of::<PackedSearchSlot>() == 28 && std::mem::align_of::<PackedSearchSlot>() == 4
);

pub(in crate::router) trait PackedSearchSlotExt: Copy {
    #[cfg(not(unix))]
    fn empty() -> Self;
    fn cost(self) -> f64;
    fn set_cost(&mut self, cost: f64);
    fn balance(self) -> u32;
    fn action(self) -> u8;
    fn action_index(self) -> u32;
    fn tile(self) -> WorldTile;
    fn set_key(&mut self, tile: WorldTile, balance: u32, action: u8, action_index: u32, cost: f64);
    fn set_action(&mut self, action: u8, action_index: u32);
    fn state(self) -> u32;
    fn state_payload(self) -> u32;
    fn set_open(&mut self, position: usize);
    fn set_settled(&mut self, parent: u32);
    fn set_tombstone(&mut self);
    fn heap_position(self) -> usize;
    fn parent(self) -> u32;
}

impl PackedSearchSlotExt for PackedSearchSlot {
    #[cfg(not(unix))]
    fn empty() -> Self {
        ([0; 3], [0; 8], 0, [0; 3], [0; 3])
    }

    fn cost(self) -> f64 {
        f64::from_ne_bytes(self.1)
    }

    fn set_cost(&mut self, cost: f64) {
        self.1 = cost.to_ne_bytes();
    }

    fn balance(self) -> u32 {
        u32::from(self.2 & PACKED_BALANCE_MASK)
    }

    fn action(self) -> u8 {
        (self.2 >> PACKED_ACTION_SHIFT) as u8
    }

    fn action_index(self) -> u32 {
        read_u24(self.3)
    }

    fn tile(self) -> WorldTile {
        WorldTile {
            x: self.0[0],
            z: self.0[1],
            level: self.0[2],
        }
    }

    fn set_key(&mut self, tile: WorldTile, balance: u32, action: u8, action_index: u32, cost: f64) {
        self.0 = [tile.x, tile.z, tile.level];
        self.2 = balance as u16 & PACKED_BALANCE_MASK;
        self.set_action(action, action_index);
        self.set_cost(cost);
    }

    fn set_action(&mut self, action: u8, action_index: u32) {
        self.2 = (self.2 & PACKED_BALANCE_MASK) | (u16::from(action) << PACKED_ACTION_SHIFT);
        self.3 = write_u24(action_index);
    }

    fn state(self) -> u32 {
        read_u24(self.4) >> PACKED_STATUS_SHIFT
    }

    fn state_payload(self) -> u32 {
        read_u24(self.4) & PACKED_ID_MASK
    }

    fn set_open(&mut self, position: usize) {
        assert!(
            position <= u32::MAX as usize,
            "table capacity is at most PACKED_ID_MASK, so a heap position fits in 22 bits"
        );
        self.4 = write_u24((PACKED_OPEN << PACKED_STATUS_SHIFT) | position as u32);
    }

    fn set_settled(&mut self, parent: u32) {
        self.4 = write_u24((PACKED_SETTLED << PACKED_STATUS_SHIFT) | (parent & PACKED_ID_MASK));
    }

    fn set_tombstone(&mut self) {
        self.4 = write_u24(PACKED_TOMBSTONE << PACKED_STATUS_SHIFT);
    }

    fn heap_position(self) -> usize {
        self.state_payload() as usize
    }

    fn parent(self) -> u32 {
        self.state_payload()
    }
}

pub(in crate::router::resources) fn read_u24(bytes: [u8; 3]) -> u32 {
    u32::from(bytes[0]) | (u32::from(bytes[1]) << 8) | (u32::from(bytes[2]) << 16)
}

pub(in crate::router::resources) fn write_u24(value: u32) -> [u8; 3] {
    [value as u8, (value >> 8) as u8, (value >> 16) as u8]
}

pub(in crate::router::resources) fn read_link(bytes: [u8; 3], id_mask: u32) -> u32 {
    (read_u24(bytes) & id_mask).wrapping_sub(1) & PACKED_ID_MASK
}

pub(in crate::router::resources) fn write_link(id: u32) -> [u8; 3] {
    write_u24((id + 1) & PACKED_ID_MASK)
}

pub(in crate::router::resources) fn packed_link_id_mask(capacity: usize) -> u32 {
    (1u32 << (usize::BITS - capacity.leading_zeros())) - 1
}

pub(in crate::router::resources) fn packed_fingerprint(hash: u32, id_mask: u32) -> u32 {
    // Bucket reduction uses the upper hash bits. Rotate lower bits into the
    // spare link bits: at least two bits, and more for smaller tables.
    hash.rotate_left(16) & (0x00ff_ffff ^ id_mask)
}

pub(in crate::router::resources) fn write_tagged_link(id: u32, hash: u32, id_mask: u32) -> [u8; 3] {
    write_u24(((id + 1) & PACKED_ID_MASK) | packed_fingerprint(hash, id_mask))
}

pub(crate) enum PackedLookup {
    Found(u32),
    Vacant(u32),
}
