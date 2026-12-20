use super::Pix32;
use crate::datastruct::Links;
use crate::graphics::sprite::{self, PalettePolicy};
use crate::io::{JagFile, Packet};
use crate::render::budget::{BudgetCharge, ByteBudget, RenderLimit};

pub(super) fn depack(jag: &JagFile, name: &str, sprite: i32) -> Option<Pix32> {
    let mut dat = Packet::new(jag.read(&format!("{name}.dat"))?);
    let mut index = Packet::new(jag.read("index.dat")?);
    let prefix = sprite::read_prefix(&mut dat, &mut index)?;
    let mut bpal = vec![0i32; prefix.palette_count as usize];
    sprite::read_palette_into(&mut index, &mut bpal, PalettePolicy::ZeroToOne);
    if !sprite::skip_sprites(&mut dat, &mut index, sprite) {
        return None;
    }
    let dimensions = sprite::read_dimensions(&dat, &mut index)?;
    let mut image = Pix32::new(dimensions.wi, dimensions.hi);
    image.xof = dimensions.xof;
    image.yof = dimensions.yof;
    image.owi = prefix.owi;
    image.ohi = prefix.ohi;
    sprite::decode_rgb(
        &mut dat,
        &mut image.data,
        dimensions.wi,
        dimensions.hi,
        dimensions.encoding,
        &bpal,
    );
    Some(image)
}

struct RenderPackets {
    dat: Packet,
    index: Packet,
}

impl RenderPackets {
    fn read(
        jag: &JagFile,
        name: &str,
        scratch_budget: &ByteBudget,
    ) -> Result<Option<Self>, RenderLimit> {
        let Some((dat_bytes, _dat_charge)) =
            jag.read_render_suffix(name, ".dat", scratch_budget)?
        else {
            return Ok(None);
        };
        let Some((index_bytes, _index_charge)) = jag.read_render("index.dat", scratch_budget)?
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            dat: Packet::new(dat_bytes),
            index: Packet::new(index_bytes),
        }))
    }
}

pub(super) fn depack_render(
    jag: &JagFile,
    name: &str,
    sprite_index: i32,
    scratch_budget: &ByteBudget,
    retained_budget: &ByteBudget,
) -> Result<Option<(Pix32, BudgetCharge)>, RenderLimit> {
    let Some(mut packets) = RenderPackets::read(jag, name, scratch_budget)? else {
        return Ok(None);
    };
    let Some(prefix) = sprite::read_prefix(&mut packets.dat, &mut packets.index) else {
        return Ok(None);
    };
    let palette = allocate_palette(prefix.palette_count, &mut packets.index, scratch_budget)?;
    if !sprite::skip_sprites(&mut packets.dat, &mut packets.index, sprite_index) {
        return Ok(None);
    }
    let Some(dimensions) = sprite::read_dimensions(&packets.dat, &mut packets.index) else {
        return Ok(None);
    };
    decode_render_image(prefix, dimensions, packets.dat, palette, retained_budget)
}

fn allocation_limit(budget: &ByteBudget) -> RenderLimit {
    RenderLimit::new(budget.resource(), usize::MAX, budget.maximum())
}

fn checked_bytes(len: usize, budget: &ByteBudget) -> Result<usize, RenderLimit> {
    len.checked_mul(std::mem::size_of::<i32>())
        .ok_or_else(|| allocation_limit(budget))
}

fn allocate_palette(
    count: i32,
    index: &mut Packet,
    budget: &ByteBudget,
) -> Result<Vec<i32>, RenderLimit> {
    let palette_len = count as usize;
    let palette_bytes = checked_bytes(palette_len, budget)?;
    let mut palette_charge = budget.reserve(palette_bytes)?;
    let mut palette = Vec::new();
    palette
        .try_reserve_exact(palette_len)
        .map_err(|_| allocation_limit(budget))?;
    palette.resize(palette_len, 0i32);
    palette_charge.resize(checked_bytes(palette.capacity(), budget)?)?;
    sprite::read_palette_into(index, &mut palette, PalettePolicy::ZeroToOne);
    Ok(palette)
}

fn allocate_pixels(
    len: usize,
    budget: &ByteBudget,
) -> Result<(Vec<i32>, BudgetCharge), RenderLimit> {
    let pixel_bytes = checked_bytes(len, budget)?;
    let mut pixel_charge = budget.reserve(pixel_bytes)?;
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(len)
        .map_err(|_| allocation_limit(budget))?;
    pixels.resize(len, 0i32);
    pixel_charge.resize(checked_bytes(pixels.capacity(), budget)?)?;
    Ok((pixels, pixel_charge))
}

fn decode_render_image(
    prefix: sprite::SpritePrefix,
    dimensions: sprite::SpriteDimensions,
    mut dat: Packet,
    palette: Vec<i32>,
    retained_budget: &ByteBudget,
) -> Result<Option<(Pix32, BudgetCharge)>, RenderLimit> {
    let pixel_len = (dimensions.wi as usize)
        .checked_mul(dimensions.hi as usize)
        .ok_or_else(|| allocation_limit(retained_budget))?;
    if dat.available() < pixel_len {
        return Ok(None);
    }
    let (mut pixels, pixel_charge) = allocate_pixels(pixel_len, retained_budget)?;
    sprite::decode_rgb(
        &mut dat,
        &mut pixels,
        dimensions.wi,
        dimensions.hi,
        dimensions.encoding,
        &palette,
    );
    let image = Pix32 {
        data: pixels,
        wi: dimensions.wi,
        hi: dimensions.hi,
        xof: dimensions.xof,
        yof: dimensions.yof,
        owi: prefix.owi,
        ohi: prefix.ohi,
        links: Links::new(0),
    };
    Ok(Some((image, pixel_charge)))
}
