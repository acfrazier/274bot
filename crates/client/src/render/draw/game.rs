use crate::client::client::Client;
use crate::graphics::{Pix2D, PixMap};
use crate::io::JagFile;
use crate::render::budget::RenderLimit;
use crate::render::Renderer;

impl Renderer {
    /// `prepareGame` from client-ts (2001): allocate the in-game `PixMap`
    /// areas, lazily on the first `game_draw` (TS calls it after a
    /// successful login; this crate has no game-loading flow yet). Sized
    /// as TS: `area_game` 512×334 and the constructor-sized areas as
    /// `prepareGame` (the `areaBack*` strips themselves are the shared
    /// `Media` copy). `area_map` gets the `mapback` ring plotted at (0, 0)
    /// as TS 2022-2023, and the minimap/compass scanline masks are built
    /// from the shared `mapback.data` as TS 1180-1216. A missing `media`
    /// pack leaves the sprites `None` — `game_draw` still draws the panels
    /// that are present. `unload_title` releases all per-head title buffers;
    /// the next `prepare_title` reconstructs them from shared `Media` after
    /// logout, without retaining title imagery for logged-in heads.
    pub(crate) fn prepare_game(&mut self, client: &mut Client) {
        if self.area_chat.is_some() {
            return;
        }

        self.unload_title();
        self.load_fonts(client);

        self.area_game = Some(PixMap::new(512, 334));
        self.area_map = Some(PixMap::new(172, 156));
        self.area_side = Some(PixMap::new(190, 261));
        self.area_chat = Some(PixMap::new(479, 96));
        self.area_backbase1 = Some(PixMap::new(496, 50));
        self.area_backbase2 = Some(PixMap::new(269, 37));
        self.area_backhmid1 = Some(PixMap::new(249, 45));

        // TS prepareGame 2022-2023: `area_map` starts as the `mapback`
        // ring (a fresh `PixMap` is already zeroed, so the `cls()` is a
        // no-op here). `minimapDraw` rotates the map inside the ring. The
        // ring sprite is the shared `Media` copy (task 6).
        if let Some(map) = self.area_map.as_mut() {
            let mut surface = Pix2D::with_pixels(&mut map.pixels, map.width, map.height);
            if let Some(mapback) = &self.media.mapback {
                mapback.plot_sprite(&mut surface, 0, 0);
            }
        }

        // Run unconditionally so a missing `media` pack still leaves the
        // masks sized (zeroed) for `minimap_draw`'s rotate-plots.
        self.build_minimap_masks(client);

        // TS maininit 1152-1154 `unpackTextures` / `initColourTable` /
        // `initPool`: depack the 50 textures from the `textures` jag, then
        // initialise the texel pool and the gamma-corrected per-texture
        // palettes (the palette half of `initColourTable`; the global
        // colour table was built in `Client::new`). A missing `textures`
        // jag skips the depacks — textured ground then falls back to the
        // average-colour gouraud branch instead of drawing nothing.
        let textures_path = format!("{}/textures", client.resource_cache_dir());
        if let Ok(bytes) = std::fs::read(&textures_path) {
            let jag = JagFile::new(bytes);
            self.pix3d.unpack_textures(&jag);
        }
        self.pix3d.init_pool(20);
        self.pix3d.init_texture_palettes(0.8);
        // Mirror the texture averages onto `Client` so the sim's
        // `map_build` → `finish_build` ground overlays read them without
        // holding the renderer.
        self.pix3d.refresh_texture_averages();
        client.tex_average = self.pix3d.tex_average;

        client.redraw_frame = true;
    }
}

impl Renderer {
    /// TS 1180-1216: the per-row scanline masks from `mapback.data` that
    /// `scanlineRotatePlotSprite` plots through — the compass rows 0..32
    /// over columns 0..33, and the minimap rows 5..155 over columns 25..171
    /// (the `x > 34 || y > 34` gate keeps the compass ring out of the
    /// minimap mask). The masks are offsets/lengths of the transparent runs,
    /// so the plot never paints over the `mapback` ring. A row without a
    /// transparent run keeps `left = 999` (`right - left` negative → the
    /// plot loop is empty). Without `mapback` the masks stay all-zero sized
    /// (33/151), so the rotate-plots are no-ops instead of indexing an empty
    /// slice — a missing `media` pack must not panic `minimap_draw`.
    pub(super) fn build_minimap_masks(&mut self, _client: &mut Client) {
        self.compass_mask_line_offsets = vec![0; 33];
        self.compass_mask_line_lengths = vec![0; 33];
        self.minimap_mask_line_offsets = vec![0; 151];
        self.minimap_mask_line_lengths = vec![0; 151];
        let Some(mapback) = &self.media.mapback else {
            return;
        };
        for y in 0..33 {
            let mut left = 999;
            let mut right = 0;
            for x in 0..34 {
                if mapback.data[(x + y * mapback.wi) as usize] == 0 {
                    if left == 999 {
                        left = x;
                    }
                } else if left != 999 {
                    right = x;
                    break;
                }
            }
            self.compass_mask_line_offsets[y as usize] = left;
            self.compass_mask_line_lengths[y as usize] = right - left;
        }
        for y in 5..156 {
            let mut left = 999;
            let mut right = 0;
            for x in 25..172 {
                if mapback.data[(x + y * mapback.wi) as usize] == 0 && (x > 34 || y > 34) {
                    if left == 999 {
                        left = x;
                    }
                } else if left != 999 {
                    right = x;
                    break;
                }
            }
            self.minimap_mask_line_offsets[(y - 5) as usize] = left - 25;
            self.minimap_mask_line_lengths[(y - 5) as usize] = right - left;
        }
    }
}

impl Renderer {
    /// `drawSide` from client-ts (11098): plot `invback` into `area_side`,
    /// draw the open side interface (`side_modal_id`, else the active tab's
    /// `side_icon`) via `drawInterface` (TS 11106-11110), the side-area
    /// minimenu (TS 11113), and blit at (553, 205). The trailing
    /// `areaGame.setPixels()` (no global Pix2D target) is not ported.
    pub(crate) fn draw_side(&mut self, client: &mut Client) -> Result<(), RenderLimit> {
        // Keep the already-composited side panel while the host owns journal
        // paint. The caller still runs animate_interface and clears the
        // redraw latch, so interface state continues to advance.
        if client.journal_paint_hidden() {
            return Ok(());
        }
        let mut side = self.area_side.take();
        let result = if let Some(side) = side.as_mut() {
            let mut surface = Pix2D::with_pixels(&mut side.pixels, side.width, side.height);
            (|| -> Result<(), RenderLimit> {
                // `draw_interface`'s TYPE_MODEL arm rasters into this surface:
                // bind `pix3d` to it once before drawing.
                self.pix3d.set_clipping(surface.width, surface.height);
                if let Some(invback) = &self.media.invback {
                    invback.plot_sprite(&mut surface, 0, 0);
                }
                if client.side_modal_id != -1 {
                    self.draw_interface(client, client.side_modal_id, 0, 0, 0, &mut surface)?;
                } else if client.side_icon.get(client.active_icon as usize).copied() != Some(-1) {
                    self.draw_interface(
                        client,
                        client.side_icon[client.active_icon as usize],
                        0,
                        0,
                        0,
                        &mut surface,
                    )?;
                }
                if client.is_menu_open && client.menu_area == 1 {
                    self.draw_minimenu(client, &mut surface);
                }
                Ok(())
            })()
        } else {
            Ok(())
        };
        self.area_side = side;
        result?;
        if let Some(side) = self.area_side.as_ref() {
            side.blit_into(&mut self.draw_area, 553, 205);
        }
        Ok(())
    }
}

impl Renderer {
    /// `Client.invNumber` from the Java oracle (Client.java 1394-1401):
    /// stack counts under 100k as-is, then `K` per 1000, else `M` per
    /// 1000000 (integer division, so 1500 -> "1500"; `K` starts at 100000).
    pub fn inv_number(&self, _client: &Client, amount: i32) -> String {
        if amount < 100000 {
            amount.to_string()
        } else if amount < 10000000 {
            format!("{}K", amount / 1000)
        } else {
            format!("{}M", amount / 1000000)
        }
    }
}

impl Renderer {
    /// `Client.niceNumber` from client-ts (10278-10289): comma-group the
    /// decimal every 3 digits from the right, then abbreviate counts over 4
    /// characters as `K` and over 8 as `million`, keeping the grouped value
    /// in parentheses; always prefixed with a space.
    pub fn nice_number(&self, _client: &Client, amount: i32) -> String {
        let mut s = amount.to_string();
        let mut i = s.len() as i32 - 3;
        while i > 0 {
            s.insert(i as usize, ',');
            i -= 3;
        }
        if s.len() > 8 {
            let (prefix, _) = s.split_at(s.len() - 8);
            s = format!("@gre@{prefix} million @whi@({s})");
        } else if s.len() > 4 {
            let (prefix, _) = s.split_at(s.len() - 4);
            s = format!("@cya@{prefix}K @whi@({s})");
        }
        format!(" {s}")
    }
}
