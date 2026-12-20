use super::super::pix2d::{Blit, Pix2D};
use super::super::pix8::Pix8;
use super::super::sprite::{clipped_blit, plot_masked, plot_quick, Placement};
use super::rotate::Rotation;
use super::{Pix32, RotateBlit};

pub(super) fn quick_plot_sprite(image: &Pix32, surface: &mut Pix2D, x: i32, y: i32) {
    let placement = Placement {
        x,
        y,
        w: image.wi,
        h: image.hi,
        xof: image.xof,
        yof: image.yof,
    };
    if let Some(blit) = clipped_blit(surface, placement) {
        plot_quick(surface, &image.data, blit);
    }
}

pub(super) fn plot_sprite(image: &Pix32, surface: &mut Pix2D, x: i32, y: i32) {
    let placement = Placement {
        x,
        y,
        w: image.wi,
        h: image.hi,
        xof: image.xof,
        yof: image.yof,
    };
    if let Some(blit) = clipped_blit(surface, placement) {
        plot_masked(surface, &image.data, blit, |rgb, _| {
            if rgb == 0 {
                None
            } else {
                Some(rgb)
            }
        });
    }
}

pub(super) fn trans_plot_sprite(image: &Pix32, surface: &mut Pix2D, x: i32, y: i32, alpha: i32) {
    let placement = Placement {
        x,
        y,
        w: image.wi,
        h: image.hi,
        xof: image.xof,
        yof: image.yof,
    };
    if let Some(blit) = clipped_blit(surface, placement) {
        tran_sprite(image, surface, blit, alpha);
    }
}

fn tran_sprite(image: &Pix32, surface: &mut Pix2D, blit: Blit, alpha: i32) {
    let Blit {
        w,
        h,
        mut src_off,
        src_step,
        mut dst_off,
        dst_step,
    } = blit;
    let inv_alpha = 256 - alpha;
    for _ in 0..h {
        for _ in 0..w {
            let rgb = image.data.get(src_off as usize).copied().unwrap_or(0);
            src_off += 1;
            if rgb != 0 {
                let dst_rgb = surface.pixels[dst_off as usize];
                surface.pixels[dst_off as usize] = ((((rgb & 0xff00ff)
                    .wrapping_mul(alpha)
                    .wrapping_add((dst_rgb & 0xff00ff).wrapping_mul(inv_alpha)))
                    & 0xff00_ff00u32 as i32)
                    + (((rgb & 0xff00).wrapping_mul(alpha)
                        + (dst_rgb & 0xff00).wrapping_mul(inv_alpha))
                        & 0xff0000))
                    >> 8;
                surface.mark_pixel(dst_off);
            }
            dst_off += 1;
        }
        dst_off += dst_step;
        src_off += src_step;
    }
}

pub(super) fn scanline_rotate_plot_sprite(
    image: &Pix32,
    surface: &mut Pix2D,
    blit: RotateBlit,
    line_start: &[i32],
    line_width: &[i32],
) {
    let mut rotation = Rotation::new(surface, blit, 326.11);
    let h = blit.h;
    let sin_zoom = rotation.sin_zoom;
    let cos_zoom = rotation.cos_zoom;
    for i in 0..h {
        let dst_off = line_start[i as usize];
        let dst_start = rotation.left_off + dst_off;
        let width = line_width[i as usize];
        let mut src_x = rotation.left_x.wrapping_add(cos_zoom.wrapping_mul(dst_off));
        let mut src_y = rotation.left_y.wrapping_sub(sin_zoom.wrapping_mul(dst_off));
        for dst_x in dst_start..dst_start + width {
            let idx = (src_x >> 16) as i64 + (src_y >> 16) as i64 * image.wi as i64;
            if let Some(p) = surface.pixels.get_mut(dst_x as usize) {
                *p = image.data.get(idx as usize).copied().unwrap_or(0);
                surface.mark_pixel(dst_x);
            }
            src_x = src_x.wrapping_add(cos_zoom);
            src_y = src_y.wrapping_sub(sin_zoom);
        }
        rotation.advance_row(surface);
    }
}

pub(super) fn rotate_plot_sprite(image: &Pix32, surface: &mut Pix2D, blit: RotateBlit) {
    let mut rotation = Rotation::new(surface, blit, 1.0);
    let w = blit.w;
    let h = blit.h;
    let sin_zoom = rotation.sin_zoom;
    let cos_zoom = rotation.cos_zoom;
    for _ in 0..h {
        let mut src_x = rotation.left_x;
        let mut src_y = rotation.left_y;
        for dst_x in (rotation.left_off..).take(w as usize) {
            let idx = (src_x >> 16) as i64 + (src_y >> 16) as i64 * image.owi as i64;
            match image.data.get(idx as usize) {
                None => {
                    if let Some(p) = surface.pixels.get_mut(dst_x as usize) {
                        *p = 0;
                        surface.mark_pixel(dst_x);
                    }
                }
                Some(&0) => {}
                Some(&rgb) => {
                    if let Some(p) = surface.pixels.get_mut(dst_x as usize) {
                        *p = rgb;
                        surface.mark_pixel(dst_x);
                    }
                }
            }
            src_x = src_x.wrapping_add(cos_zoom);
            src_y = src_y.wrapping_sub(sin_zoom);
        }
        rotation.advance_row(surface);
    }
}

pub(super) fn scanline_plot_sprite(
    image: &Pix32,
    surface: &mut Pix2D,
    mask: &Pix8,
    x: i32,
    y: i32,
) {
    let placement = Placement {
        x,
        y,
        w: image.wi,
        h: image.hi,
        xof: image.xof,
        yof: image.yof,
    };
    if let Some(blit) = clipped_blit(surface, placement) {
        plot_scanline(image, surface, blit, &mask.data);
    }
}

fn plot_scanline(image: &Pix32, surface: &mut Pix2D, blit: Blit, mask: &[i8]) {
    plot_masked(surface, &image.data, blit, |rgb, dst_off| {
        if rgb != 0 && mask.get(dst_off as usize).copied().unwrap_or(1) == 0 {
            Some(rgb)
        } else {
            None
        }
    });
}
