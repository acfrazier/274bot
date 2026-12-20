use super::*;

fn copy_face_allocation(values: Option<&Vec<i32>>, faces: i32) -> Vec<i32> {
    values.map_or_else(|| vec![0; faces as usize], Clone::clone)
}

fn copy_vec_into<T: Clone>(dst: &mut Option<Vec<T>>, src: Option<&Vec<T>>) {
    match src {
        Some(values) => match dst {
            Some(buffer) if buffer.capacity() >= values.len() => buffer.clone_from(values),
            _ => *dst = Some(values.clone()),
        },
        None => *dst = Some(Vec::new()),
    }
}

fn copy_face_alpha_into(dst: &mut Option<Vec<i32>>, src: Option<&Vec<i32>>, faces: i32) {
    match src {
        Some(values) => copy_vec_into(dst, Some(values)),
        None => {
            let len = faces as usize;
            match dst {
                Some(buffer) if buffer.capacity() >= len => {
                    buffer.clear();
                    buffer.resize(len, 0);
                }
                _ => *dst = Some(vec![0; len]),
            }
        }
    }
}

fn default_normals(count: i32) -> Vec<Option<PointNormal>> {
    (0..count).map(|_| Some(PointNormal::default())).collect()
}

impl Model {
    fn copy_hill_face_data(model: &mut Model, src: &Model) {
        model.face_colour_a = Some(
            src.face_colour_a
                .as_ref()
                .map_or_else(Vec::new, |f| f.clone()),
        );
        model.face_colour_b = Some(
            src.face_colour_b
                .as_ref()
                .map_or_else(Vec::new, |f| f.clone()),
        );
        model.face_colour_c = Some(
            src.face_colour_c
                .as_ref()
                .map_or_else(Vec::new, |f| f.clone()),
        );
        model.face_render_type = Some(copy_face_allocation(
            src.face_render_type.as_ref(),
            src.num_faces,
        ));
        model.point_normal = Some(match &src.point_normal {
            Some(pn) => pn.clone(),
            None => default_normals(src.num_points),
        });
        model
            .shared_point_normal
            .clone_from(&src.shared_point_normal);
    }

    fn copy_hill_shared_data(model: &mut Model, src: &Model) {
        model.face_colour_a.clone_from(&src.face_colour_a);
        model.face_colour_b.clone_from(&src.face_colour_b);
        model.face_colour_c.clone_from(&src.face_colour_c);
        model.face_render_type.clone_from(&src.face_render_type);
    }

    fn copy_hill_common_data(model: &mut Model, src: &Model) {
        model.point_x.clone_from(&src.point_x);
        model.point_z.clone_from(&src.point_z);
        model.face_colour.clone_from(&src.face_colour);
        model.face_alpha.clone_from(&src.face_alpha);
        model.face_priority.clone_from(&src.face_priority);
        model.priority = src.priority;
        model.face_vertex_a.clone_from(&src.face_vertex_a);
        model.face_vertex_b.clone_from(&src.face_vertex_b);
        model.face_vertex_c.clone_from(&src.face_vertex_c);
        model.face_texture_p.clone_from(&src.face_texture_p);
        model.face_texture_m.clone_from(&src.face_texture_m);
        model.face_texture_n.clone_from(&src.face_texture_n);
        model.min_y = src.min_y;
        model.max_y = src.max_y;
        model.radius = src.radius;
        model.min_depth = src.min_depth;
        model.max_depth = src.max_depth;
        model.min_x = src.min_x;
        model.max_x = src.max_x;
        model.min_z = src.min_z;
        model.max_z = src.max_z;
    }

    /// Copy geometry into `self`, reusing existing `Vec` capacities.
    /// Matches fresh-temp `copy_for_anim` semantics: normals and bounds
    /// are reset rather than inherited from a previous cached lighting pass.
    pub fn copy_for_anim_into(&mut self, src: &Model, _flags: AnimCopyFlags) {
        self.num_points = src.num_points;
        self.num_faces = src.num_faces;
        self.num_t = src.num_t;

        copy_vec_into(&mut self.point_x, src.point_x.as_ref());
        copy_vec_into(&mut self.point_y, src.point_y.as_ref());
        copy_vec_into(&mut self.point_z, src.point_z.as_ref());
        copy_vec_into(&mut self.face_colour, src.face_colour.as_ref());

        copy_face_alpha_into(&mut self.face_alpha, src.face_alpha.as_ref(), src.num_faces);

        self.vertex_label.clone_from(&src.vertex_label);
        self.face_label.clone_from(&src.face_label);
        self.face_render_type.clone_from(&src.face_render_type);
        self.face_vertex_a.clone_from(&src.face_vertex_a);
        self.face_vertex_b.clone_from(&src.face_vertex_b);
        self.face_vertex_c.clone_from(&src.face_vertex_c);
        self.face_priority.clone_from(&src.face_priority);
        self.priority = src.priority;
        self.face_texture_p.clone_from(&src.face_texture_p);
        self.face_texture_m.clone_from(&src.face_texture_m);
        self.face_texture_n.clone_from(&src.face_texture_n);

        self.face_colour_a = None;
        self.face_colour_b = None;
        self.face_colour_c = None;
        self.label_vertices = None;
        self.label_faces = None;
        self.reset_bounds_and_normals();
    }

    pub fn copy_for_anim(src: &Model, flags: AnimCopyFlags) -> Model {
        let mut model = Model::default();
        lock_store().loaded += 1;
        model.copy_for_anim_into(src, flags);
        model
    }

    /// `Model.hillSkewCopy(src, copyVertexY, copyFaces)` from client-ts.
    pub fn hill_skew_copy(src: &Model, flags: HillSkewCopyFlags) -> Model {
        let mut model = Model::default();
        lock_store().loaded += 1;

        model.num_points = src.num_points;
        model.num_faces = src.num_faces;
        model.num_t = src.num_t;

        if flags.copy_vertex_y {
            model.point_y = Some(src.point_y.as_ref().map_or_else(Vec::new, |p| p.clone()));
        } else {
            model.point_y.clone_from(&src.point_y);
        }

        if flags.copy_faces {
            Self::copy_hill_face_data(&mut model, src);
        } else {
            Self::copy_hill_shared_data(&mut model, src);
        }
        Self::copy_hill_common_data(&mut model, src);
        model
    }

    fn build_label_table(labels: &[i32]) -> Vec<Option<Vec<i32>>> {
        let mut counts = [0i32; 256];
        let mut count = 0i32;
        for &label in labels {
            counts[label as usize] += 1;
            if label > count {
                count = label;
            }
        }
        let mut table = Vec::with_capacity(count as usize + 1);
        for label in 0..=count {
            let size = counts[label as usize] as usize;
            table.push(Some(vec![0i32; size]));
            counts[label as usize] = 0;
        }
        for (index, &label) in labels.iter().enumerate() {
            let label = label as usize;
            if let Some(Some(entries)) = table.get_mut(label) {
                entries[counts[label] as usize] = index as i32;
                counts[label] += 1;
            }
        }
        table
    }

    pub fn prepare_anim(&mut self) {
        if let Some(labels) = self.vertex_label.take() {
            self.label_vertices = Some(Self::build_label_table(&labels));
        }
        if let Some(labels) = self.face_label.take() {
            self.label_faces = Some(Self::build_label_table(&labels));
        }
    }

    /// `Model.tempModel` from client-ts; this port returns a fresh scratch
    /// model instead of the shared singleton.
    pub fn temp_model() -> Model {
        Model::default()
    }

    /// `set(src, shareAlpha)` from client-ts, reusing existing capacities.
    /// Matches fresh-temp semantics: normals, raw labels, and bounds fields
    /// that `set` does not copy are reset rather than kept stale.
    pub fn set_in_place(&mut self, src: &Model, _share_alpha: bool) {
        self.num_points = src.num_points;
        self.num_faces = src.num_faces;
        self.num_t = src.num_t;

        copy_vec_into(&mut self.point_x, src.point_x.as_ref());
        copy_vec_into(&mut self.point_y, src.point_y.as_ref());
        copy_vec_into(&mut self.point_z, src.point_z.as_ref());

        copy_face_alpha_into(&mut self.face_alpha, src.face_alpha.as_ref(), src.num_faces);

        self.face_render_type.clone_from(&src.face_render_type);
        self.face_colour.clone_from(&src.face_colour);
        self.face_priority.clone_from(&src.face_priority);
        self.priority = src.priority;
        self.label_faces.clone_from(&src.label_faces);
        self.label_vertices.clone_from(&src.label_vertices);
        self.face_vertex_a.clone_from(&src.face_vertex_a);
        self.face_vertex_b.clone_from(&src.face_vertex_b);
        self.face_vertex_c.clone_from(&src.face_vertex_c);
        self.face_colour_a.clone_from(&src.face_colour_a);
        self.face_colour_b.clone_from(&src.face_colour_b);
        self.face_colour_c.clone_from(&src.face_colour_c);
        self.face_texture_p.clone_from(&src.face_texture_p);
        self.face_texture_m.clone_from(&src.face_texture_m);
        self.face_texture_n.clone_from(&src.face_texture_n);

        self.reset_uncloned_fields();
    }

    /// `set(src, shareAlpha)` from client-ts.
    pub fn set(&mut self, src: &Model, share_alpha: bool) {
        self.set_in_place(src, share_alpha);
    }

    /// Prepares an already-owned `Model` in place with the same post-state as
    /// `temp.set(&model, share_alpha)` without cloning its geometry buffers.
    pub fn prepare_owned_for_anim(&mut self) {
        if self.face_alpha.is_none() {
            self.face_alpha = Some(vec![0; self.num_faces as usize]);
        }
        self.reset_uncloned_fields();
    }

    fn reset_uncloned_fields(&mut self) {
        self.vertex_label = None;
        self.face_label = None;
        self.reset_bounds_and_normals();
    }

    fn reset_bounds_and_normals(&mut self) {
        self.point_normal = None;
        self.shared_point_normal = None;
        self.min_y = 0;
        self.max_y = 0;
        self.min_x = 0;
        self.max_x = 0;
        self.min_z = 0;
        self.max_z = 0;
        self.radius = 0;
        self.min_depth = 0;
        self.max_depth = 0;
        self.obj_raise = 0;
        self.use_aabb_mouse_check = false;
    }

    /// `addPoint(src, vertex)` from client-ts; returns a deduplicated index.
    pub fn add_point(&mut self, src: &Model, vertex: i32) -> i32 {
        const TARGET: &str = "add_point target has room for every merged vertex";
        let vertex = vertex as usize;
        let x = src.point_x.as_ref().expect(VERTICES)[vertex];
        let y = src.point_y.as_ref().expect(VERTICES)[vertex];
        let z = src.point_z.as_ref().expect(VERTICES)[vertex];

        let count = self.num_points as usize;
        let point_x = self.point_x.as_mut().expect(TARGET);
        let point_y = self.point_y.as_mut().expect(TARGET);
        let point_z = self.point_z.as_mut().expect(TARGET);
        for v in 0..count {
            if point_x[v] == x && point_y[v] == y && point_z[v] == z {
                return v as i32;
            }
        }

        point_x[count] = x;
        point_y[count] = y;
        point_z[count] = z;

        if let Some(vl) = &src.vertex_label {
            self.vertex_label.as_mut().expect(TARGET)[count] = vl[vertex];
        }

        let index = self.num_points;
        self.num_points += 1;
        index
    }

    /// `calcBoundingCylinder()` from client-ts.
    pub fn calc_bounding_cylinder(&mut self) {
        self.min_y = 0;
        self.radius = 0;
        self.max_y = 0;

        for i in 0..self.num_points as usize {
            let x = self.point_x.as_ref().expect(VERTICES)[i];
            let y = self.point_y.as_ref().expect(VERTICES)[i];
            let z = self.point_z.as_ref().expect(VERTICES)[i];

            if -y > self.min_y {
                self.min_y = -y;
            }
            if y > self.max_y {
                self.max_y = y;
            }

            let radius_sqr = x * x + z * z;
            if radius_sqr > self.radius {
                self.radius = radius_sqr;
            }
        }

        self.radius = ((self.radius as f64).sqrt() + 0.99) as i32;
        self.min_depth =
            (((self.radius * self.radius + self.min_y * self.min_y) as f64).sqrt() + 0.99) as i32;
        self.max_depth = self.min_depth
            + (((self.radius * self.radius + self.max_y * self.max_y) as f64).sqrt() + 0.99) as i32;
    }

    /// `recalcBoundingCylinder()` from client-ts.
    pub fn recalc_bounding_cylinder(&mut self) {
        self.min_y = 0;
        self.max_y = 0;

        for i in 0..self.num_points as usize {
            let y = self.point_y.as_ref().expect(VERTICES)[i];
            if -y > self.min_y {
                self.min_y = -y;
            }
            if y > self.max_y {
                self.max_y = y;
            }
        }

        self.min_depth =
            (((self.radius * self.radius + self.min_y * self.min_y) as f64).sqrt() + 0.99) as i32;
        self.max_depth = self.min_depth
            + (((self.radius * self.radius + self.max_y * self.max_y) as f64).sqrt() + 0.99) as i32;
    }

    /// `calcBoundingCube()` from client-ts; used for sharelit models.
    pub(super) fn calc_bounding_cube(&mut self) {
        self.min_y = 0;
        self.radius = 0;
        self.max_y = 0;
        self.min_x = 999999;
        self.max_x = -999999;
        self.max_z = -99999;
        self.min_z = 99999;

        for v in 0..self.num_points as usize {
            let x = self.point_x.as_ref().expect(VERTICES)[v];
            let y = self.point_y.as_ref().expect(VERTICES)[v];
            let z = self.point_z.as_ref().expect(VERTICES)[v];

            if x < self.min_x {
                self.min_x = x;
            }
            if x > self.max_x {
                self.max_x = x;
            }
            if z < self.min_z {
                self.min_z = z;
            }
            if z > self.max_z {
                self.max_z = z;
            }
            if -y > self.min_y {
                self.min_y = -y;
            }
            if y > self.max_y {
                self.max_y = y;
            }

            let radius_sqr = x * x + z * z;
            if radius_sqr > self.radius {
                self.radius = radius_sqr;
            }
        }

        self.radius = (self.radius as f64).sqrt() as i32;
        self.min_depth =
            ((self.radius * self.radius + self.min_y * self.min_y) as f64).sqrt() as i32;
        self.max_depth = self.min_depth
            + ((self.radius * self.radius + self.max_y * self.max_y) as f64).sqrt() as i32;
    }

    /// `prepareAnim()` from client-ts; builds the label tables used by
    /// `animate`/`maskAnimate`.
    pub(super) fn checked_label_table_bytes(labels: Option<&Vec<i32>>) -> Option<usize> {
        let Some(labels) = labels else {
            return Some(0);
        };
        let max_label = labels.iter().copied().max().unwrap_or(0);
        let outer_count = usize::try_from(max_label).ok()?.checked_add(1)?;
        let mut bytes = 0usize;
        Self::byte_total_add(
            &mut bytes,
            outer_count,
            std::mem::size_of::<Option<Vec<i32>>>(),
        )?;
        Self::byte_total_add(&mut bytes, labels.len(), std::mem::size_of::<i32>())?;
        Some(bytes)
    }
}

impl Model {
    pub fn rotate90(&mut self) {
        for v in 0..self.num_points as usize {
            let point_x = self.point_x.as_mut().expect(VERTICES);
            let point_z = self.point_z.as_mut().expect(VERTICES);
            let tmp = point_x[v];
            point_x[v] = point_z[v];
            point_z[v] = -tmp;
        }
    }

    /// `rotateXAxis(angle)` from client-ts (1406).
    pub fn rotate_x_axis(&mut self, angle: i32) {
        let sin = Pix3D::sin_table()[angle as usize];
        let cos = Pix3D::cos_table()[angle as usize];

        for v in 0..self.num_points as usize {
            let point_y = self.point_y.as_mut().expect(VERTICES);
            let point_z = self.point_z.as_mut().expect(VERTICES);
            let tmp = (point_y[v] * cos - point_z[v] * sin) >> 16;
            point_z[v] = (point_y[v] * sin + point_z[v] * cos) >> 16;
            point_y[v] = tmp;
        }
    }

    /// `translate(y, x, z)` from client-ts (y-first argument order).
    pub fn translate(&mut self, y: i32, x: i32, z: i32) {
        for v in 0..self.num_points as usize {
            self.point_x.as_mut().expect(VERTICES)[v] += x;
            self.point_y.as_mut().expect(VERTICES)[v] += y;
            self.point_z.as_mut().expect(VERTICES)[v] += z;
        }
    }

    /// `recolour(src, dst)` from client-ts.
    pub fn recolour(&mut self, src: i32, dst: i32) {
        let Some(fc) = self.face_colour.as_mut() else {
            return;
        };
        for colour in fc.iter_mut() {
            if *colour == src {
                *colour = dst;
            }
        }
    }

    /// `mirror()` from client-ts.
    pub fn mirror(&mut self) {
        for v in 0..self.num_points as usize {
            let point_z = self.point_z.as_mut().expect(VERTICES);
            point_z[v] = -point_z[v];
        }
        for f in 0..self.num_faces as usize {
            let face_vertex_a = self.face_vertex_a.as_mut().expect(FACES);
            let face_vertex_c = self.face_vertex_c.as_mut().expect(FACES);
            std::mem::swap(&mut face_vertex_a[f], &mut face_vertex_c[f]);
        }
    }

    /// `resize(x, y, z)` from client-ts.
    pub fn resize(&mut self, x: i32, y: i32, z: i32) {
        for v in 0..self.num_points as usize {
            let point_x = self.point_x.as_mut().expect(VERTICES);
            let point_y = self.point_y.as_mut().expect(VERTICES);
            let point_z = self.point_z.as_mut().expect(VERTICES);
            point_x[v] = (point_x[v] * x) / 128;
            point_y[v] = (point_y[v] * y) / 128;
            point_z[v] = (point_z[v] * z) / 128;
        }
    }
}
