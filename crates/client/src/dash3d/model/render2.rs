use super::*;

#[derive(Clone, Copy)]
pub(super) struct Render2Options {
    pub(super) clipped: bool,
    pub(super) picking: bool,
    pub(super) typecode: i32,
}

#[derive(Clone, Copy)]
struct FaceProjection {
    screen: [(i32, i32, i32); 3],
}

struct PriorityAverages {
    first: i32,
    second: i32,
    third: i32,
}

/// The inclusive range of `tmp_depth_face_count` slots actually written by
/// `push_depth_face` for one `render2` call. Empty until the first write;
/// out-of-range depths (negative or past the scratch vector) never widen it.
#[derive(Clone, Copy)]
struct DepthRange {
    min: usize,
    max: usize,
}

impl Default for DepthRange {
    fn default() -> Self {
        Self {
            min: usize::MAX,
            max: 0,
        }
    }
}

impl DepthRange {
    #[inline]
    fn record(&mut self, depth: usize) {
        self.min = self.min.min(depth);
        self.max = self.max.max(depth);
    }

    #[inline]
    fn range(&self) -> Option<std::ops::RangeInclusive<usize>> {
        (self.min <= self.max).then_some(self.min..=self.max)
    }
}

/// Mutable bucketing state shared by the per-face helpers: the render
/// options plus the depth range being built.
struct Bucketing<'a> {
    options: &'a mut Render2Options,
    range: &'a mut DepthRange,
}

fn clear_previous_depth_buckets(pix: &mut Pix3DDraw) {
    let (prev_min, prev_max) = pix.model_scratch.last_depth_range;
    if prev_min <= prev_max {
        let end = (prev_max + 1).min(pix.model_scratch.tmp_depth_face_count.len());
        if prev_min < end {
            pix.model_scratch.tmp_depth_face_count[prev_min..end].fill(0);
        }
        pix.model_scratch.last_depth_range = (usize::MAX, 0);
    }
}

fn project_face(model: &Model, pix: &Pix3DDraw, face: usize) -> Option<FaceProjection> {
    let (Some(face_vertex_a), Some(face_vertex_b), Some(face_vertex_c)) = (
        &model.face_vertex_a,
        &model.face_vertex_b,
        &model.face_vertex_c,
    ) else {
        return None;
    };
    let (Some(&a), Some(&b), Some(&c)) = (
        face_vertex_a.get(face),
        face_vertex_b.get(face),
        face_vertex_c.get(face),
    ) else {
        return None;
    };
    let (a, b, c) = (a as usize, b as usize, c as usize);
    Some(FaceProjection {
        screen: [
            Model::vertex_screen(pix, a),
            Model::vertex_screen(pix, b),
            Model::vertex_screen(pix, c),
        ],
    })
}

fn average_priority_depth(pix: &Pix3DDraw, first: usize, second: usize) -> i32 {
    let count_first = pix
        .model_scratch
        .tmp_priority_face_count
        .get(first)
        .copied()
        .unwrap_or(0);
    let count_second = pix
        .model_scratch
        .tmp_priority_face_count
        .get(second)
        .copied()
        .unwrap_or(0);
    if count_first <= 0 && count_second <= 0 {
        return 0;
    }
    let sum_first = pix
        .model_scratch
        .tmp_priority_depth_sum
        .get(first)
        .copied()
        .unwrap_or(0);
    let sum_second = pix
        .model_scratch
        .tmp_priority_depth_sum
        .get(second)
        .copied()
        .unwrap_or(0);
    ((sum_first + sum_second) as i64 / (count_first + count_second) as i64) as i32
}

impl PriorityAverages {
    fn new(pix: &Pix3DDraw) -> Self {
        Self {
            first: average_priority_depth(pix, 1, 2),
            second: average_priority_depth(pix, 3, 4),
            third: average_priority_depth(pix, 6, 8),
        }
    }
}

impl Model {
    /// `Model.render2(clipped, picking, typecode)` from client-ts: bucket the
    /// faces by depth and draw them back-to-front (priority-ordered when the
    /// model has per-face priorities). The depth/priority scratch lives on
    /// `pix`; out-of-range buckets are guarded no-ops like TS typed arrays.
    pub(super) fn render2(
        &self,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        options: Render2Options,
    ) -> Result<(), RenderLimit> {
        self.render2_inner(pix, surface, options)
    }

    fn render2_inner(
        &self,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        mut options: Render2Options,
    ) -> Result<(), RenderLimit> {
        clear_previous_depth_buckets(pix);
        let mut range = DepthRange::default();
        let has_faces = self.bucket_faces(pix, surface, &mut options, &mut range);
        pix.model_scratch.last_depth_range = (range.min, range.max);
        if !has_faces {
            return Ok(());
        }
        if self.face_priority.is_none() {
            return self.render_depth_buckets(pix, surface, &range);
        }
        self.reset_priority_buckets(pix);
        self.bucket_priority_faces(pix, &range);
        let averages = PriorityAverages::new(pix);
        self.render_priority_buckets(pix, surface, &averages)
    }

    fn bucket_faces(
        &self,
        pix: &mut Pix3DDraw,
        surface: &Pix2D,
        options: &mut Render2Options,
        range: &mut DepthRange,
    ) -> bool {
        if self.face_vertex_a.is_none()
            || self.face_vertex_b.is_none()
            || self.face_vertex_c.is_none()
        {
            return false;
        }
        for face in 0..self.num_faces as usize {
            if let Some(render_type) = &self.face_render_type {
                if render_type.get(face).copied().unwrap_or(0) == -1 {
                    continue;
                }
            }
            let Some(projection) = project_face(self, pix, face) else {
                continue;
            };
            self.bucket_face(
                pix,
                surface,
                &mut Bucketing { options, range },
                face,
                projection,
            );
        }
        true
    }

    fn bucket_face(
        &self,
        pix: &mut Pix3DDraw,
        surface: &Pix2D,
        ctx: &mut Bucketing<'_>,
        face: usize,
        projection: FaceProjection,
    ) {
        let near_clipped = ctx.options.clipped
            && (projection.screen[0].0 == -5000
                || projection.screen[1].0 == -5000
                || projection.screen[2].0 == -5000);
        if near_clipped {
            self.bucket_clipped_face(pix, face, projection, ctx.range);
        } else {
            self.bucket_visible_face(pix, surface, ctx, face, projection);
        }
    }

    fn bucket_clipped_face(
        &self,
        pix: &mut Pix3DDraw,
        face: usize,
        projection: FaceProjection,
        range: &mut DepthRange,
    ) {
        if let Some(slot) = pix.model_scratch.face_near_clipped.get_mut(face) {
            *slot = true;
        }
        let z = [
            projection.screen[0].2,
            projection.screen[1].2,
            projection.screen[2].2,
        ];
        let depth = self.face_depth(z);
        self.push_depth_face(pix, face, depth, range);
    }

    fn bucket_visible_face(
        &self,
        pix: &mut Pix3DDraw,
        surface: &Pix2D,
        ctx: &mut Bucketing<'_>,
        face: usize,
        projection: FaceProjection,
    ) {
        let options = &mut *ctx.options;
        let (x_a, y_a, z_a) = projection.screen[0];
        let (x_b, y_b, z_b) = projection.screen[1];
        let (x_c, y_c, z_c) = projection.screen[2];
        if options.picking
            && Self::is_mouse_roughly_inside_triangle(
                pix.mouse_x,
                pix.mouse_y,
                [y_a, y_b, y_c],
                [x_a, x_b, x_c],
            )
        {
            Self::pick(pix, options.typecode);
            options.picking = false;
        }
        let dx_ab = x_a - x_b;
        let dy_ab = y_a - y_b;
        let dx_cb = x_c - x_b;
        let dy_cb = y_c - y_b;
        if crate::dash3d::wrapping_cross(dx_ab, dy_cb, dy_ab, dx_cb) <= 0 {
            return;
        }
        if let Some(slot) = pix.model_scratch.face_near_clipped.get_mut(face) {
            *slot = false;
        }
        let face_clipped_x = x_a < 0
            || x_b < 0
            || x_c < 0
            || x_a > surface.size_x
            || x_b > surface.size_x
            || x_c > surface.size_x;
        if let Some(slot) = pix.model_scratch.face_clipped_x.get_mut(face) {
            *slot = face_clipped_x;
        }
        let depth = self.face_depth([z_a, z_b, z_c]);
        self.push_depth_face(pix, face, depth, ctx.range);
    }

    fn face_depth(&self, z: [i32; 3]) -> i32 {
        ((z[0] as i64 + z[1] as i64 + z[2] as i64) / 3) as i32 + self.min_depth
    }

    fn push_depth_face(
        &self,
        pix: &mut Pix3DDraw,
        face: usize,
        depth: i32,
        range: &mut DepthRange,
    ) {
        if depth < 0 || depth >= self.max_depth {
            return;
        }
        if let Some(count) = pix
            .model_scratch
            .tmp_depth_face_count
            .get_mut(depth as usize)
        {
            range.record(depth as usize);
            let index = *count as usize;
            *count += 1;
            if index < 512 {
                if let Some(slot) = pix
                    .model_scratch
                    .tmp_depth_faces
                    .get_mut(depth as usize * 512 + index)
                {
                    *slot = face as i32;
                }
            }
        }
    }

    fn render_depth_buckets(
        &self,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        range: &DepthRange,
    ) -> Result<(), RenderLimit> {
        let Some(range) = range.range() else {
            return Ok(());
        };
        for depth in range.rev() {
            let count = pix
                .model_scratch
                .tmp_depth_face_count
                .get(depth)
                .copied()
                .unwrap_or(0);
            if count <= 0 {
                continue;
            }
            let base = depth * 512;
            for i in 0..count.min(512) as usize {
                let face = pix
                    .model_scratch
                    .tmp_depth_faces
                    .get(base + i)
                    .copied()
                    .unwrap_or(0) as usize;
                self.render3(pix, surface, face)?;
            }
        }
        Ok(())
    }

    fn reset_priority_buckets(&self, pix: &mut Pix3DDraw) {
        for priority in 0..12 {
            if let Some(slot) = pix.model_scratch.tmp_priority_face_count.get_mut(priority) {
                *slot = 0;
            }
            if let Some(slot) = pix.model_scratch.tmp_priority_depth_sum.get_mut(priority) {
                *slot = 0;
            }
        }
    }

    fn bucket_priority_faces(&self, pix: &mut Pix3DDraw, range: &DepthRange) {
        let face_priority = self.face_priority.as_deref().unwrap_or(&[]);
        let Some(range) = range.range() else {
            return;
        };
        for depth in range.rev() {
            let face_count = pix
                .model_scratch
                .tmp_depth_face_count
                .get(depth)
                .copied()
                .unwrap_or(0);
            if face_count <= 0 {
                continue;
            }
            let base = depth * 512;
            for i in 0..face_count.min(512) as usize {
                let priority_depth = pix
                    .model_scratch
                    .tmp_depth_faces
                    .get(base + i)
                    .copied()
                    .unwrap_or(0) as usize;
                let priority_face = face_priority.get(priority_depth).copied().unwrap_or(0);
                Self::push_priority_face(pix, priority_face as usize, priority_depth, depth);
            }
        }
    }

    fn push_priority_face(
        pix: &mut Pix3DDraw,
        priority_face: usize,
        priority_depth: usize,
        depth: usize,
    ) {
        if let Some(count) = pix
            .model_scratch
            .tmp_priority_face_count
            .get_mut(priority_face)
        {
            let index = *count as usize;
            *count += 1;
            if index < 2000 {
                if let Some(slot) = pix
                    .model_scratch
                    .tmp_priority_faces
                    .get_mut(priority_face * 2000 + index)
                {
                    *slot = priority_depth as i32;
                }
            }
            if priority_face < 10 {
                if let Some(sum) = pix
                    .model_scratch
                    .tmp_priority_depth_sum
                    .get_mut(priority_face)
                {
                    *sum += depth as i32;
                }
            } else if priority_face == 10 {
                if let Some(slot) = pix.model_scratch.tmp_priority10_face_depth.get_mut(index) {
                    *slot = depth as i32;
                }
            } else if let Some(slot) = pix.model_scratch.tmp_priority11_face_depth.get_mut(index) {
                *slot = depth as i32;
            }
        }
    }

    fn render_priority_buckets(
        &self,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        averages: &PriorityAverages,
    ) -> Result<(), RenderLimit> {
        let mut cursor = PriorityCursor::new(pix);
        for priority in 0..10 {
            if priority == 0 {
                while cursor.depth > averages.first {
                    self.render_priority_face(pix, surface, &mut cursor)?;
                }
            }
            if priority == 3 {
                while cursor.depth > averages.second {
                    self.render_priority_face(pix, surface, &mut cursor)?;
                }
            }
            if priority == 5 {
                while cursor.depth > averages.third {
                    self.render_priority_face(pix, surface, &mut cursor)?;
                }
            }
            self.render_priority_bucket(pix, surface, priority)?;
        }
        while cursor.depth != -1000 {
            self.render_priority_face(pix, surface, &mut cursor)?;
        }
        Ok(())
    }

    fn render_priority_bucket(
        &self,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        priority: usize,
    ) -> Result<(), RenderLimit> {
        let count = pix
            .model_scratch
            .tmp_priority_face_count
            .get(priority)
            .copied()
            .unwrap_or(0);
        if count <= 0 {
            return Ok(());
        }
        let base = priority * 2000;
        for i in 0..count.min(2000) as usize {
            let face = pix
                .model_scratch
                .tmp_priority_faces
                .get(base + i)
                .copied()
                .unwrap_or(0) as usize;
            self.render3(pix, surface, face)?;
        }
        Ok(())
    }

    /// One `render3` step of the render2 priority merge: draw
    /// `tmpPriorityFaces[10|11][priorityFace++]`, then advance the cursor
    /// (the TS inline block repeated in every merge loop), so the caller's
    /// merge loop sees the bucket-11 rollover.
    fn render_priority_face(
        &self,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        cursor: &mut PriorityCursor,
    ) -> Result<(), RenderLimit> {
        let index = cursor.face;
        cursor.face += 1;
        // Past the 2000-slot row the TS read is `undefined` and render3
        // throws (swallowed by the merge loop's try/catch): skip the face
        // instead of reading the next bucket's row.
        if index < 2000 {
            let face = pix
                .model_scratch
                .tmp_priority_faces
                .get((if cursor.on_11 { 11 } else { 10 }) * 2000 + index)
                .copied()
                .unwrap_or(0) as usize;
            self.render3(pix, surface, face)?;
        }
        cursor.advance(pix);
        Ok(())
    }
}

/// The render2 merge cursor over priority buckets 10 and 11: the TS locals
/// `priorityFace`, `priorityFaceCount` and `priorityDepth`, with `on_11`
/// marking the rollover from bucket 10 to bucket 11.
struct PriorityCursor {
    face: usize,
    face_count: i32,
    on_11: bool,
    depth: i32,
}

impl PriorityCursor {
    fn new(pix: &Pix3DDraw) -> Self {
        let mut cursor = Self {
            face: 0,
            face_count: pix
                .model_scratch
                .tmp_priority_face_count
                .get(10)
                .copied()
                .unwrap_or(0),
            on_11: false,
            depth: 0,
        };
        cursor.advance(pix);
        cursor
    }

    /// TS `Model.tmpPriorityFaceCount[10|11]` rollover + the
    /// `priorityFaceDepths[priorityFace]` re-read that follows every merge
    /// step in render2.
    fn advance(&mut self, pix: &Pix3DDraw) {
        if (self.face as i32) == self.face_count && !self.on_11 {
            self.face = 0;
            self.face_count = pix
                .model_scratch
                .tmp_priority_face_count
                .get(11)
                .copied()
                .unwrap_or(0);
            self.on_11 = true;
        }
        self.depth = if (self.face as i32) < self.face_count {
            let depths = if self.on_11 {
                &pix.model_scratch.tmp_priority11_face_depth
            } else {
                &pix.model_scratch.tmp_priority10_face_depth
            };
            depths.get(self.face).copied().unwrap_or(0)
        } else {
            -1000
        };
    }
}
