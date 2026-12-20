use std::collections::{BTreeMap, HashSet};
use std::sync::{Mutex, OnceLock};

use crate::dash3d::Model;

use super::state::{accept_tile, accept_tile_id, frame_no, kind_name, next_seq, PREFIX};

const MAX_SHADE_KEYS: usize = 4096;
pub(super) const MAX_HIST_BUCKETS: usize = 24;
pub(super) const SENTINEL: i32 = 12_345_678;

static SHADE_DUMPED: OnceLock<Mutex<HashSet<ShadeKey>>> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct ShadeKey {
    pub(super) layer: u8,
    pub(super) world_x: i32,
    pub(super) world_z: i32,
    pub(super) id: i32,
}

fn shade_once(key: ShadeKey) -> bool {
    let dumped = SHADE_DUMPED.get_or_init(|| Mutex::new(HashSet::new()));
    let Ok(mut dumped) = dumped.lock() else {
        return false;
    };
    if dumped.contains(&key) {
        return false;
    }
    if dumped.len() >= MAX_SHADE_KEYS {
        return false;
    }
    dumped.insert(key);
    true
}

pub(super) fn format_hist(values: &[i32]) -> String {
    if values.is_empty() {
        return "none".to_string();
    }
    let mut counts: BTreeMap<i32, u32> = BTreeMap::new();
    for &v in values {
        *counts.entry(v).or_insert(0) += 1;
    }
    let unique = counts.len();
    let mut parts: Vec<String> = counts
        .iter()
        .take(MAX_HIST_BUCKETS)
        .map(|(v, n)| format!("{v}:{n}"))
        .collect();
    if unique > MAX_HIST_BUCKETS {
        parts.push(format!("+{}", unique - MAX_HIST_BUCKETS));
    }
    parts.join(",")
}

pub(super) fn shade_stats(values: &[i32]) -> (i32, i32, u32, u32, u32) {
    let mut min = i32::MAX;
    let mut max = i32::MIN;
    let mut unlit = 0u32;
    let mut shade2 = 0u32;
    let mut sentinel = 0u32;
    for &v in values {
        min = min.min(v);
        max = max.max(v);
        if v == 0 {
            unlit += 1;
        }
        if v == SENTINEL {
            sentinel += 1;
        }
        if v != SENTINEL && (v & 0x7f) == 2 {
            shade2 += 1;
        }
    }
    if values.is_empty() {
        min = 0;
        max = 0;
    }
    (min, max, unlit, shade2, sentinel)
}

fn rtype_hist(render_type: Option<&[i32]>, n: usize) -> (u32, String) {
    let Some(rt) = render_type else {
        return (0, "none".to_string());
    };
    let slice = &rt[..n.min(rt.len())];
    let hidden = slice.iter().filter(|&&t| t == -1).count() as u32;
    (hidden, format_hist(slice))
}

fn tex_summary(model: &Model, n: usize) -> String {
    let textured_rt = match model.face_render_type.as_deref() {
        Some(rt) => rt
            .iter()
            .take(n)
            .filter(|&&t| t != -1 && t & 0x2 == 0x2)
            .count(),
        None => 0,
    };
    format!("faces={textured_rt} num_t={}", model.num_t)
}

/// Wall/decor face shades, once per loc+tile+layer for this armed run.
/// `layer` is `wall`, `wall2`, or `decor`. Identity is tile + loc id.
pub fn loc_shades(local_x: i32, local_z: i32, typecode: i32, layer: &'static str, model: &Model) {
    let Some((wx, wz, id, kind)) = accept_tile_id(local_x, local_z, typecode) else {
        return;
    };
    let layer_code = match layer {
        "wall" => 1,
        "wall2" => 2,
        "decor" => 3,
        _ => 4,
    };
    if !shade_once(ShadeKey {
        layer: layer_code,
        world_x: wx,
        world_z: wz,
        id,
    }) {
        return;
    }
    let n =
        (model.num_faces as usize).min(model.face_colour_a.as_ref().map(|v| v.len()).unwrap_or(0));
    let fca = model.face_colour_a.as_ref().map(|v| &v[..n]).unwrap_or(&[]);
    let (fca_min, fca_max, unlit, shade2, sentinel) = shade_stats(fca);
    let (hidden, rtypes) = rtype_hist(model.face_render_type.as_deref(), model.num_faces as usize);
    let hsl = model
        .face_colour
        .as_ref()
        .map(|v| format_hist(&v[..n.min(v.len())]))
        .unwrap_or_else(|| "none".to_string());
    let seq = next_seq();
    eprintln!(
        "{PREFIX} f={} seq={seq} shade loc tile={wx},{wz} local={local_x},{local_z} id={id} kind={} tc={typecode} layer={layer} faces={} hidden={hidden} unlit={unlit} shade2={shade2} sentinel={sentinel} fca_min={fca_min} fca_max={fca_max} hist={} rtype={rtypes} tex={} hsl={hsl}",
        frame_no(),
        kind_name(kind),
        model.num_faces,
        format_hist(fca),
        tex_summary(model, model.num_faces as usize)
    );
}

/// One tile's ground shade inputs: the ground source that drew it, the
/// overlay stamp's shape and texture, and the face/corner colours.
pub struct GroundShades<'a> {
    pub src: &'static str,
    pub shape: i32,
    pub rotation: i32,
    pub texture: i32,
    pub overlay: i32,
    pub underlay: i32,
    pub face_colour_a: &'a [i32],
    pub colours: [i32; 4],
    pub colour2: [i32; 4],
}

impl GroundShades<'static> {
    /// A tile with no overlay, quick ground or stamp.
    pub const NONE: Self = Self {
        src: "none",
        shape: 0,
        rotation: 0,
        texture: -1,
        overlay: 0,
        underlay: 0,
        face_colour_a: &[],
        colours: [0; 4],
        colour2: [0; 4],
    };
}

/// Ground overlay / quick / stamp shades, once per tile for this armed run.
pub fn ground_shades(local_x: i32, local_z: i32, shades: GroundShades<'_>) {
    let Some((wx, wz)) = accept_tile(local_x, local_z) else {
        return;
    };
    if !shade_once(ShadeKey {
        layer: 0,
        world_x: wx,
        world_z: wz,
        id: 0,
    }) {
        return;
    }
    let (fca_min, fca_max, unlit, shade2, sentinel) = shade_stats(shades.face_colour_a);
    let seq = next_seq();
    eprintln!(
        "{PREFIX} f={} seq={seq} shade ground tile={wx},{wz} local={local_x},{local_z} src={} shape={} rot={} tex={} overlay={} underlay={} faces={} hidden=0 unlit={unlit} shade2={shade2} sentinel={sentinel} fca_min={fca_min} fca_max={fca_max} hist={} colours={},{},{},{} colour2={},{},{},{}",
        frame_no(),
        shades.src,
        shades.shape,
        shades.rotation,
        shades.texture,
        shades.overlay,
        shades.underlay,
        shades.face_colour_a.len(),
        format_hist(shades.face_colour_a),
        shades.colours[0],
        shades.colours[1],
        shades.colours[2],
        shades.colours[3],
        shades.colour2[0],
        shades.colour2[1],
        shades.colour2[2],
        shades.colour2[3]
    );
}
