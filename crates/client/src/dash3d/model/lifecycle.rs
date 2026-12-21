use super::*;
use std::path::PathBuf;
use std::sync::LazyLock;

static LAZY_MODELS: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(|| Mutex::new(None));

struct UnpackTrailer {
    num_points: i32,
    num_faces: i32,
    num_t: i32,
    has_render_type: i32,
    priority: i32,
    has_alpha: i32,
    has_face_labels: i32,
    has_vertex_labels: i32,
    data_length_x: i32,
    data_length_y: i32,
    data_length_face_index: i32,
}

impl UnpackTrailer {
    fn read(src: &[u8]) -> Self {
        let mut trailer = Packet::new(src.to_vec());
        trailer.pos = src.len() - 18;
        Self {
            num_points: trailer.g2(),
            num_faces: trailer.g2(),
            num_t: trailer.g1(),
            has_render_type: trailer.g1(),
            priority: trailer.g1(),
            has_alpha: trailer.g1(),
            has_face_labels: trailer.g1(),
            has_vertex_labels: trailer.g1(),
            data_length_x: trailer.g2(),
            data_length_y: trailer.g2(),
            data_length_face_index: {
                trailer.g2();
                trailer.g2()
            },
        }
    }
}

impl Model {
    /// Register the snapshot archive used to hydrate metadata on a miss.
    pub(crate) fn register_lazy_snapshot(path: PathBuf) {
        *LAZY_MODELS
            .lock()
            .expect("lazy model snapshot lock poisoned") = Some(path);
    }

    fn ensure_lazy_snapshot_loaded() {
        let mut guard = LAZY_MODELS
            .lock()
            .expect("lazy model snapshot lock poisoned");
        let Some(path) = guard.as_ref() else {
            return;
        };
        let _ = crate::unpack::load_records(path, |id, raw| {
            Model::unpack(id as i32, Some(raw));
        });
        *guard = None;
    }

    pub fn init(total: i32, provider: Box<dyn ModelProvider + Send>) {
        let mut s = lock_store();
        if s.meta.len() < total as usize {
            s.meta.resize_with(total as usize, || None);
        }
        s.provider = Some(provider);
    }

    /// Drop packed metadata, the OnDemand provider, and decoded geometry.
    /// Integration tests that assert "missing id → None" must call this
    /// after a sibling in the same binary has snapshot-injected
    /// `models.bin` into the process-wide stores. Not `cfg(test)`: those
    /// tests are a separate crate and see the lib's public API only.
    pub fn reset_for_tests() {
        *LAZY_MODELS
            .lock()
            .expect("lazy model snapshot lock poisoned") = None;
        {
            let mut s = lock_store();
            s.meta.clear();
            s.provider = None;
            s.loaded = 0;
        }
        GeometryStore::instance()
            .lock()
            .expect("geometry store lock poisoned")
            .clear();
        crate::render::store::reset_render_model_index();
    }

    fn empty_metadata() -> ModelMeta {
        ModelMeta {
            src: None,
            num_points: 0,
            num_faces: 0,
            num_t: 0,
            vertex_order_offset: 0,
            vertex_x_offset: 0,
            vertex_y_offset: 0,
            vertex_z_offset: 0,
            vertex_label_offset: -1,
            face_index_offset: 0,
            face_index_order_offset: 0,
            face_colour_offset: 0,
            face_render_type_offset: -1,
            face_priority_offset: 0,
            face_alpha_offset: -1,
            face_label_offset: -1,
            face_texture_axis_offset: 0,
        }
    }

    fn optional_section_offset(pos: i32, present: bool, length: i32, cursor: &mut i32) -> i32 {
        if present {
            *cursor += length;
            pos
        } else {
            -1
        }
    }

    fn parse_section_offsets(trailer: &UnpackTrailer) -> [i32; 12] {
        let mut pos = 0;
        let vertex_order_offset = pos;
        pos += trailer.num_points;
        let face_index_order_offset = pos;
        pos += trailer.num_faces;
        let face_priority_offset = if trailer.priority == 255 {
            let offset = pos;
            pos += trailer.num_faces;
            offset
        } else {
            -trailer.priority - 1
        };
        let face_label_offset = Self::optional_section_offset(
            pos,
            trailer.has_face_labels == 1,
            trailer.num_faces,
            &mut pos,
        );
        let face_render_type_offset = Self::optional_section_offset(
            pos,
            trailer.has_render_type == 1,
            trailer.num_faces,
            &mut pos,
        );
        let vertex_label_offset = Self::optional_section_offset(
            pos,
            trailer.has_vertex_labels == 1,
            trailer.num_points,
            &mut pos,
        );
        let face_alpha_offset =
            Self::optional_section_offset(pos, trailer.has_alpha == 1, trailer.num_faces, &mut pos);
        let face_index_offset = pos;
        pos += trailer.data_length_face_index;
        let face_colour_offset = pos;
        pos += trailer.num_faces * 2;
        let face_texture_axis_offset = pos;
        pos += trailer.num_t * 6;
        let vertex_x_offset = pos;
        pos += trailer.data_length_x;
        let vertex_y_offset = pos;
        [
            vertex_order_offset,
            face_index_order_offset,
            face_priority_offset,
            face_label_offset,
            face_render_type_offset,
            vertex_label_offset,
            face_alpha_offset,
            face_index_offset,
            face_colour_offset,
            face_texture_axis_offset,
            vertex_x_offset,
            vertex_y_offset,
        ]
    }

    fn parse_metadata(src: &[u8]) -> ModelMeta {
        let trailer = UnpackTrailer::read(src);
        let offsets = Self::parse_section_offsets(&trailer);
        ModelMeta {
            src: Some(src.to_vec()),
            num_points: trailer.num_points,
            num_faces: trailer.num_faces,
            num_t: trailer.num_t,
            vertex_order_offset: offsets[0],
            vertex_x_offset: offsets[10],
            vertex_y_offset: offsets[11],
            vertex_z_offset: offsets[11] + trailer.data_length_y,
            vertex_label_offset: offsets[5],
            face_index_offset: offsets[7],
            face_index_order_offset: offsets[1],
            face_colour_offset: offsets[8],
            face_render_type_offset: offsets[4],
            face_priority_offset: offsets[2],
            face_alpha_offset: offsets[6],
            face_label_offset: offsets[3],
            face_texture_axis_offset: offsets[9],
        }
    }

    /// `Model.unpack(id, src)` from client-ts; parses the 18-byte trailer and
    /// stores the section offsets so `load` can decode lazily.
    pub fn unpack(id: i32, src: Option<&[u8]>) {
        let mut s = lock_store();
        if id as usize >= s.meta.len() {
            s.meta.resize_with(id as usize + 1, || None);
        }
        if s.meta[id as usize]
            .as_ref()
            .is_some_and(|m| m.src.is_some())
        {
            return;
        }
        let meta = match src {
            Some(src) => Self::parse_metadata(src),
            None => Self::empty_metadata(),
        };
        s.meta[id as usize] = Some(meta);
    }

    /// `Model.unload(id)` from client-ts. The decoded geometry is dropped
    /// from the shared store too, so the next `load` re-requests from the
    /// provider instead of serving a stale decode (Task 5).
    pub fn unload(id: i32) {
        {
            let mut s = lock_store();
            if (id as usize) < s.meta.len() {
                s.meta[id as usize] = None;
            }
        }
        let mut geometry = GeometryStore::instance()
            .lock()
            .expect("geometry store lock poisoned");
        geometry.remove_model(id);
    }

    /// `Model.load(id)` from client-ts; decodes the model once its metadata
    /// is available, otherwise asks the provider for it and returns null.
    /// The decoded geometry is shared through the canonical `ModelStore`
    /// (Task 5): the first call decodes and publishes the `Arc`; later
    /// calls clone the immutable geometry out of the store, so the unpack
    /// runs once per model id while every caller's per-request transforms
    /// still apply to its own copy.
    pub fn load(id: i32) -> Option<Model> {
        Self::load_shared(id).map(|shared| shared.as_ref().as_ref().clone())
    }

    /// The shared form of `load`: the store's model container for `id`,
    /// decoding from the packed source on the first request only. Two
    /// renderers that resolve the same model id get the same `Arc` (the
    /// store's load-count stays 1).
    pub fn load_shared(id: i32) -> Option<Arc<RenderModel>> {
        let mut store = GeometryStore::instance()
            .lock()
            .expect("geometry store lock poisoned");
        if let Some(shared) = store.find_model(id) {
            return Some(shared);
        }
        let model = Self::load_raw(id)?;
        Some(store.publish_model(id, model.into()))
    }

    /// The raw decode from the unpacked metadata (the pre-task-5 `load`
    /// body). The metadata stays in its slot while it decodes, under the
    /// store lock as `load_raw_with_charge` does: another thread's
    /// `request_download` must never see a decoding model as missing (a
    /// concurrent scene build would then skip that loc). `pub(super)` so the
    /// shared store can decode on a miss without routing back through `load`.
    pub(crate) fn load_raw(id: i32) -> Option<Model> {
        let missing = {
            let s = lock_store();
            s.meta.get(id as usize).and_then(Option::as_ref).is_none()
        };
        if missing {
            Self::ensure_lazy_snapshot_loaded();
        }
        let mut s = lock_store();
        let meta = s.meta.get(id as usize)?.as_ref()?;
        meta.src.as_ref()?;
        let model = Self::decode(meta);
        s.loaded += 1;
        Some(model)
    }

    /// `Model.requestDownload(id)` from client-ts.
    pub fn request_download(id: i32) -> bool {
        let missing = {
            let s = lock_store();
            s.meta.get(id as usize).and_then(Option::as_ref).is_none()
        };
        if missing {
            Self::ensure_lazy_snapshot_loaded();
        }
        let mut s = lock_store();
        if s.meta.get(id as usize).and_then(|m| m.as_ref()).is_none() {
            if let Some(provider) = s.provider.as_mut() {
                provider.request_model(id);
            }
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dash3d::store::tests::CACHE_LOCK;

    #[test]
    fn reset_for_tests_clears_lazy_model_snapshot() {
        let _guard = CACHE_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        Model::reset_for_tests();
        Model::register_lazy_snapshot(PathBuf::from("models.bin"));
        assert!(LAZY_MODELS.lock().unwrap().is_some());

        Model::reset_for_tests();
        assert!(LAZY_MODELS.lock().unwrap().is_none());
        assert!(Model::load(41999).is_none());
        assert!(!Model::request_download(41999));
    }
}
