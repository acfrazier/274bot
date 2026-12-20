use super::PixFont;
use crate::io::{JagFile, Packet};

struct GlyphHeader {
    offset_x: i32,
    offset_y: i32,
    wi: i32,
    hi: i32,
    pixel_order: i32,
}

struct FontPackets {
    dat: Packet,
    idx: Packet,
}

pub(super) fn depack(archive: &JagFile, name: &str, quill: bool) -> Option<PixFont> {
    let mut packets = read_packets(archive, name)?;
    if packets.idx.available() < 7 * 256 {
        return None;
    }
    let mut font = PixFont::new();
    for c in 0..256 {
        if !decode_glyph(&mut font, &mut packets.dat, &mut packets.idx, c) {
            return None;
        }
    }
    let space_alias = if quill { 73 } else { 105 };
    font.char_advance[32] = font.char_advance[space_alias];
    Some(font)
}

fn read_packets(archive: &JagFile, name: &str) -> Option<FontPackets> {
    let mut dat = Packet::new(archive.read(&format!("{name}.dat"))?);
    let mut idx = Packet::new(archive.read("index.dat")?);
    if dat.available() < 2 {
        return None;
    }
    idx.pos = (dat.g2() + 4) as usize;
    if idx.available() < 1 {
        return None;
    }
    let pal_count = idx.g1();
    if pal_count > 0 {
        idx.pos = idx.pos.saturating_add((pal_count as usize - 1) * 3);
    }
    Some(FontPackets { dat, idx })
}

fn decode_glyph(font: &mut PixFont, dat: &mut Packet, idx: &mut Packet, c: usize) -> bool {
    let header = read_glyph_header(idx);
    font.char_offset_x[c] = header.offset_x;
    font.char_offset_y[c] = header.offset_y;
    font.char_mask_width[c] = header.wi;
    font.char_mask_height[c] = header.hi;
    let len = (header.wi as i64 * header.hi as i64) as usize;
    if dat.available() < len {
        return false;
    }
    font.char_mask[c] = vec![0i8; len];
    if header.pixel_order == 0 {
        for pixel in &mut font.char_mask[c] {
            *pixel = dat.g1b() as i8;
        }
    } else if header.pixel_order == 1 {
        for x in 0..header.wi {
            for y in 0..header.hi {
                font.char_mask[c][(x + y * header.wi) as usize] = dat.g1b() as i8;
            }
        }
    }
    if header.hi > font.height && c < 128 {
        font.height = header.hi;
    }
    font.char_offset_x[c] = 1;
    font.char_advance[c] = header.wi + 2;
    trim_glyph(font, c, header.wi, header.hi);
    true
}

fn read_glyph_header(idx: &mut Packet) -> GlyphHeader {
    let offset_x = idx.g1();
    let offset_y = idx.g1();
    let wi = idx.g2();
    let hi = idx.g2();
    let pixel_order = idx.g1();
    GlyphHeader {
        offset_x,
        offset_y,
        wi,
        hi,
        pixel_order,
    }
}

fn trim_glyph(font: &mut PixFont, c: usize, wi: i32, hi: i32) {
    let space = PixFont::glyph_row_sum(&font.char_mask[c], wi, hi, false);
    if space <= (hi / 7) as i64 {
        font.char_advance[c] -= 1;
        font.char_offset_x[c] = 0;
    }
    let space = PixFont::glyph_row_sum(&font.char_mask[c], wi, hi, true);
    if space <= (hi / 7) as i64 {
        font.char_advance[c] -= 1;
    }
}
