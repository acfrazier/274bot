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

use client_adapter::config::{Cache, NpcType};
use client_adapter::dash3d::Model;
use client_adapter::io::JagFile;
use client_adapter::unpack::SnapshotBoot;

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
#[derive(Clone)]
pub struct Wireframe {
    vertices: Vec<[f32; 3]>,
    faces: Vec<[u32; 3]>,
    edges: Vec<Edge>,
    /// The model's bounding-sphere radius before it was normalised, in the
    /// model's own units (scene units for a cache model).
    radius: f32,
    /// Where the model's lowest and highest points sit in the normalised
    /// vertex `y`.
    foot: f32,
    top: f32,
    scratch: Scratch,
}

/// The per-view working buffers of a wireframe: projected vertices and
/// per-face facing flags. They belong to whoever draws, so a wireframe
/// shared between draws (the cache's) stays immutable.
#[derive(Clone, Default)]
pub struct Scratch {
    pub(crate) projected: Vec<[f32; 2]>,
    pub(crate) front: Vec<u8>,
}

#[derive(Clone)]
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
        &self.scratch.projected
    }

    /// The vertices in the unit sphere, `y` up.
    pub fn vertices(&self) -> &[[f32; 3]] {
        &self.vertices
    }

    /// The bounding-sphere radius the vertices were divided by.
    pub fn radius(&self) -> f32 {
        self.radius
    }

    /// The normalised `y` of the model's lowest vertex.
    pub fn foot(&self) -> f32 {
        self.foot
    }

    /// The model's height in its own units.
    pub fn height(&self) -> f32 {
        (self.top - self.foot) * self.radius
    }

    /// Bytes this wireframe holds on the heap, for a cache's byte cap.
    pub fn heap_bytes(&self) -> usize {
        use std::mem::size_of;
        self.vertices.capacity() * size_of::<[f32; 3]>()
            + self.faces.capacity() * size_of::<[u32; 3]>()
            + self.edges.capacity() * size_of::<Edge>()
            + self.scratch.projected.capacity() * size_of::<[f32; 2]>()
            + self.scratch.front.capacity()
    }

    /// Build from a triangle list in the unit-free model space (`y` up):
    /// edges are deduped, vertices normalised. Empty or degenerate input
    /// yields an empty wireframe.
    pub fn from_triangles(vertices: Vec<[f32; 3]>, faces: Vec<[u32; 3]>) -> Self {
        build_wireframe(vertices, faces)
    }

    /// Mark each face front-facing (`1`) or not (`0`) from `projected`; a
    /// vertex that could not be projected is NaN and marks its faces `0`.
    pub fn mark_front(&self, projected: &[[f32; 2]], front: &mut Vec<u8>) {
        front.resize(self.faces.len(), 0);
        for (face, flag) in self.faces.iter().zip(front.iter_mut()) {
            let a = projected[face[0] as usize];
            let b = projected[face[1] as usize];
            let c = projected[face[2] as usize];
            let cross = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            *flag = u8::from(cross > 0.0);
        }
    }

    /// The feature edges `front` shows: each is a crease, boundary or
    /// silhouette with a front-facing face beside it, as vertex indices.
    pub fn visible_edges<'a>(&'a self, front: &'a [u8]) -> impl Iterator<Item = (u32, u32)> + 'a {
        self.edges.iter().filter_map(move |edge| {
            let (f0, f1) = (towards(front, edge.faces[0]), towards(front, edge.faces[1]));
            let silhouette = edge.faces[1] != NO_FACE && f0 != f1;
            ((f0 || f1) && (edge.feature || silhouette)).then_some((edge.a, edge.b))
        })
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
    let boot =
        catch_cache_panic(|| client_adapter::unpack::boot_snapshot(cache, unpack, None, None))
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
    let mut scratch = std::mem::take(&mut model.scratch);
    draw_wireframe_in(model, &mut scratch, yaw, pitch, beam);
    model.scratch = scratch;
}

/// [`draw_wireframe`] with the working buffers owned by the caller, so a
/// wireframe shared by reference count can be drawn from several places.
pub fn draw_wireframe_in(
    model: &Wireframe,
    scratch: &mut Scratch,
    yaw: f32,
    pitch: f32,
    beam: &mut impl Beam,
) {
    if model.vertices.is_empty() {
        return;
    }
    project_vertices(model, scratch, yaw, pitch);
    model.mark_front(&scratch.projected, &mut scratch.front);
    for (a, b) in model.visible_edges(&scratch.front) {
        let (pa, pb) = (scratch.projected[a as usize], scratch.projected[b as usize]);
        beam.segment(pa[0], pa[1], pb[0], pb[1], WIRE_BRIGHTNESS);
    }
}

/// Rotate every vertex by `yaw` then `pitch` and project it into
/// `scratch.projected`.
fn project_vertices(model: &Wireframe, scratch: &mut Scratch, yaw: f32, pitch: f32) {
    scratch.projected.resize(model.vertices.len(), [0.0; 2]);
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    for (src, dst) in model.vertices.iter().zip(scratch.projected.iter_mut()) {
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

/// Whether `face` exists and `front` marks it front-facing.
fn towards(front: &[u8], face: u32) -> bool {
    face != NO_FACE && front.get(face as usize).copied().unwrap_or(0) != 0
}

/// `Model::load`, with a panicking decoder contained as an unavailable model.
fn load_contained(id: i32) -> Option<Model> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Model::load(id)))
        .ok()
        .flatten()
}

/// The wireframe of the cache models `ids`, parts concatenated; `None` while
/// no part is available (a model the client has not fetched yet) or when
/// decoding one fails. A panicking decoder is contained here without
/// touching the process's panic hook, which a live TUI shares with its
/// worker threads.
pub fn wireframe_of_models(ids: &[i32]) -> Option<Wireframe> {
    let parts: Vec<Model> = ids.iter().filter_map(|&id| load_contained(id)).collect();
    let wire = Wireframe::from_models(&parts);
    (wire.vertex_count() > 0 && wire.face_count() > 0).then_some(wire)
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

/// The deduped edge list of `faces`: each edge with its first two adjacent
/// faces, and whether it is a crease, boundary or non-manifold edge.
fn build_edges(vertices: &[[f32; 3]], faces: &[[u32; 3]]) -> Vec<Edge> {
    let normals: Vec<[f32; 3]> = faces.iter().map(|f| face_normal(vertices, f)).collect();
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
    edges
}

fn build_wireframe(mut vertices: Vec<[f32; 3]>, faces: Vec<[u32; 3]>) -> Wireframe {
    let radius = normalise_unit_sphere(&mut vertices);
    let edges = build_edges(&vertices, &faces);
    let (foot, top) = vertices
        .iter()
        .fold((f32::MAX, f32::MIN), |(low, high), v| {
            (low.min(v[1]), high.max(v[1]))
        });
    let (foot, top) = if foot > top { (0.0, 0.0) } else { (foot, top) };
    Wireframe {
        vertices,
        faces,
        edges,
        radius,
        foot,
        top,
        scratch: Scratch::default(),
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

/// Centre `vertices` and scale them into the unit sphere; the radius they
/// were divided by (1 for an empty or single-point model).
fn normalise_unit_sphere(vertices: &mut [[f32; 3]]) -> f32 {
    if vertices.is_empty() {
        return 1.0;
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
        let radius = r2.sqrt();
        let s = 1.0 / radius;
        for v in vertices.iter_mut() {
            v[0] *= s;
            v[1] *= s;
            v[2] *= s;
        }
        return radius;
    }
    1.0
}
