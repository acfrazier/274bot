use super::*;

#[derive(Default)]
struct CombineFlags {
    render_type: bool,
    priority: bool,
    alpha: bool,
    labels: bool,
    colour: bool,
}

#[derive(Default)]
struct CombineCounts {
    points: usize,
    faces: usize,
    textures: usize,
}

impl CombineCounts {
    fn add(&mut self, model: &Model) -> Option<()> {
        self.points = self
            .points
            .checked_add(usize::try_from(model.num_points).ok()?)?;
        self.faces = self
            .faces
            .checked_add(usize::try_from(model.num_faces).ok()?)?;
        self.textures = self
            .textures
            .checked_add(usize::try_from(model.num_t).ok()?)?;
        Some(())
    }

    fn fits_i32(&self) -> bool {
        self.points <= i32::MAX as usize
            && self.faces <= i32::MAX as usize
            && self.textures <= i32::MAX as usize
    }
}

#[derive(Default)]
struct PriorityMerge {
    value: i32,
    copy: bool,
}

impl PriorityMerge {
    fn new() -> Self {
        Self {
            value: -1,
            copy: false,
        }
    }

    fn add(&mut self, model: &Model) {
        if model.face_priority.is_none() {
            if self.value == -1 {
                self.value = model.priority;
            }
            self.copy |= self.value != model.priority;
        } else {
            self.copy = true;
        }
    }
}

struct AnimationBuffers {
    vertices_a: Vec<i32>,
    vertices_b: Vec<i32>,
    vertices_c: Vec<i32>,
    texture_p: Vec<i32>,
    texture_m: Vec<i32>,
    texture_n: Vec<i32>,
    render_type: Option<Vec<i32>>,
    priority: Option<Vec<i32>>,
    alpha: Option<Vec<i32>>,
    labels: Option<Vec<i32>>,
    colour: Vec<i32>,
}

impl AnimationBuffers {
    fn allocate_vertex_arrays(combined: &mut Model) {
        let points = combined.num_points as usize;
        combined.point_x = Some(vec![0; points]);
        combined.point_y = Some(vec![0; points]);
        combined.point_z = Some(vec![0; points]);
        combined.vertex_label = Some(vec![0; points]);
    }

    fn merge_models<T: AsRef<Model>>(
        models: &[Option<T>],
        count: usize,
        combined: &mut Model,
        buffers: &mut Self,
    ) {
        for model in models.iter().take(count).flatten() {
            let model = model.as_ref();
            for face in 0..model.num_faces as usize {
                let index = combined.num_faces as usize;
                Model::merge_animation_face(combined, model, face, index, buffers);
            }
            for texture in 0..model.num_t as usize {
                Model::merge_animation_texture(combined, model, texture, buffers);
            }
        }
    }

    fn attach(self, combined: &mut Model) {
        combined.face_vertex_a = Some(self.vertices_a);
        combined.face_vertex_b = Some(self.vertices_b);
        combined.face_vertex_c = Some(self.vertices_c);
        combined.face_texture_p = Some(self.texture_p);
        combined.face_texture_m = Some(self.texture_m);
        combined.face_texture_n = Some(self.texture_n);
        combined.face_render_type = self.render_type;
        combined.face_priority = self.priority;
        combined.face_alpha = self.alpha;
        combined.face_label = self.labels;
        combined.face_colour = Some(self.colour);
    }

    fn new(faces: usize, textures: usize, flags: &CombineFlags) -> Self {
        Self {
            vertices_a: vec![0; faces],
            vertices_b: vec![0; faces],
            vertices_c: vec![0; faces],
            texture_p: vec![0; textures],
            texture_m: vec![0; textures],
            texture_n: vec![0; textures],
            render_type: flags.render_type.then(|| vec![0; faces]),
            priority: flags.priority.then(|| vec![0; faces]),
            alpha: flags.alpha.then(|| vec![0; faces]),
            labels: flags.labels.then(|| vec![0; faces]),
            colour: vec![0; faces],
        }
    }
}

struct LitBuffers {
    point_x: Vec<i32>,
    point_y: Vec<i32>,
    point_z: Vec<i32>,
    vertices_a: Vec<i32>,
    vertices_b: Vec<i32>,
    vertices_c: Vec<i32>,
    colour_a: Vec<i32>,
    colour_b: Vec<i32>,
    colour_c: Vec<i32>,
    texture_p: Vec<i32>,
    texture_m: Vec<i32>,
    texture_n: Vec<i32>,
    render_type: Option<Vec<i32>>,
    priority: Option<Vec<i32>>,
    alpha: Option<Vec<i32>>,
    colour: Option<Vec<i32>>,
}

impl LitBuffers {
    fn merge_models<T: AsRef<Model>>(
        models: &[T],
        count: usize,
        combined: &mut Model,
        buffers: &mut Self,
    ) {
        for model in models.iter().take(count) {
            let model = model.as_ref();
            let vertex_count = combined.num_points;
            for vertex in 0..model.num_points as usize {
                Model::merge_lit_vertex(combined, model, vertex, buffers);
            }
            for face in 0..model.num_faces as usize {
                let index = combined.num_faces as usize;
                Model::merge_lit_face(combined, model, face, index, vertex_count, buffers);
            }
            for texture in 0..model.num_t as usize {
                Model::merge_lit_texture(combined, model, texture, vertex_count, buffers);
            }
        }
    }

    fn attach(self, combined: &mut Model) {
        combined.point_x = Some(self.point_x);
        combined.point_y = Some(self.point_y);
        combined.point_z = Some(self.point_z);
        combined.face_vertex_a = Some(self.vertices_a);
        combined.face_vertex_b = Some(self.vertices_b);
        combined.face_vertex_c = Some(self.vertices_c);
        combined.face_colour_a = Some(self.colour_a);
        combined.face_colour_b = Some(self.colour_b);
        combined.face_colour_c = Some(self.colour_c);
        combined.face_texture_p = Some(self.texture_p);
        combined.face_texture_m = Some(self.texture_m);
        combined.face_texture_n = Some(self.texture_n);
        combined.face_render_type = self.render_type;
        combined.face_priority = self.priority;
        combined.face_alpha = self.alpha;
        combined.face_colour = self.colour;
    }

    fn new(points: usize, faces: usize, textures: usize, flags: &CombineFlags) -> Self {
        Self {
            point_x: vec![0; points],
            point_y: vec![0; points],
            point_z: vec![0; points],
            vertices_a: vec![0; faces],
            vertices_b: vec![0; faces],
            vertices_c: vec![0; faces],
            colour_a: vec![0; faces],
            colour_b: vec![0; faces],
            colour_c: vec![0; faces],
            texture_p: vec![0; textures],
            texture_m: vec![0; textures],
            texture_n: vec![0; textures],
            render_type: flags.render_type.then(|| vec![0; faces]),
            priority: flags.priority.then(|| vec![0; faces]),
            alpha: flags.alpha.then(|| vec![0; faces]),
            colour: flags.colour.then(|| vec![0; faces]),
        }
    }
}

impl Model {
    fn add_optional_face_bytes(bytes: &mut usize, faces: usize, flags: &[bool]) -> Option<()> {
        for include in flags {
            if *include {
                Self::byte_total_add(bytes, faces, std::mem::size_of::<i32>())?;
            }
        }
        Some(())
    }

    fn checked_combine_for_anim_bytes<T: AsRef<Model>>(
        models: &[Option<T>],
        count: usize,
    ) -> Option<(usize, i32, i32, i32)> {
        let mut counts = CombineCounts::default();
        let mut flags = CombineFlags::default();
        let mut priority = PriorityMerge::new();
        for model in models.iter().take(count).flatten() {
            let model = model.as_ref();
            counts.add(model)?;
            flags.render_type |= model.face_render_type.is_some();
            priority.add(model);
            flags.alpha |= model.face_alpha.is_some();
            flags.labels |= model.face_label.is_some();
        }
        if !counts.fits_i32() {
            return None;
        }
        let mut bytes = std::mem::size_of::<Self>();
        Self::byte_total_add(&mut bytes, counts.points, 4 * std::mem::size_of::<i32>())?;
        Self::byte_total_add(&mut bytes, counts.faces, 4 * std::mem::size_of::<i32>())?;
        Self::byte_total_add(&mut bytes, counts.textures, 3 * std::mem::size_of::<i32>())?;
        Self::add_optional_face_bytes(
            &mut bytes,
            counts.faces,
            &[flags.render_type, priority.copy, flags.alpha, flags.labels],
        )?;
        Some((
            bytes,
            counts.points as i32,
            counts.faces as i32,
            counts.textures as i32,
        ))
    }

    /// Merge animation parts only after checking the full output geometry.
    pub fn try_combine_for_anim<T: AsRef<Model>>(
        models: &[Option<T>],
        count: usize,
        budget: &ByteBudget,
    ) -> Result<RenderModel, RenderLimit> {
        let (bytes, _, _, _) = Self::checked_combine_for_anim_bytes(models, count)
            .ok_or_else(|| Self::render_error_for_overflow(budget))?;
        let charge = Self::reserve_render_model(budget, bytes)?;
        let combined = Self::combine_for_anim(models, count);
        Ok(RenderModel::charged(combined, charge))
    }

    fn checked_combine_bytes<T: AsRef<Model>>(models: &[T], count: usize) -> Option<usize> {
        let mut counts = CombineCounts::default();
        let mut flags = CombineFlags::default();
        let mut priority = PriorityMerge::new();
        for model in models.iter().take(count) {
            let model = model.as_ref();
            counts.add(model)?;
            flags.render_type |= model.face_render_type.is_some();
            priority.add(model);
            flags.alpha |= model.face_alpha.is_some();
            flags.colour |= model.face_colour.is_some();
        }
        if !counts.fits_i32() {
            return None;
        }
        let mut bytes = std::mem::size_of::<Self>();
        Self::byte_total_add(&mut bytes, counts.points, 3 * std::mem::size_of::<i32>())?;
        Self::byte_total_add(&mut bytes, counts.faces, 6 * std::mem::size_of::<i32>())?;
        Self::byte_total_add(&mut bytes, counts.textures, 3 * std::mem::size_of::<i32>())?;
        Self::add_optional_face_bytes(
            &mut bytes,
            counts.faces,
            &[flags.render_type, priority.copy, flags.alpha, flags.colour],
        )?;
        Some(bytes)
    }

    /// Merge lit geometry only after admitting the full output allocation.
    pub fn try_combine<T: AsRef<Model>>(
        models: &[T],
        count: usize,
        budget: &ByteBudget,
    ) -> Result<RenderModel, RenderLimit> {
        let bytes = Self::checked_combine_bytes(models, count)
            .ok_or_else(|| Self::render_error_for_overflow(budget))?;
        let charge = Self::reserve_render_model(budget, bytes)?;
        let combined = Self::combine(models, count);
        Ok(RenderModel::charged(combined, charge))
    }

    fn animation_combine_state<T: AsRef<Model>>(
        models: &[Option<T>],
        count: usize,
        combined: &mut Model,
    ) -> CombineFlags {
        let mut flags = CombineFlags::default();
        combined.priority = -1;
        for model in models.iter().take(count).flatten() {
            let model = model.as_ref();
            combined.num_points += model.num_points;
            combined.num_faces += model.num_faces;
            combined.num_t += model.num_t;
            flags.render_type |= model.face_render_type.is_some();
            if model.face_priority.is_none() {
                if combined.priority == -1 {
                    combined.priority = model.priority;
                }
                if combined.priority != model.priority {
                    flags.priority = true;
                }
            } else {
                flags.priority = true;
            }
            flags.alpha |= model.face_alpha.is_some();
            flags.labels |= model.face_label.is_some();
        }
        flags
    }

    fn merge_animation_face(
        combined: &mut Model,
        model: &Model,
        source_face: usize,
        destination_face: usize,
        buffers: &mut AnimationBuffers,
    ) {
        if let Some(dst) = buffers.render_type.as_mut() {
            dst[destination_face] = model
                .face_render_type
                .as_ref()
                .map_or(0, |src| src[source_face]);
        }
        if let Some(dst) = buffers.priority.as_mut() {
            dst[destination_face] = model
                .face_priority
                .as_ref()
                .map_or(model.priority, |src| src[source_face]);
        }
        if let Some(dst) = buffers.alpha.as_mut() {
            dst[destination_face] = model.face_alpha.as_ref().map_or(0, |src| src[source_face]);
        }
        if let (Some(dst), Some(src)) = (buffers.labels.as_mut(), &model.face_label) {
            dst[destination_face] = src[source_face];
        }
        buffers.colour[destination_face] =
            model.face_colour.as_ref().expect(UNLIT_COLOURS)[source_face];
        buffers.vertices_a[destination_face] = combined.add_point(
            model,
            model.face_vertex_a.as_ref().expect(FACES)[source_face],
        );
        buffers.vertices_b[destination_face] = combined.add_point(
            model,
            model.face_vertex_b.as_ref().expect(FACES)[source_face],
        );
        buffers.vertices_c[destination_face] = combined.add_point(
            model,
            model.face_vertex_c.as_ref().expect(FACES)[source_face],
        );
        combined.num_faces += 1;
    }

    fn merge_animation_texture(
        combined: &mut Model,
        model: &Model,
        texture: usize,
        buffers: &mut AnimationBuffers,
    ) {
        let index = combined.num_t as usize;
        buffers.texture_p[index] = combined.add_point(
            model,
            model.face_texture_p.as_ref().expect(TEXTURES)[texture],
        );
        buffers.texture_m[index] = combined.add_point(
            model,
            model.face_texture_m.as_ref().expect(TEXTURES)[texture],
        );
        buffers.texture_n[index] = combined.add_point(
            model,
            model.face_texture_n.as_ref().expect(TEXTURES)[texture],
        );
        combined.num_t += 1;
    }

    /// `Model.combineForAnim(models, count)` from client-ts; dedupes vertices
    /// through `addPoint` and copies render metadata.
    pub fn combine_for_anim<T: AsRef<Model>>(models: &[Option<T>], count: usize) -> Model {
        let mut combined = Model::default();
        lock_store().loaded += 1;
        let flags = Self::animation_combine_state(models, count, &mut combined);
        AnimationBuffers::allocate_vertex_arrays(&mut combined);
        let mut buffers =
            AnimationBuffers::new(combined.num_faces as usize, combined.num_t as usize, &flags);
        combined.num_points = 0;
        combined.num_faces = 0;
        combined.num_t = 0;
        AnimationBuffers::merge_models(models, count, &mut combined, &mut buffers);
        buffers.attach(&mut combined);
        combined
    }

    fn lit_combine_state<T: AsRef<Model>>(
        models: &[T],
        count: usize,
        combined: &mut Model,
    ) -> CombineFlags {
        let mut flags = CombineFlags::default();
        combined.priority = -1;
        for model in models.iter().take(count) {
            let model = model.as_ref();
            combined.num_points += model.num_points;
            combined.num_faces += model.num_faces;
            combined.num_t += model.num_t;
            flags.render_type |= model.face_render_type.is_some();
            if model.face_priority.is_none() {
                if combined.priority == -1 {
                    combined.priority = model.priority;
                }
                if combined.priority != model.priority {
                    flags.priority = true;
                }
            } else {
                flags.priority = true;
            }
            flags.alpha |= model.face_alpha.is_some();
            flags.colour |= model.face_colour.is_some();
        }
        flags
    }

    fn merge_lit_vertex(
        combined: &mut Model,
        model: &Model,
        vertex: usize,
        buffers: &mut LitBuffers,
    ) {
        let point = combined.num_points as usize;
        buffers.point_x[point] = model.point_x.as_ref().expect(VERTICES)[vertex];
        buffers.point_y[point] = model.point_y.as_ref().expect(VERTICES)[vertex];
        buffers.point_z[point] = model.point_z.as_ref().expect(VERTICES)[vertex];
        combined.num_points += 1;
    }

    fn merge_lit_face(
        combined: &mut Model,
        model: &Model,
        source_face: usize,
        destination_face: usize,
        vertex_count: i32,
        buffers: &mut LitBuffers,
    ) {
        buffers.vertices_a[destination_face] =
            model.face_vertex_a.as_ref().expect(FACES)[source_face] + vertex_count;
        buffers.vertices_b[destination_face] =
            model.face_vertex_b.as_ref().expect(FACES)[source_face] + vertex_count;
        buffers.vertices_c[destination_face] =
            model.face_vertex_c.as_ref().expect(FACES)[source_face] + vertex_count;
        buffers.colour_a[destination_face] =
            model.face_colour_a.as_ref().expect(LIT_COLOURS)[source_face];
        buffers.colour_b[destination_face] =
            model.face_colour_b.as_ref().expect(LIT_COLOURS)[source_face];
        buffers.colour_c[destination_face] =
            model.face_colour_c.as_ref().expect(LIT_COLOURS)[source_face];
        if let Some(dst) = buffers.render_type.as_mut() {
            dst[destination_face] = model
                .face_render_type
                .as_ref()
                .map_or(0, |src| src[source_face]);
        }
        if let Some(dst) = buffers.priority.as_mut() {
            dst[destination_face] = model
                .face_priority
                .as_ref()
                .map_or(model.priority, |src| src[source_face]);
        }
        if let Some(dst) = buffers.alpha.as_mut() {
            dst[destination_face] = model.face_alpha.as_ref().map_or(0, |src| src[source_face]);
        }
        if let (Some(dst), Some(src)) = (buffers.colour.as_mut(), &model.face_colour) {
            dst[destination_face] = src[source_face];
        }
        combined.num_faces += 1;
    }

    fn merge_lit_texture(
        combined: &mut Model,
        model: &Model,
        texture: usize,
        vertex_count: i32,
        buffers: &mut LitBuffers,
    ) {
        let index = combined.num_t as usize;
        buffers.texture_p[index] =
            model.face_texture_p.as_ref().expect(TEXTURES)[texture] + vertex_count;
        buffers.texture_m[index] =
            model.face_texture_m.as_ref().expect(TEXTURES)[texture] + vertex_count;
        buffers.texture_n[index] =
            model.face_texture_n.as_ref().expect(TEXTURES)[texture] + vertex_count;
        combined.num_t += 1;
    }

    /// `Model.combine(models, count)` from client-ts; lit models are merged
    /// with their precomputed vertex colours.
    pub fn combine<T: AsRef<Model>>(models: &[T], count: usize) -> Model {
        let mut combined = Model::default();
        lock_store().loaded += 1;
        let flags = Self::lit_combine_state(models, count, &mut combined);
        let mut buffers = LitBuffers::new(
            combined.num_points as usize,
            combined.num_faces as usize,
            combined.num_t as usize,
            &flags,
        );
        combined.num_points = 0;
        combined.num_faces = 0;
        combined.num_t = 0;
        LitBuffers::merge_models(models, count, &mut combined, &mut buffers);
        buffers.attach(&mut combined);
        combined.calc_bounding_cylinder();
        combined
    }
}
