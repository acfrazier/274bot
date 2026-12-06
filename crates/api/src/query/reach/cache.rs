use super::*;

/// Collision steps are shared by the boxed certificates and the exact floods.
/// Only the original radius box is prepared eagerly; larger floods extend this
/// call-local cache without turning its outer boundary into a wall.
pub(super) struct ArrivalStepPage {
    flags: [i32; ARRIVAL_PAGE_CELLS],
    present: [u64; ARRIVAL_PAGE_CELLS / u64::BITS as usize],
    steps: [u16; ARRIVAL_PAGE_CELLS],
}

impl ArrivalStepPage {
    pub(super) fn new() -> Self {
        Self {
            flags: [0; ARRIVAL_PAGE_CELLS],
            present: [0; ARRIVAL_PAGE_CELLS / u64::BITS as usize],
            steps: [ARRIVAL_PAGED; ARRIVAL_PAGE_CELLS],
        }
    }

    pub(super) fn has_flags(&self, local: usize) -> bool {
        self.present[local / u64::BITS as usize] & (1 << (local % u64::BITS as usize)) != 0
    }

    pub(super) fn set_has_flags(&mut self, local: usize) {
        self.present[local / u64::BITS as usize] |= 1 << (local % u64::BITS as usize);
    }
}

pub(super) struct ArrivalStepCache<'a, C> {
    pub(super) flags: &'a [Option<i32>],
    pub(super) steps: Vec<u16>,
    pub(super) side: usize,
    pub(super) base: WorldTile,
    pub(super) collision_at: &'a C,
    pub(super) pages: std::collections::HashMap<(i32, i32), usize>,
    pub(super) page_origins: Vec<(i32, i32)>,
    pub(super) page_flags: Vec<Box<ArrivalStepPage>>,
}

impl<C: Fn(WorldTile) -> Option<i32>> ArrivalStepCache<'_, C> {
    const PREPARED: u16 = 1 << 8;
    const FLAGS_LOADED: u16 = 1 << 9;
    const WALKABLE: u16 = 1 << 11;

    pub(super) fn len(&self) -> usize {
        self.flags.len() + self.page_flags.len() * ARRIVAL_PAGE_CELLS
    }

    pub(super) fn coordinates(&self, index: usize) -> (i32, i32) {
        if index < self.flags.len() {
            return ((index / self.side) as i32, (index % self.side) as i32);
        }
        let offset = index - self.flags.len();
        let (x, z) = self.page_origins[offset / ARRIVAL_PAGE_CELLS];
        let local = offset % ARRIVAL_PAGE_CELLS;
        (
            x + (local / ARRIVAL_PAGE_SIDE) as i32,
            z + (local % ARRIVAL_PAGE_SIDE) as i32,
        )
    }

    pub(super) fn index(&mut self, x: i32, z: i32) -> usize {
        if x >= 0 && z >= 0 && x < self.side as i32 && z < self.side as i32 {
            return x as usize * self.side + z as usize;
        }
        let page_side = ARRIVAL_PAGE_SIDE as i32;
        let page = (x.div_euclid(page_side), z.div_euclid(page_side));
        let slot = if let Some(&slot) = self.pages.get(&page) {
            slot
        } else {
            let slot = self.page_origins.len();
            self.page_origins
                .push((page.0 * page_side, page.1 * page_side));
            self.page_flags.push(Box::new(ArrivalStepPage::new()));
            self.pages.insert(page, slot);
            slot
        };
        self.flags.len()
            + slot * ARRIVAL_PAGE_CELLS
            + x.rem_euclid(page_side) as usize * ARRIVAL_PAGE_SIDE
            + z.rem_euclid(page_side) as usize
    }

    pub(super) fn index_if_cached(&self, x: i32, z: i32) -> Option<usize> {
        if x >= 0 && z >= 0 && x < self.side as i32 && z < self.side as i32 {
            return Some(x as usize * self.side + z as usize);
        }
        let page_side = ARRIVAL_PAGE_SIDE as i32;
        let page = (x.div_euclid(page_side), z.div_euclid(page_side));
        let slot = *self.pages.get(&page)?;
        Some(
            self.flags.len()
                + slot * ARRIVAL_PAGE_CELLS
                + x.rem_euclid(page_side) as usize * ARRIVAL_PAGE_SIDE
                + z.rem_euclid(page_side) as usize,
        )
    }

    pub(super) fn step(&self, index: usize) -> u16 {
        if index < self.flags.len() {
            self.steps[index]
        } else {
            let offset = index - self.flags.len();
            self.page_flags[offset / ARRIVAL_PAGE_CELLS].steps[offset % ARRIVAL_PAGE_CELLS]
        }
    }

    pub(super) fn set_step(&mut self, index: usize, step: u16) {
        if index < self.flags.len() {
            self.steps[index] = step;
        } else {
            let offset = index - self.flags.len();
            self.page_flags[offset / ARRIVAL_PAGE_CELLS].steps[offset % ARRIVAL_PAGE_CELLS] = step;
        }
    }

    pub(super) fn add_step(&mut self, index: usize, step: u16) {
        self.set_step(index, self.step(index) | step);
    }

    pub(super) async fn clear_paged<Y: ArrivalYield>(&mut self, yield_unit: &mut Y) {
        if !self.pages.is_empty() && self.side != 0 {
            for x in 0..self.side {
                let north = x * self.side;
                self.steps[north] = 0;
                if self.side > 1 {
                    self.steps[north + self.side - 1] = 0;
                }
            }
            if self.side > 2 {
                for z in 1..self.side - 1 {
                    self.steps[z] = 0;
                    self.steps[(self.side - 1) * self.side + z] = 0;
                }
            }
            yield_unit.yield_unit().await;
        }
        for _ in self.pages.drain() {
            yield_unit.yield_unit().await;
        }
        self.page_origins.clear();
        for _ in self.page_flags.drain(..) {
            yield_unit.yield_unit().await;
        }
        self.steps.truncate(self.flags.len());
    }

    #[inline]
    pub(super) fn neighbor(&self, index: usize, bit: usize) -> usize {
        if self.step(index) & ARRIVAL_PAGED == 0 {
            let (dx, dz) = DIRS[bit];
            return index.wrapping_add_signed(dx as isize * self.side as isize + dz as isize);
        }
        let (x, z) = self.coordinates(index);
        let (dx, dz) = DIRS[bit];
        self.index_if_cached(x + dx, z + dz)
            .expect("arrival neighbor was indexed when its mask was prepared")
    }

    pub(super) fn cached_flag(&self, index: usize) -> Option<Option<i32>> {
        if index < self.flags.len() {
            return Some(self.flags[index]);
        }
        let offset = index - self.flags.len();
        let (slot, local) = (offset / ARRIVAL_PAGE_CELLS, offset % ARRIVAL_PAGE_CELLS);
        let page = &self.page_flags[slot];
        if page.steps[local] & Self::FLAGS_LOADED == 0 {
            None
        } else if page.has_flags(local) {
            Some(Some(page.flags[local]))
        } else {
            Some(None)
        }
    }

    pub(super) fn flag(&mut self, index: usize) -> Option<i32> {
        if index < self.flags.len() {
            return self.flags[index];
        }
        let offset = index - self.flags.len();
        let (slot, local) = (offset / ARRIVAL_PAGE_CELLS, offset % ARRIVAL_PAGE_CELLS);
        if self.page_flags[slot].steps[local] & Self::FLAGS_LOADED == 0 {
            let (x, z) = self.coordinates(index);
            let flags = self
                .base
                .x
                .checked_add(x)
                .zip(self.base.z.checked_add(z))
                .and_then(|(x, z)| {
                    (self.collision_at)(WorldTile {
                        x,
                        z,
                        level: self.base.level,
                    })
                });
            let page = &mut self.page_flags[slot];
            if let Some(flags) = flags {
                page.flags[local] = flags;
                page.set_has_flags(local);
            }
            page.steps[local] |= Self::FLAGS_LOADED;
            return flags;
        }
        self.cached_flag(index)
            .expect("loaded arrival flag remains cached")
    }

    #[inline]
    pub(super) fn forward_mask(&mut self, index: usize) -> u8 {
        if self.prepared(index) {
            return self.step(index) as u8;
        }
        self.prepare_forward_mask(index)
    }

    fn prepare_forward_mask(&mut self, index: usize) -> u8 {
        if index < self.flags.len() {
            if let Some(mask) = self.mask(index) {
                return mask;
            }
        }
        self.add_step(index, ARRIVAL_PAGED);
        let source_flags = self.flag(index);
        let mask = if source_flags.is_some() {
            let (x, z) = self.coordinates(index);
            let neighbors = DIRS.map(|(dx, dz)| self.index(x + dx, z + dz));
            let mut flags = [None; 8];
            for (flag, &next) in flags.iter_mut().zip(&neighbors) {
                *flag = self.flag(next);
            }
            packed_step_mask(&flags)
        } else {
            0
        };
        self.add_step(
            index,
            u16::from(mask)
                | Self::PREPARED
                | if flags_open(source_flags, CollisionFlag::SQ_BLOCKED) {
                    Self::WALKABLE
                } else {
                    0
                },
        );
        mask
    }

    #[inline]
    pub(super) fn prepared(&self, index: usize) -> bool {
        self.step(index) & Self::PREPARED != 0
    }

    #[inline]
    pub(super) fn walkable(&self, index: usize) -> bool {
        if self.prepared(index) {
            self.step(index) & Self::WALKABLE != 0
        } else if index < self.flags.len() {
            flags_open(self.flags[index], CollisionFlag::SQ_BLOCKED)
        } else {
            flags_open(self.cached_flag(index).flatten(), CollisionFlag::SQ_BLOCKED)
        }
    }

    #[inline]
    pub(super) fn mask(&mut self, index: usize) -> Option<u8> {
        let step = self.step(index);
        if step & ARRIVAL_PAGED != 0 {
            return None;
        }
        if step & Self::PREPARED != 0 {
            return Some(step as u8);
        }
        self.prepare_mask(index)
    }

    fn prepare_mask(&mut self, index: usize) -> Option<u8> {
        let (x, z) = (index / self.side, index % self.side);
        if x == 0 || z == 0 || x + 1 == self.side || z + 1 == self.side {
            return None;
        }
        let mask = if self.flags[index].is_some() {
            let flags = [
                self.flags[index - self.side],
                self.flags[index + self.side],
                self.flags[index - 1],
                self.flags[index + 1],
                self.flags[index - self.side - 1],
                self.flags[index + self.side - 1],
                self.flags[index - self.side + 1],
                self.flags[index + self.side + 1],
            ];
            packed_step_mask(&flags)
        } else {
            0
        };
        self.steps[index] = u16::from(mask)
            | Self::PREPARED
            | if flags_open(self.flags[index], CollisionFlag::SQ_BLOCKED) {
                Self::WALKABLE
            } else {
                0
            };
        Some(mask)
    }
}

/// The posted `step` mask bits for the eight [`DIRS`] neighbours of one cell:
/// W E N S, then the diagonals NE NW SE SW.
fn packed_step_mask(flags: &[Option<i32>; 8]) -> u8 {
    let w = flags_open(flags[0], CollisionFlag::PL_WALK_E);
    let e = flags_open(flags[1], CollisionFlag::PL_WALK_W);
    let n = flags_open(flags[2], CollisionFlag::PL_WALK_N);
    let s = flags_open(flags[3], CollisionFlag::PL_WALK_S);
    let mut mask = u8::from(w) | (u8::from(e) << 1) | (u8::from(n) << 2) | (u8::from(s) << 3);
    mask |= u8::from(w && n && flags_open(flags[4], CollisionFlag::PL_WALK_NE)) << 4;
    mask |= u8::from(e && n && flags_open(flags[5], CollisionFlag::PL_WALK_NW)) << 5;
    mask |= u8::from(w && s && flags_open(flags[6], CollisionFlag::PL_WALK_SE)) << 6;
    mask |= u8::from(e && s && flags_open(flags[7], CollisionFlag::PL_WALK_SW)) << 7;
    mask
}
