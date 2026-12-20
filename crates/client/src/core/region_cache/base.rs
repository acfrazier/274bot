use super::*;

#[derive(Default)]
struct PackedLocs {
    locs: Vec<PackedStaticLoc>,
    sprites: Vec<SceneSprite>,
    sprite_ids: HashMap<usize, u32>,
}

impl PackedLocs {
    fn push(&mut self, level: usize, x: usize, z: usize, slot: u8, info: u8, value: i32) {
        self.locs.push(PackedStaticLoc {
            x: x as u8,
            z: z as u8,
            level_layer: level as u8 | (slot << 2),
            info,
            value,
        });
    }

    fn push_word(&mut self, level: usize, x: usize, z: usize, slot: u8, word: &LocWord) {
        self.push(level, x, z, slot, word.info, word.typecode);
    }

    fn push_sprite(&mut self, world: &World, level: usize, x: usize, z: usize, index: usize) {
        let Some(sprite) = world.sprites.get(index).and_then(Option::as_ref) else {
            return;
        };
        let id = *self.sprite_ids.entry(index).or_insert_with(|| {
            self.sprites.push(SceneSprite {
                typecode: sprite.typecode,
                info: sprite.typecode2 as u8,
                level: sprite.level as i8,
                min_x: sprite.min_tile_x as u8,
                min_z: sprite.min_tile_z as u8,
                max_x: sprite.max_tile_x as u8,
                max_z: sprite.max_tile_z as u8,
            });
            (self.sprites.len() - 1) as u32
        });
        self.push(level, x, z, slot::SPRITE, 0, id as i32);
    }

    fn push_tile(&mut self, world: &World, level: usize, x: usize, z: usize) {
        let Some(tile) = world.square(level as i32, x as i32, z as i32) else {
            return;
        };
        if let Some(wall) = tile.wall.as_deref() {
            self.push_word(
                level,
                x,
                z,
                slot::WALL,
                &LocWord {
                    typecode: wall.typecode,
                    info: wall.typecode2 as u8,
                },
            );
        }
        for i in 0..tile.sprite_count as usize {
            if let Some(index) = tile.sprite(i) {
                self.push_sprite(world, level, x, z, index);
            }
        }
        if let Some(gd) = tile.ground_decor.as_deref() {
            self.push_word(
                level,
                x,
                z,
                slot::GROUND_DECOR,
                &LocWord {
                    typecode: gd.typecode,
                    info: gd.typecode2 as u8,
                },
            );
        }
        if let Some(decor) = tile.decor.as_deref() {
            self.push_word(
                level,
                x,
                z,
                slot::WALL_DECOR,
                &LocWord {
                    typecode: decor.typecode,
                    info: decor.typecode2 as u8,
                },
            );
        }
    }

    fn row_offsets(&self) -> Box<[u32; LEVELS * SIZE + 1]> {
        let mut row_offsets = Box::new([0u32; LEVELS * SIZE + 1]);
        let mut cursor = 0usize;
        for (row, offset) in row_offsets.iter_mut().take(LEVELS * SIZE).enumerate() {
            *offset = cursor as u32;
            while cursor < self.locs.len()
                && self.locs[cursor].level() * SIZE + usize::from(self.locs[cursor].x) == row
            {
                cursor += 1;
            }
        }
        row_offsets[LEVELS * SIZE] = self.locs.len() as u32;
        row_offsets
    }
}

fn empty_region_base() -> Arc<SharedRegionBase> {
    Arc::new(SharedRegionBase {
        key: None,
        params: None,
        cache: Weak::new(),
        groundh: Arc::new(vec![vec![vec![0; SIZE + 1]; SIZE + 1]; LEVELS]),
        mapl: Arc::new(vec![vec![vec![0; SIZE]; SIZE]; LEVELS]),
        base_collision: std::array::from_fn(|_| Arc::new(CollisionMap::new())),
        static_locs: Box::new([]),
        row_offsets: Box::new([0; LEVELS * SIZE + 1]),
        sprites: Box::new([]),
    })
}

impl SharedRegionBase {
    /// Extract the simulation result from a just-built world.
    pub(crate) fn extract(spec: RegionExtractSpec<'_>) -> Self {
        let RegionExtractSpec {
            key,
            params,
            cache,
            world,
            collision,
            groundh,
            mapl,
        } = spec;
        let packed = Self::pack_world_locs(world);
        // The sweep above already emits (level, x, z, slot) order; keep the
        // assertion cheap and the order stable for multi-sprite tiles.
        debug_assert!(packed.locs.is_sorted_by_key(PackedStaticLoc::sort_key));
        let row_offsets = packed.row_offsets();
        SharedRegionBase {
            key,
            params: Some(params),
            cache: Arc::downgrade(cache),
            groundh: Arc::new(groundh),
            mapl: Arc::new(mapl),
            base_collision: collision,
            static_locs: packed.locs.into_boxed_slice(),
            row_offsets,
            sprites: packed.sprites.into_boxed_slice(),
        }
    }

    fn pack_world_locs(world: &World) -> PackedLocs {
        let mut packed = PackedLocs::default();
        for level in 0..LEVELS {
            for x in 0..SIZE {
                for z in 0..SIZE {
                    packed.push_tile(world, level, x, z);
                }
            }
        }
        packed
    }

    /// The pre-build state every new client starts from: zero heights and
    /// flags, open collision, no locs.
    pub fn empty() -> Arc<SharedRegionBase> {
        static EMPTY: LazyLock<Arc<SharedRegionBase>> = LazyLock::new(empty_region_base);
        EMPTY.clone()
    }

    /// No locs and open collision over the given heights and flags (the
    /// state logout leaves).
    pub fn with_terrain(groundh: Arc<LevelHeightmaps>, mapl: Arc<MapFlags>) -> SharedRegionBase {
        let empty = Self::empty();
        SharedRegionBase {
            key: None,
            params: None,
            cache: Weak::new(),
            groundh,
            mapl,
            base_collision: empty.base_collision.clone(),
            static_locs: Box::new([]),
            row_offsets: Box::new([0; LEVELS * SIZE + 1]),
            sprites: Box::new([]),
        }
    }

    /// `(effective_lowmem, build_level)` of the build, when built.
    pub fn build_params(&self) -> Option<(bool, i32)> {
        self.params
    }

    pub fn key(&self) -> Option<&RegionKey> {
        self.key.as_ref()
    }

    /// Heap bytes this base owns, excluding allocator overhead.
    pub fn heap_bytes(&self) -> usize {
        let heights = (self.groundh.len() + self.groundh.iter().map(Vec::len).sum::<usize>())
            * std::mem::size_of::<Vec<i32>>()
            + LEVELS * (SIZE + 1) * (SIZE + 1) * std::mem::size_of::<i32>();
        let flags = (self.mapl.len() + self.mapl.iter().map(Vec::len).sum::<usize>())
            * std::mem::size_of::<Vec<u8>>()
            + LEVELS * SIZE * SIZE;
        heights
            + flags
            + LEVELS * SIZE * std::mem::size_of::<[i32; SIZE]>()
            + std::mem::size_of_val(&*self.static_locs)
            + std::mem::size_of_val(&*self.row_offsets)
            + std::mem::size_of_val(&*self.sprites)
    }

    fn tile_slice(&self, level: i32, x: i32, z: i32) -> &[PackedStaticLoc] {
        if !in_area(level, x, z) {
            return &[];
        }
        let row = level as usize * SIZE + x as usize;
        let start = self.row_offsets[row] as usize;
        let end = self.row_offsets[row + 1] as usize;
        let column = &self.static_locs[start..end];
        let z = z as u8;
        let first = column.partition_point(|loc| loc.z < z);
        let last = first + column[first..].partition_point(|loc| loc.z == z);
        &column[first..last]
    }

    pub(super) fn word(&self, level: i32, x: i32, z: i32, wanted: u8) -> Option<LocWord> {
        self.tile_slice(level, x, z)
            .iter()
            .find(|loc| loc.slot() == wanted)
            .map(|loc| LocWord {
                typecode: loc.value,
                info: loc.info,
            })
    }

    pub(super) fn tile_sprites(
        &self,
        level: i32,
        x: i32,
        z: i32,
    ) -> impl Iterator<Item = &SceneSprite> {
        self.tile_slice(level, x, z)
            .iter()
            .filter(|loc| loc.slot() == slot::SPRITE)
            .map(|loc| &self.sprites[loc.value as usize])
    }

    /// The full loc state of a tile.
    pub fn tile_locs(&self, level: i32, x: i32, z: i32) -> TileLocs {
        let mut tile = TileLocs::default();
        for loc in self.tile_slice(level, x, z) {
            let word = Some(LocWord {
                typecode: loc.value,
                info: loc.info,
            });
            match loc.slot() {
                slot::WALL => tile.wall = word,
                slot::SPRITE => tile.sprites.push(self.sprites[loc.value as usize]),
                slot::GROUND_DECOR => tile.ground_decor = word,
                _ => tile.decor = word,
            }
        }
        tile
    }

    pub(super) fn matches(&self, key: &RegionKey, cache: &Arc<Cache>) -> bool {
        self.key.as_ref() == Some(key)
            && self.cache.strong_count() > 0
            && std::ptr::eq(self.cache.as_ptr(), Arc::as_ptr(cache))
    }
}
