//! Cache-model wireframes for `--vector-demo --vector-models`.
//!
//! Triangles become a deduped undirected edge list with face adjacency
//! (computed once). A raw RS mesh is too dense to read as vector art, so
//! only feature edges are stroked, Battlezone-style: creases (adjacent faces
//! meet at more than [`CREASE_DEG`]), mesh boundaries, and silhouettes (one
//! adjacent face towards the camera, one away), each only when at least one
//! adjacent face looks at the camera. Vertices live in a unit bounding
//! sphere; RS model Y is up-negative and is flipped on load.
//!
//! [`draw_wireframe`] is allocation-free after construction: projected
//! vertices and per-face facing flags are scratch on [`Wireframe`].

use std::path::Path;

use client::config::{Cache, NpcType};
use client::dash3d::Model;
use client::io::JagFile;
use client::unpack::SnapshotBoot;

use super::phosphor::Beam;

/// Stroke brightness for wireframe edges.
pub const WIRE_BRIGHTNESS: f32 = 0.45;
/// Adjacent faces meeting at more than this many degrees form a crease
/// that is always drawn; flatter edges only draw as silhouette.
pub const CREASE_DEG: f32 = 75.0;
/// Perspective camera distance.
const EYE: f32 = 3.0;
/// Perspective focal: the unit sphere's centre plane spans about ±0.8 NDC.
const FOCAL: f32 = 2.4;
/// Near-plane clamp for the perspective divide.
const NEAR: f32 = 0.25;
/// "No face" in [`Edge::faces`].
const NO_FACE: u32 = u32::MAX;

/// Run a client cache decoder that keeps its panic contract, converting a
/// malformed archive into an error instead of unwinding into the demo.
fn catch_cache_panic<T>(f: impl FnOnce() -> T) -> Result<T, ()> {
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    std::panic::set_hook(previous_hook);
    result.map_err(|_| ())
}

/// Curated NPC names, with fallback type ids used only when the name is
/// missing from the config table.
const CURATED: &[(&str, &[i32])] = &[
    ("Man", &[1]),
    ("Goblin", &[100, 101, 102]),
    ("Cow", &[81]),
    ("Guard", &[9, 32]),
    ("Chicken", &[41]),
    ("Giant rat", &[13, 86]),
    ("Hans", &[0]),
    ("Dwarf", &[118]),
    ("Imp", &[708]),
    ("Skeleton", &[92]),
    ("Black Knight", &[178]),
    ("Green dragon", &[941]),
    ("Red dragon", &[53]),
    ("Blue dragon", &[55]),
    ("Black dragon", &[54]),
    ("King Black Dragon", &[50]),
];

/// One NPC (or synthetic) wireframe with a status-line name.
pub struct NamedWireframe {
    pub name: String,
    pub npc_id: i32,
    pub wire: Wireframe,
    /// Model ids listed on the NPC that were not in the local snapshot.
    pub missing_ids: Vec<i32>,
}

/// Result of resolving the curated NPC list against a config table.
pub struct CatalogLoad {
    pub loaded: Vec<NamedWireframe>,
    pub skipped: Vec<SkippedNpc>,
}

/// An NPC the catalog wanted but could not decode.
pub struct SkippedNpc {
    pub name: String,
    pub reason: String,
}

/// Why one curated NPC could not be loaded. Missing models are skippable;
/// a decoder failure means the snapshot itself is corrupt and must stop the
/// demo rather than being reported as an absent model.
#[derive(Debug)]
enum LoadFailure {
    Missing(String),
    Decode(String),
}

/// Compact triangle-mesh wireframe.
pub struct Wireframe {
    vertices: Vec<[f32; 3]>,
    faces: Vec<[u32; 3]>,
    edges: Vec<Edge>,
    projected: Vec<[f32; 2]>,
    face_front: Vec<u8>,
}

struct Edge {
    a: u32,
    b: u32,
    /// The first two adjacent faces; [`NO_FACE`] marks a boundary.
    faces: [u32; 2],
    /// A crease, boundary or non-manifold edge: drawn whenever visible.
    feature: bool,
}

impl Wireframe {
    pub fn vertex_count(&self) -> usize {
        self.vertices.len()
    }

    pub fn face_count(&self) -> usize {
        self.faces.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    /// Last projected NDC positions; filled by [`draw_wireframe`].
    pub fn projected(&self) -> &[[f32; 2]] {
        &self.projected
    }

    /// Build from one decoded [`Model`]. Degenerate / empty input yields an
    /// empty wireframe (safe to draw).
    pub fn from_model(model: &Model) -> Self {
        Self::from_models(std::slice::from_ref(model))
    }

    /// Concatenate several model parts (an NPC's combined models), then
    /// dedup edges and normalise to a unit bounding sphere.
    pub fn from_models(models: &[Model]) -> Self {
        let mut vertices = Vec::new();
        let mut faces = Vec::new();
        for model in models {
            append_model(model, &mut vertices, &mut faces);
        }
        build_wireframe(vertices, faces)
    }
}

/// Inject `models.bin` from the local snapshot (no OnDemand, no login).
pub fn boot_local_snapshot(cache_dir: &Path, unpack_dir: &Path) -> Result<usize, String> {
    let cache = path_utf8(cache_dir)?;
    let unpack = path_utf8(unpack_dir)?;
    let boot = catch_cache_panic(|| client::unpack::boot_snapshot(cache, unpack, None, None))
        .map_err(|()| "cache snapshot decoder failed on malformed input".to_string())?;
    match boot {
        SnapshotBoot::Ready {
            loaded,
            first,
            published,
        } => {
            if first {
                let action = if published { "prepared" } else { "reusing" };
                eprintln!(
                    "tui-play: {action} cache snapshot ({} models, {} anim records)",
                    loaded.models, loaded.anim_records
                );
            }
            Ok(loaded.models)
        }
        SnapshotBoot::Degraded { reason, first } => {
            if first {
                eprintln!(
                    "tui-play: cache snapshot unavailable: {reason}; NPC models needing OnDemand will be skipped"
                );
            }
            Err(reason)
        }
    }
}

/// Unpack NPC types from the cache `config` jag.
pub fn unpack_npcs(cache_dir: &Path) -> Result<Vec<NpcType>, String> {
    let bytes = std::fs::read(cache_dir.join("config"))
        .map_err(|e| format!("config archive {}: {e}", cache_dir.display()))?;
    // `JagFile::new` and the config decoders keep the client's panic
    // contract for corrupt archives. The demo is a read-only inspection
    // tool, so a bad `--cache` must be an error, not a crash.
    let cache = catch_cache_panic(|| Cache::unpack(&JagFile::new(bytes))).map_err(|()| {
        format!(
            "config archive {}: invalid or unsupported cache data",
            cache_dir.display()
        )
    })?;
    if cache.npcs.is_empty() {
        return Err(format!(
            "npc config table is empty at {}",
            cache_dir.display()
        ));
    }
    Ok(cache.npcs)
}

/// Resolve the curated NPC list against a config table. A missing model is
/// skipped; a decoder failure is fatal because the snapshot is corrupt.
pub fn load_curated(npcs: &[NpcType]) -> Result<CatalogLoad, String> {
    let mut loaded = Vec::new();
    let mut skipped = Vec::new();

    for &(name, ids) in CURATED {
        match resolve_and_load(npcs, name, ids) {
            Ok(item) => loaded.push(item),
            Err(LoadFailure::Missing(reason)) => skipped.push(SkippedNpc {
                name: name.to_string(),
                reason,
            }),
            Err(LoadFailure::Decode(reason)) => return Err(reason),
        }
    }

    Ok(CatalogLoad { loaded, skipped })
}

impl CatalogLoad {
    pub fn eprint(&self) {
        for item in &self.loaded {
            if item.missing_ids.is_empty() {
                eprintln!(
                    "tui-play: vector-model {} id={} faces={} edges={} verts={}",
                    item.name,
                    item.npc_id,
                    item.wire.face_count(),
                    item.wire.edge_count(),
                    item.wire.vertex_count()
                );
            } else {
                eprintln!(
                    "tui-play: vector-model {} id={} faces={} edges={} verts={} (partial; missing {:?})",
                    item.name,
                    item.npc_id,
                    item.wire.face_count(),
                    item.wire.edge_count(),
                    item.wire.vertex_count(),
                    item.missing_ids
                );
            }
        }
        for skip in &self.skipped {
            eprintln!("tui-play: vector-model skip {}: {}", skip.name, skip.reason);
        }
    }
}

/// Project `model` and stroke visible edges through `beam`. Scratch lives on
/// `model`; this does not allocate when the wireframe was built by
/// [`Wireframe::from_model`].
pub fn draw_wireframe(model: &mut Wireframe, yaw: f32, pitch: f32, beam: &mut impl Beam) {
    let n = model.vertices.len();
    if model.projected.len() != n {
        model.projected.resize(n, [0.0; 2]);
    }
    let nf = model.faces.len();
    if model.face_front.len() != nf {
        model.face_front.resize(nf, 0);
    }
    if n == 0 {
        return;
    }
    project_vertices(model, yaw, pitch);
    mark_front_faces(model);
    stroke_edges(model, beam);
}

/// Rotate every vertex by `yaw` then `pitch` and project it into
/// `model.projected`.
fn project_vertices(model: &mut Wireframe, yaw: f32, pitch: f32) {
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    for (src, dst) in model.vertices.iter().zip(model.projected.iter_mut()) {
        let x0 = src[0];
        let y0 = src[1];
        let z0 = src[2];
        let x1 = x0 * cy - z0 * sy;
        let z1 = x0 * sy + z0 * cy;
        let y2 = y0 * cp - z1 * sp;
        let z2 = y0 * sp + z1 * cp;
        let pz = (z2 + EYE).max(NEAR);
        let s = FOCAL / pz;
        *dst = [x1 * s, y2 * s];
    }
}

/// Mark each face front-facing when its projected winding is counter-
/// clockwise.
fn mark_front_faces(model: &mut Wireframe) {
    for (face, flag) in model.faces.iter().zip(model.face_front.iter_mut()) {
        let a = model.projected[face[0] as usize];
        let b = model.projected[face[1] as usize];
        let c = model.projected[face[2] as usize];
        let cross = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        *flag = u8::from(cross > 0.0);
    }
}

/// Stroke the edges whose faces are visible or that sit on the
/// silhouette.
fn stroke_edges(model: &Wireframe, beam: &mut impl Beam) {
    for edge in &model.edges {
        let front =
            |f: u32| f != NO_FACE && model.face_front.get(f as usize).copied().unwrap_or(0) != 0;
        let (f0, f1) = (front(edge.faces[0]), front(edge.faces[1]));
        let silhouette = edge.faces[1] != NO_FACE && f0 != f1;
        if !(f0 || f1) || !(edge.feature || silhouette) {
            continue;
        }
        let Some(&pa) = model.projected.get(edge.a as usize) else {
            continue;
        };
        let Some(&pb) = model.projected.get(edge.b as usize) else {
            continue;
        };
        beam.segment(pa[0], pa[1], pb[0], pb[1], WIRE_BRIGHTNESS);
    }
}

fn path_utf8(path: &Path) -> Result<&str, String> {
    path.to_str()
        .ok_or_else(|| format!("path is not UTF-8: {}", path.display()))
}

fn resolve_and_load(
    npcs: &[NpcType],
    name: &str,
    ids: &[i32],
) -> Result<NamedWireframe, LoadFailure> {
    let mut last = format!("{name}: not in npc table");
    for npc in npcs.iter().filter(|n| n.name.eq_ignore_ascii_case(name)) {
        match wireframe_from_npc(npc) {
            Ok(item) => return Ok(item),
            Err(LoadFailure::Missing(reason)) => last = reason,
            Err(LoadFailure::Decode(reason)) => return Err(LoadFailure::Decode(reason)),
        }
    }
    for &id in ids {
        if let Some(npc) = npcs.iter().find(|n| n.id == id) {
            match wireframe_from_npc(npc) {
                Ok(mut item) => {
                    if item.name.is_empty() {
                        item.name = name.to_string();
                    }
                    return Ok(item);
                }
                Err(LoadFailure::Missing(reason)) => last = reason,
                Err(LoadFailure::Decode(reason)) => return Err(LoadFailure::Decode(reason)),
            }
        }
    }
    Err(LoadFailure::Missing(last))
}

fn wireframe_from_npc(npc: &NpcType) -> Result<NamedWireframe, LoadFailure> {
    wireframe_from_npc_with(npc, Model::load)
}

fn wireframe_from_npc_with(
    npc: &NpcType,
    mut load: impl FnMut(i32) -> Option<Model>,
) -> Result<NamedWireframe, LoadFailure> {
    let ids = npc
        .model
        .as_ref()
        .filter(|m| !m.is_empty())
        .ok_or_else(|| {
            LoadFailure::Missing(format!("{} (id={}): no model ids", npc.name, npc.id))
        })?;
    let mut parts = Vec::with_capacity(ids.len());
    let mut missing = Vec::new();
    for &id in ids {
        match catch_cache_panic(|| load(id)) {
            Ok(Some(model)) => parts.push(model),
            Ok(None) => missing.push(id),
            Err(()) => {
                return Err(LoadFailure::Decode(format!(
                    "{} (id={}): model {id} failed to decode",
                    npc.name, npc.id
                )));
            }
        }
    }
    if parts.is_empty() {
        return Err(LoadFailure::Missing(format!(
            "{} (id={}): models {ids:?} not in local snapshot (OnDemand required)",
            npc.name, npc.id
        )));
    }
    let wire = Wireframe::from_models(&parts);
    if wire.vertex_count() == 0 {
        return Err(LoadFailure::Decode(format!(
            "{} (id={}): decoded empty geometry",
            npc.name, npc.id
        )));
    }
    Ok(NamedWireframe {
        name: npc.name.clone(),
        npc_id: npc.id,
        wire,
        missing_ids: missing,
    })
}

fn append_model(model: &Model, vertices: &mut Vec<[f32; 3]>, faces: &mut Vec<[u32; 3]>) {
    let n = model.num_points.max(0) as usize;
    let nf = model.num_faces.max(0) as usize;
    let (Some(px), Some(py), Some(pz)) = (
        model.point_x.as_deref(),
        model.point_y.as_deref(),
        model.point_z.as_deref(),
    ) else {
        return;
    };
    if px.len() < n || py.len() < n || pz.len() < n {
        return;
    }
    let base = vertices.len() as u32;
    vertices.reserve(n);
    for i in 0..n {
        // Model Y is up-negative; NDC Y is up-positive.
        vertices.push([px[i] as f32, -(py[i] as f32), pz[i] as f32]);
    }

    let (Some(fa), Some(fb), Some(fc)) = (
        model.face_vertex_a.as_deref(),
        model.face_vertex_b.as_deref(),
        model.face_vertex_c.as_deref(),
    ) else {
        return;
    };
    if fa.len() < nf || fb.len() < nf || fc.len() < nf {
        return;
    }
    let n_u32 = n as u32;
    faces.reserve(nf);
    for i in 0..nf {
        let a = fa[i];
        let b = fb[i];
        let c = fc[i];
        if a < 0 || b < 0 || c < 0 {
            continue;
        }
        let a = a as u32;
        let b = b as u32;
        let c = c as u32;
        if a >= n_u32 || b >= n_u32 || c >= n_u32 || a == b || b == c || c == a {
            continue;
        }
        faces.push([base + a, base + b, base + c]);
    }
}

fn build_wireframe(mut vertices: Vec<[f32; 3]>, faces: Vec<[u32; 3]>) -> Wireframe {
    normalise_unit_sphere(&mut vertices);
    let normals: Vec<[f32; 3]> = faces.iter().map(|f| face_normal(&vertices, f)).collect();
    let crease_cos = CREASE_DEG.to_radians().cos();

    let mut raw: Vec<(u64, u32)> = Vec::with_capacity(faces.len().saturating_mul(3));
    for (fi, face) in faces.iter().enumerate() {
        let fi = fi as u32;
        raw.push((edge_key(face[0], face[1]), fi));
        raw.push((edge_key(face[1], face[2]), fi));
        raw.push((edge_key(face[2], face[0]), fi));
    }
    raw.sort_unstable();
    raw.dedup();

    let mut edges = Vec::new();
    for run in raw.chunk_by(|x, y| x.0 == y.0) {
        let (key, f0) = run[0];
        let (f1, feature) = match run {
            [_, (_, f1)] => {
                let (n0, n1) = (normals[f0 as usize], normals[*f1 as usize]);
                // RS meshes mix CW and CCW winding, so a normal's sign is
                // noise: compare the fold angle, not the orientation.
                let cos = n0[0] * n1[0] + n0[1] * n1[1] + n0[2] * n1[2];
                (*f1, cos.abs() < crease_cos)
            }
            [_, (_, f1), ..] => (*f1, true),
            _ => (NO_FACE, true),
        };
        edges.push(Edge {
            a: (key >> 32) as u32,
            b: key as u32,
            faces: [f0, f1],
            feature,
        });
    }

    let n = vertices.len();
    let nf = faces.len();
    Wireframe {
        vertices,
        faces,
        edges,
        projected: vec![[0.0; 2]; n],
        face_front: vec![0; nf],
    }
}

/// Unit normal of a triangle, zero for a degenerate one (which then reads
/// as a crease against any neighbour).
fn face_normal(vertices: &[[f32; 3]], f: &[u32; 3]) -> [f32; 3] {
    let [a, b, c] = f.map(|i| vertices[i as usize]);
    let (u, v) = (
        [b[0] - a[0], b[1] - a[1], b[2] - a[2]],
        [c[0] - a[0], c[1] - a[1], c[2] - a[2]],
    );
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len > f32::EPSILON {
        [n[0] / len, n[1] / len, n[2] / len]
    } else {
        [0.0; 3]
    }
}

fn edge_key(a: u32, b: u32) -> u64 {
    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
    ((lo as u64) << 32) | hi as u64
}

fn normalise_unit_sphere(vertices: &mut [[f32; 3]]) {
    if vertices.is_empty() {
        return;
    }
    let mut min = [f32::MAX; 3];
    let mut max = [f32::MIN; 3];
    for v in vertices.iter() {
        for i in 0..3 {
            min[i] = min[i].min(v[i]);
            max[i] = max[i].max(v[i]);
        }
    }
    let cx = (min[0] + max[0]) * 0.5;
    let cy = (min[1] + max[1]) * 0.5;
    let cz = (min[2] + max[2]) * 0.5;
    let mut r2 = 0.0_f32;
    for v in vertices.iter_mut() {
        v[0] -= cx;
        v[1] -= cy;
        v[2] -= cz;
        r2 = r2.max(v[0] * v[0] + v[1] * v[1] + v[2] * v[2]);
    }
    if r2 > 0.0 {
        let s = 1.0 / r2.sqrt();
        for v in vertices.iter_mut() {
            v[0] *= s;
            v[1] *= s;
            v[2] *= s;
        }
    }
}
