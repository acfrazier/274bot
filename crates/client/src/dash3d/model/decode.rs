use super::*;

struct DecodeCounts {
    points: usize,
    faces: usize,
    textures: usize,
}

impl DecodeCounts {
    fn new(meta: &ModelMeta) -> Self {
        Self {
            points: meta.num_points as usize,
            faces: meta.num_faces as usize,
            textures: meta.num_t as usize,
        }
    }
}

struct VertexDecode {
    x: Vec<i32>,
    y: Vec<i32>,
    z: Vec<i32>,
    labels: Option<Vec<i32>>,
}

impl VertexDecode {
    fn new(counts: &DecodeCounts, present: bool) -> Self {
        Self {
            x: vec![0; counts.points],
            y: vec![0; counts.points],
            z: vec![0; counts.points],
            labels: present.then(|| vec![0; counts.points]),
        }
    }
}

struct FaceDecode {
    vertices_a: Vec<i32>,
    vertices_b: Vec<i32>,
    vertices_c: Vec<i32>,
    render_type: Option<Vec<i32>>,
    priority: Option<Vec<i32>>,
    alpha: Option<Vec<i32>>,
    labels: Option<Vec<i32>>,
    colour: Vec<i32>,
    priority_value: i32,
}

impl FaceDecode {
    fn new(meta: &ModelMeta, counts: &DecodeCounts) -> Self {
        let (priority, priority_value) = if meta.face_priority_offset >= 0 {
            (Some(vec![0; counts.faces]), 0)
        } else {
            (None, -meta.face_priority_offset - 1)
        };
        Self {
            vertices_a: vec![0; counts.faces],
            vertices_b: vec![0; counts.faces],
            vertices_c: vec![0; counts.faces],
            render_type: (meta.face_render_type_offset >= 0).then(|| vec![0; counts.faces]),
            priority,
            alpha: (meta.face_alpha_offset >= 0).then(|| vec![0; counts.faces]),
            labels: (meta.face_label_offset >= 0).then(|| vec![0; counts.faces]),
            colour: vec![0; counts.faces],
            priority_value,
        }
    }
}

struct VertexCursors<'a> {
    order: ModelCursor<'a>,
    x: ModelCursor<'a>,
    y: ModelCursor<'a>,
    z: ModelCursor<'a>,
    labels: ModelCursor<'a>,
}

impl<'a> VertexCursors<'a> {
    fn new(src: &'a [u8], meta: &ModelMeta) -> Self {
        Self {
            order: ModelCursor::at(src, meta.vertex_order_offset as usize),
            x: ModelCursor::at(src, meta.vertex_x_offset as usize),
            y: ModelCursor::at(src, meta.vertex_y_offset as usize),
            z: ModelCursor::at(src, meta.vertex_z_offset as usize),
            labels: ModelCursor::at(src, meta.vertex_label_offset.max(0) as usize),
        }
    }
}

struct FaceCursors<'a> {
    colour: ModelCursor<'a>,
    render_type: ModelCursor<'a>,
    priority: ModelCursor<'a>,
    alpha: ModelCursor<'a>,
    labels: ModelCursor<'a>,
}

impl<'a> FaceCursors<'a> {
    fn new(src: &'a [u8], meta: &ModelMeta) -> Self {
        Self {
            colour: ModelCursor::at(src, meta.face_colour_offset as usize),
            render_type: ModelCursor::at(src, meta.face_render_type_offset.max(0) as usize),
            priority: ModelCursor::at(src, meta.face_priority_offset.max(0) as usize),
            alpha: ModelCursor::at(src, meta.face_alpha_offset.max(0) as usize),
            labels: ModelCursor::at(src, meta.face_label_offset.max(0) as usize),
        }
    }
}

#[derive(Clone, Copy)]
struct IndexState {
    a: i32,
    b: i32,
    c: i32,
    last: i32,
}

impl IndexState {
    fn next(&mut self, order: i32, values: &mut ModelCursor<'_>) {
        match order {
            1 => {
                self.a = values.gsmarts() + self.last;
                self.b = values.gsmarts() + self.a;
                self.c = values.gsmarts() + self.b;
            }
            2 => {
                self.b = self.c;
                self.c = values.gsmarts() + self.last;
            }
            3 => {
                self.a = self.c;
                self.c = values.gsmarts() + self.last;
            }
            4 => {
                std::mem::swap(&mut self.a, &mut self.b);
                self.c = values.gsmarts() + self.last;
            }
            _ => return,
        }
        self.last = self.c;
    }
}

impl Model {
    fn decode_vertices(src: &[u8], meta: &ModelMeta, counts: &DecodeCounts) -> VertexDecode {
        let mut decoded = VertexDecode::new(counts, meta.vertex_label_offset >= 0);
        let mut cursors = VertexCursors::new(src, meta);
        let mut delta = (0, 0, 0);
        for vertex in 0..counts.points {
            let order = cursors.order.g1();
            let x = if order & 0x1 != 0 {
                cursors.x.gsmarts()
            } else {
                0
            };
            let y = if order & 0x2 != 0 {
                cursors.y.gsmarts()
            } else {
                0
            };
            let z = if order & 0x4 != 0 {
                cursors.z.gsmarts()
            } else {
                0
            };
            decoded.x[vertex] = delta.0 + x;
            decoded.y[vertex] = delta.1 + y;
            decoded.z[vertex] = delta.2 + z;
            delta = (decoded.x[vertex], decoded.y[vertex], decoded.z[vertex]);
            if let Some(labels) = decoded.labels.as_mut() {
                labels[vertex] = cursors.labels.g1();
            }
        }
        decoded
    }

    fn decode_faces(src: &[u8], meta: &ModelMeta, counts: &DecodeCounts) -> FaceDecode {
        let mut decoded = FaceDecode::new(meta, counts);
        let mut cursors = FaceCursors::new(src, meta);
        for face in 0..counts.faces {
            decoded.colour[face] = cursors.colour.g2();
            if let Some(values) = decoded.render_type.as_mut() {
                values[face] = cursors.render_type.g1();
            }
            if let Some(values) = decoded.priority.as_mut() {
                values[face] = cursors.priority.g1();
            }
            if let Some(values) = decoded.alpha.as_mut() {
                values[face] = cursors.alpha.g1();
            }
            if let Some(values) = decoded.labels.as_mut() {
                values[face] = cursors.labels.g1();
            }
        }
        decoded
    }

    fn decode_face_indices(
        src: &[u8],
        meta: &ModelMeta,
        counts: &DecodeCounts,
        faces: &mut FaceDecode,
    ) {
        let mut values = ModelCursor::at(src, meta.face_index_offset as usize);
        let mut orders = ModelCursor::at(src, meta.face_index_order_offset as usize);
        let mut state = IndexState {
            a: 0,
            b: 0,
            c: 0,
            last: 0,
        };
        for face in 0..counts.faces {
            let order = orders.g1();
            state.next(order, &mut values);
            faces.vertices_a[face] = state.a;
            faces.vertices_b[face] = state.b;
            faces.vertices_c[face] = state.c;
        }
    }

    fn decode_textures(
        src: &[u8],
        meta: &ModelMeta,
        counts: &DecodeCounts,
    ) -> (Vec<i32>, Vec<i32>, Vec<i32>) {
        let mut p = vec![0; counts.textures];
        let mut m = vec![0; counts.textures];
        let mut n = vec![0; counts.textures];
        if meta.num_t > 0 {
            let mut axis = ModelCursor::at(src, meta.face_texture_axis_offset as usize);
            for texture in 0..counts.textures {
                p[texture] = axis.g2();
                m[texture] = axis.g2();
                n[texture] = axis.g2();
            }
        }
        (p, m, n)
    }

    pub(super) fn decode(meta: &ModelMeta) -> Model {
        let src = meta.src.as_deref().expect("model meta has data");
        let counts = DecodeCounts::new(meta);
        let vertices = Self::decode_vertices(src, meta, &counts);
        let mut faces = Self::decode_faces(src, meta, &counts);
        Self::decode_face_indices(src, meta, &counts, &mut faces);
        let (texture_p, texture_m, texture_n) = Self::decode_textures(src, meta, &counts);
        Model {
            num_points: meta.num_points,
            point_x: Some(vertices.x),
            point_y: Some(vertices.y),
            point_z: Some(vertices.z),
            num_faces: meta.num_faces,
            face_vertex_a: Some(faces.vertices_a),
            face_vertex_b: Some(faces.vertices_b),
            face_vertex_c: Some(faces.vertices_c),
            face_render_type: faces.render_type,
            face_priority: faces.priority,
            face_alpha: faces.alpha,
            face_colour: Some(faces.colour),
            priority: faces.priority_value,
            num_t: meta.num_t,
            face_texture_p: Some(texture_p),
            face_texture_m: Some(texture_m),
            face_texture_n: Some(texture_n),
            vertex_label: vertices.labels,
            face_label: faces.labels,
            ..Model::default()
        }
    }
}
