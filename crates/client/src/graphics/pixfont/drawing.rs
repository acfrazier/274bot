use super::super::colour::Colour;
use super::super::pix2d::{Blit, Pix2D};
use super::Glyph;

pub(super) fn basic_tag_colour(tag: &str) -> Option<i32> {
    match tag {
        "red" => Some(Colour::RED),
        "gre" => Some(Colour::GREEN),
        "blu" => Some(Colour::BLUE),
        "yel" => Some(Colour::YELLOW),
        "cya" => Some(Colour::CYAN),
        "mag" => Some(Colour::MAGENTA),
        "whi" => Some(Colour::WHITE),
        "bla" => Some(Colour::BLACK),
        _ => None,
    }
}

pub(super) fn extended_tag_colour(tag: &str) -> Option<i32> {
    match tag {
        "lre" => Some(Colour::LIGHTRED),
        "dre" => Some(Colour::DARKRED),
        "dbl" => Some(Colour::DARKBLUE),
        "or1" => Some(Colour::ORANGE1),
        "or2" => Some(Colour::ORANGE2),
        "or3" => Some(Colour::ORANGE3),
        "gr1" => Some(Colour::GREEN1),
        "gr2" => Some(Colour::GREEN2),
        "gr3" => Some(Colour::GREEN3),
        _ => None,
    }
}

pub(super) fn glyph_blit(surface: &Pix2D, glyph: &Glyph<'_>, x: i32, y: i32) -> Option<Blit> {
    let x = x + glyph.ox;
    let y = y + glyph.oy;
    let mut blit = Blit {
        w: glyph.w,
        h: glyph.h,
        src_off: 0,
        src_step: 0,
        dst_off: x + y * surface.width,
        dst_step: surface.width - glyph.w,
    };
    clip_glyph(surface, &mut blit, x, y);
    if blit.w > 0 && blit.h > 0 {
        Some(blit)
    } else {
        None
    }
}

fn clip_glyph(surface: &Pix2D, blit: &mut Blit, mut x: i32, mut y: i32) {
    if y < surface.clip_min_y {
        let cutoff = surface.clip_min_y - y;
        blit.h -= cutoff;
        y = surface.clip_min_y;
        blit.src_off += cutoff * blit.w;
        blit.dst_off += cutoff * surface.width;
    }
    if y + blit.h >= surface.clip_max_y {
        blit.h -= y + blit.h + 1 - surface.clip_max_y;
    }
    if x < surface.clip_min_x {
        let cutoff = surface.clip_min_x - x;
        blit.w -= cutoff;
        x = surface.clip_min_x;
        blit.src_off += cutoff;
        blit.dst_off += cutoff;
        blit.src_step += cutoff;
        blit.dst_step += cutoff;
    }
    if x + blit.w >= surface.clip_max_x {
        let cutoff = x + blit.w + 1 - surface.clip_max_x;
        blit.w -= cutoff;
        blit.src_step += cutoff;
        blit.dst_step += cutoff;
    }
}
