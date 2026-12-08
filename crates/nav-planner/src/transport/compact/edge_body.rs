//! Row-invariant transport edge facts and the packed approach codec.

use std::hash::{Hash, Hasher};

use api_read::query::loc_approach::LocApproach;
use api_read::snapshot::WorldTile;

use crate::transport::{DoorDir, TransportEdge, TransportKind};

pub(crate) const NO_OPEN_LOC: i32 = -1;
pub(crate) const TAKEOFF_PRESENT: u8 = 1;
pub(crate) const PLAYER_RELATIVE: u8 = 2;

/// Row-invariant transport facts. Exact size is a layout contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct EdgeBody {
    pub(crate) at: WorldTile,
    pub(crate) to: WorldTile,
    pub(crate) takeoff: WorldTile,
    pub(crate) player_delta: WorldTile,
    pub(crate) loc_id: i32,
    pub(crate) option: i32,
    pub(crate) ticks: i32,
    pub(crate) open_loc_id: i32,
    pub(crate) approach: u32,
    pub(crate) kind: TransportKind,
    pub(crate) dir: DoorDir,
    pub(crate) flags: u8,
    pub(crate) _pad: u8,
}

const _: () = assert!(std::mem::size_of::<EdgeBody>() <= 72);

impl EdgeBody {
    pub(crate) fn from_edge(edge: &TransportEdge, approach: Option<LocApproach>) -> Self {
        let mut flags = 0;
        if edge.takeoff.is_some() {
            flags |= TAKEOFF_PRESENT;
        }
        if edge.player_delta.is_some() {
            flags |= PLAYER_RELATIVE;
        }
        Self {
            at: edge.at,
            to: edge.to,
            takeoff: edge.takeoff.unwrap_or(edge.at),
            player_delta: edge.player_delta.unwrap_or(WorldTile {
                x: 0,
                z: 0,
                level: 0,
            }),
            loc_id: edge.loc_id,
            option: edge.option,
            ticks: edge.ticks,
            open_loc_id: edge.open_loc_id.unwrap_or(NO_OPEN_LOC),
            approach: pack_approach(approach),
            kind: edge.kind,
            dir: edge.dir.unwrap_or(DoorDir::N),
            flags: flags | u8::from(edge.dir.is_some()) << 2,
            _pad: 0,
        }
    }

    #[inline]
    pub(crate) fn takeoff(self) -> Option<WorldTile> {
        (self.flags & TAKEOFF_PRESENT != 0).then_some(self.takeoff)
    }

    #[inline]
    pub(crate) fn player_delta(self) -> Option<WorldTile> {
        (self.flags & PLAYER_RELATIVE != 0).then_some(self.player_delta)
    }

    #[inline]
    pub(crate) fn open_loc_id(self) -> Option<i32> {
        (self.open_loc_id != NO_OPEN_LOC).then_some(self.open_loc_id)
    }

    #[inline]
    pub(crate) fn approach(self) -> Option<LocApproach> {
        unpack_approach(self.approach)
    }

    #[inline]
    pub(crate) fn dir(self) -> Option<DoorDir> {
        (self.flags & (1 << 2) != 0).then_some(self.dir)
    }
}

impl Hash for EdgeBody {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.at.hash(state);
        self.to.hash(state);
        self.takeoff.hash(state);
        self.player_delta.hash(state);
        self.loc_id.hash(state);
        self.option.hash(state);
        self.ticks.hash(state);
        self.open_loc_id.hash(state);
        self.approach.hash(state);
        self.kind.hash(state);
        self.dir.hash(state);
        self.flags.hash(state);
    }
}

pub(crate) fn pack_approach(approach: Option<LocApproach>) -> u32 {
    match approach {
        None => 0,
        Some(approach) => {
            u32::from(approach.width)
                | (u32::from(approach.length) << 8)
                | (u32::from(approach.blocked_sides) << 16)
        }
    }
}

pub(crate) fn unpack_approach(packed: u32) -> Option<LocApproach> {
    (packed != 0).then_some(LocApproach {
        width: packed as u8,
        length: (packed >> 8) as u8,
        blocked_sides: (packed >> 16) as u8,
    })
}
