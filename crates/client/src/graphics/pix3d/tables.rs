use super::super::pix8::Pix8;
use std::cell::Cell;
use std::sync::OnceLock;

pub struct Pix3D;
struct TrigTables {
    div_table: [i32; 512],
    div_table2: [i32; 2048],
    sin_table: [i32; 2048],
    cos_table: [i32; 2048],
}

static TRIG: OnceLock<TrigTables> = OnceLock::new();
/// One table per options-panel brightness (0.9/0.8/0.7/0.6). Java rebuilds
/// the table on each slider click; a single OnceLock made the slider a no-op.
static COLOUR_TABLES: [OnceLock<Box<[i32; 65536]>>; 4] = [
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
];
thread_local! {
    /// Active brightness slot (0.9/0.8/0.7/0.6). Per-thread so two panel
    /// slots with different options-panel brightness do not fight. Default
    /// 1 is 0.8, matching `Renderer::new`.
    static COLOUR_TABLE_SLOT: Cell<usize> = const { Cell::new(1) };
}

fn brightness_slot(brightness: f64) -> usize {
    if (brightness - 0.9).abs() < 0.05 {
        0
    } else if (brightness - 0.8).abs() < 0.05 {
        1
    } else if (brightness - 0.7).abs() < 0.05 {
        2
    } else {
        3
    }
}

fn slot_brightness(slot: usize) -> f64 {
    match slot {
        0 => 0.9,
        1 => 0.8,
        2 => 0.7,
        _ => 0.6,
    }
}

fn trig() -> &'static TrigTables {
    TRIG.get_or_init(|| {
        let mut div_table = [0i32; 512];
        for (i, slot) in div_table.iter_mut().enumerate().skip(1) {
            *slot = 32768 / i as i32;
        }
        let mut div_table2 = [0i32; 2048];
        for (i, slot) in div_table2.iter_mut().enumerate().skip(1) {
            *slot = 65536 / i as i32;
        }
        let mut sin_table = [0i32; 2048];
        let mut cos_table = [0i32; 2048];
        for i in 0..2048 {
            // angular frequency: 2 * pi / 2048 = 0.0030679615757712823
            // * 65536 = maximum amplitude
            sin_table[i] = (f64::sin(i as f64 * 0.0030679615757712823) * 65536.0) as i32;
            cos_table[i] = (f64::cos(i as f64 * 0.0030679615757712823) * 65536.0) as i32;
        }
        TrigTables {
            div_table,
            div_table2,
            sin_table,
            cos_table,
        }
    })
}

impl Pix3D {
    pub fn div_table() -> &'static [i32; 512] {
        &trig().div_table
    }

    pub fn div_table2() -> &'static [i32; 2048] {
        &trig().div_table2
    }

    pub fn sin_table() -> &'static [i32; 2048] {
        &trig().sin_table
    }

    pub fn cos_table() -> &'static [i32; 2048] {
        &trig().cos_table
    }

    /// Builds the 65536-entry HSL→RGB colour table once (Java `Pix3D`
    /// allocates it with `new int[65536]`). The TS adds
    /// `Math.random() * 0.03 - 0.015` jitter to `brightness`; this port
    /// keeps the table deterministic (deviation documented). The table is
    /// heap-allocated like Java's `new int[65536]`, and `build_colour_table`
    /// fills it through a `&mut` slice: building an inline `[i32; 65536]`
    /// passed the 256 KB table by value several times through the `OnceLock`
    /// machinery (~1.9 MB of stack in debug), leaving `Client::new` within
    /// ~16 KB of the 2 MB test-thread stack.
    pub fn init_colour_table(brightness: f64) {
        let slot = brightness_slot(brightness);
        COLOUR_TABLES[slot].get_or_init(|| {
            let mut table: Box<[i32; 65536]> = vec![0i32; 65536]
                .into_boxed_slice()
                .try_into()
                .expect("the boxed slice holds exactly 65536 entries");
            build_colour_table(&mut table[..], slot_brightness(slot));
            table
        });
        COLOUR_TABLE_SLOT.with(|s| s.set(slot));
    }

    pub fn colour_table() -> &'static [i32; 65536] {
        let slot = COLOUR_TABLE_SLOT.with(|s| s.get());
        COLOUR_TABLES[slot]
            .get()
            .or_else(|| COLOUR_TABLES[1].get())
            .expect("Pix3D::init_colour_table must be called before colour_table()")
            .as_ref()
    }

    /// The brightness (0.9/0.8/0.7/0.6) the current colour table was built
    /// at, so the GPU scene shader's `hslToRgb` applies the same gamma the
    /// CPU flat-face `colour_table()` baked in.
    pub fn colour_brightness() -> f64 {
        let slot = COLOUR_TABLE_SLOT.with(|s| s.get());
        slot_brightness(slot)
    }

    pub(super) fn gamma_correct(rgb: i32, gamma: f64) -> i32 {
        let r = (rgb >> 16) as f64 / 256.0;
        let g = ((rgb >> 8) & 0xff) as f64 / 256.0;
        let b = (rgb & 0xff) as f64 / 256.0;

        let pow_r = r.powf(gamma);
        let pow_g = g.powf(gamma);
        let pow_b = b.powf(gamma);

        let int_r = (pow_r * 256.0) as i32;
        let int_g = (pow_g * 256.0) as i32;
        let int_b = (pow_b * 256.0) as i32;
        (int_r << 16) + (int_g << 8) + int_b
    }

    /// Native texture average for one depacked texture at the client's
    /// default 0.8 texture brightness, without constructing a draw context.
    pub fn texture_average(texture: &Pix8) -> i32 {
        Self::average_texture_palette(
            texture
                .bpal
                .iter()
                .map(|&rgb| Self::gamma_correct(rgb, 0.8)),
            texture.bpal.len(),
        )
    }

    pub(super) fn average_texture_palette(
        palette: impl Iterator<Item = i32>,
        length: usize,
    ) -> i32 {
        if length == 0 {
            return 1;
        }
        let mut red = 0;
        let mut green = 0;
        let mut blue = 0;
        for rgb in palette {
            red += (rgb >> 16) & 0xff;
            green += (rgb >> 8) & 0xff;
            blue += rgb & 0xff;
        }
        let length = length as i32;
        let average = ((red / length) << 16) + ((green / length) << 8) + (blue / length);
        Self::gamma_correct(average, 1.4).max(1)
    }
}

fn hsl_channel(t: f64, p: f64, q: f64) -> f64 {
    if t * 6.0 < 1.0 {
        p + (q - p) * 6.0 * t
    } else if t * 2.0 < 1.0 {
        q
    } else if t * 3.0 < 2.0 {
        p + (q - p) * (0.6666666666666666 - t) * 6.0
    } else {
        p
    }
}

fn hsl_rgb(hue: f64, saturation: f64, lightness: f64) -> i32 {
    let mut r = lightness;
    let mut g = lightness;
    let mut b = lightness;
    if saturation != 0.0 {
        let q = if lightness < 0.5 {
            lightness * (saturation + 1.0)
        } else {
            lightness + saturation - lightness * saturation
        };
        let p = lightness * 2.0 - q;
        let mut t = hue + 0.3333333333333333;
        if t > 1.0 {
            t -= 1.0;
        }
        let mut d11 = hue - 0.3333333333333333;
        if d11 < 0.0 {
            d11 += 1.0;
        }
        r = hsl_channel(t, p, q);
        g = hsl_channel(hue, p, q);
        b = hsl_channel(d11, p, q);
    }
    let int_r = (r * 256.0) as i32;
    let int_g = (g * 256.0) as i32;
    let int_b = (b * 256.0) as i32;
    (int_r << 16) + (int_g << 8) + int_b
}

fn build_colour_table(table: &mut [i32], brightness: f64) {
    let mut offset = 0;
    for y in 0..512 {
        let hue = ((y / 8) as f64) / 64.0 + 0.0078125;
        let saturation = ((y & 0x7) as f64) / 8.0 + 0.0625;
        for x in 0..128 {
            let lightness = x as f64 / 128.0;
            table[offset] = Pix3D::gamma_correct(hsl_rgb(hue, saturation, lightness), brightness);
            offset += 1;
        }
    }
}
