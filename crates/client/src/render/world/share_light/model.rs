//! Pairwise model normal merging and merged-face removal.

use crate::dash3d::Model;
use crate::render::budget::{reserve_vec, RenderLimit};

use super::super::types::{FACES_HAVE_VERTICES, NORMALS_HAVE_POINTS};
use super::RenderWorld;

struct MergeAllVerticesArgs<'a> {
    model_a_count: i32,
    shared_normal_a: &'a [Option<crate::dash3d::PointNormal>],
    point_normal_a: &'a mut [Option<crate::dash3d::PointNormal>],
    point_x_a: &'a [i32],
    point_y_a: &'a [i32],
    point_z_a: &'a [i32],
    point_normal_b: &'a mut [Option<crate::dash3d::PointNormal>],
    shared_normal_b: &'a [Option<crate::dash3d::PointNormal>],
    point_x_b: &'a [i32],
    point_y_b: &'a [i32],
    point_z_b: &'a [i32],
    model_b_bounds: (i32, i32, i32, i32, i32, i32),
    vertex_count_b: i32,
    offset_x: i32,
    offset_y: i32,
    offset_z: i32,
}

struct VertexABoundsArgs<'a> {
    bounds: (i32, i32, i32, i32, i32, i32),
    point_x_a: &'a [i32],
    point_y_a: &'a [i32],
    point_z_a: &'a [i32],
    vertex_a: usize,
    offset_x: i32,
    offset_y: i32,
    offset_z: i32,
}

struct MergeVertexBArgs<'a> {
    vertex_a: usize,
    x: i32,
    y: i32,
    z: i32,
    original_normal_a: &'a crate::dash3d::PointNormal,
    point_normal_a: &'a mut [Option<crate::dash3d::PointNormal>],
    point_normal_b: &'a mut [Option<crate::dash3d::PointNormal>],
    shared_normal_b: &'a [Option<crate::dash3d::PointNormal>],
    point_x_b: &'a [i32],
    point_y_b: &'a [i32],
    point_z_b: &'a [i32],
    vertex_count_b: i32,
}

type NormalData<'a> = (
    &'a mut [Option<crate::dash3d::PointNormal>],
    &'a [Option<crate::dash3d::PointNormal>],
    &'a [i32],
    &'a [i32],
    &'a [i32],
);

impl RenderWorld {
    fn model_normal_data(model: &mut Model) -> Option<NormalData<'_>> {
        let point_normal = model.point_normal.as_mut()?;
        let shared_normal = model.shared_point_normal.as_ref()?;
        let point_x = model.point_x.as_ref().expect(NORMALS_HAVE_POINTS);
        let point_y = model.point_y.as_ref().expect(NORMALS_HAVE_POINTS);
        let point_z = model.point_z.as_ref().expect(NORMALS_HAVE_POINTS);
        Some((point_normal, shared_normal, point_x, point_y, point_z))
    }

    fn vertex_a_in_bounds(args: VertexABoundsArgs<'_>) -> Option<(i32, i32, i32)> {
        let (min_x, max_x, _, max_y, min_z, max_z) = args.bounds;
        let y = args.point_y_a[args.vertex_a] - args.offset_y;
        if y > max_y {
            return None;
        }
        let x = args.point_x_a[args.vertex_a] - args.offset_x;
        if x < min_x || x > max_x {
            return None;
        }
        let z = args.point_z_a[args.vertex_a] - args.offset_z;
        if z < min_z || z > max_z {
            return None;
        }
        Some((x, y, z))
    }

    fn merge_all_vertices(&mut self, args: MergeAllVerticesArgs<'_>) -> usize {
        let mut merged = 0;
        for vertex_a in 0..args.model_a_count as usize {
            let Some(original_normal_a) = args.shared_normal_a[vertex_a].as_ref() else {
                continue;
            };
            if original_normal_a.w == 0 {
                continue;
            }
            let Some((x, y, z)) = Self::vertex_a_in_bounds(VertexABoundsArgs {
                bounds: args.model_b_bounds,
                point_x_a: args.point_x_a,
                point_y_a: args.point_y_a,
                point_z_a: args.point_z_a,
                vertex_a,
                offset_x: args.offset_x,
                offset_y: args.offset_y,
                offset_z: args.offset_z,
            }) else {
                continue;
            };

            merged += self.merge_vertex_b(MergeVertexBArgs {
                vertex_a,
                x,
                y,
                z,
                original_normal_a,
                point_normal_a: args.point_normal_a,
                point_normal_b: args.point_normal_b,
                shared_normal_b: args.shared_normal_b,
                point_x_b: args.point_x_b,
                point_y_b: args.point_y_b,
                point_z_b: args.point_z_b,
                vertex_count_b: args.vertex_count_b,
            });
        }
        merged
    }

    fn merge_coincident_vertices(
        &mut self,
        model_a: &mut Model,
        model_b: &mut Model,
        offset_x: i32,
        offset_y: i32,
        offset_z: i32,
    ) -> usize {
        let model_a_count = model_a.num_points;
        let model_b_bounds = (
            model_b.min_x,
            model_b.max_x,
            model_b.min_y,
            model_b.max_y,
            model_b.min_z,
            model_b.max_z,
        );
        let model_b_count = model_b.num_points;
        let (point_normal_a, shared_normal_a, point_x_a, point_y_a, point_z_a) =
            match Self::model_normal_data(model_a) {
                Some(data) => data,
                None => return 0,
            };
        let (point_normal_b, shared_normal_b, point_x_b, point_y_b, point_z_b) =
            match Self::model_normal_data(model_b) {
                Some(data) => data,
                None => return 0,
            };

        self.merge_all_vertices(MergeAllVerticesArgs {
            model_a_count,
            shared_normal_a,
            point_normal_a,
            point_x_a,
            point_y_a,
            point_z_a,
            point_normal_b,
            shared_normal_b,
            point_x_b,
            point_y_b,
            point_z_b,
            model_b_bounds,
            vertex_count_b: model_b_count,
            offset_x,
            offset_y,
            offset_z,
        })
    }

    fn merge_vertex_b(&mut self, args: MergeVertexBArgs<'_>) -> usize {
        let MergeVertexBArgs {
            vertex_a,
            x,
            y,
            z,
            original_normal_a,
            point_normal_a,
            point_normal_b,
            shared_normal_b,
            point_x_b,
            point_y_b,
            point_z_b,
            vertex_count_b,
        } = args;
        let mut merged = 0;
        for vertex_b in 0..vertex_count_b as usize {
            let original_normal_b = shared_normal_b[vertex_b].as_ref();
            if x != point_x_b[vertex_b]
                || z != point_z_b[vertex_b]
                || y != point_y_b[vertex_b]
                || original_normal_b.is_some_and(|n| n.w == 0)
            {
                continue;
            }

            if let (Some(normal_a), Some(normal_b), Some(original_normal_b)) = (
                point_normal_a[vertex_a].as_mut(),
                point_normal_b[vertex_b].as_mut(),
                original_normal_b,
            ) {
                normal_a.x += original_normal_b.x;
                normal_a.y += original_normal_b.y;
                normal_a.z += original_normal_b.z;
                normal_a.w += original_normal_b.w;
                normal_b.x += original_normal_a.x;
                normal_b.y += original_normal_a.y;
                normal_b.z += original_normal_a.z;
                normal_b.w += original_normal_a.w;
                merged += 1;
                self.share_map[vertex_a] = self.share_tic;
                self.share_map2[vertex_b] = self.share_tic;
            }
        }
        merged
    }

    fn remove_merged_faces(&mut self, model_a: &mut Model, model_b: &mut Model) {
        if let Some(face_render_type) = model_a.face_render_type.as_mut() {
            let face_vertex_a = model_a.face_vertex_a.as_ref().expect(FACES_HAVE_VERTICES);
            let face_vertex_b = model_a.face_vertex_b.as_ref().expect(FACES_HAVE_VERTICES);
            let face_vertex_c = model_a.face_vertex_c.as_ref().expect(FACES_HAVE_VERTICES);
            for i in 0..model_a.num_faces as usize {
                if self.share_map[face_vertex_a[i] as usize] == self.share_tic
                    && self.share_map[face_vertex_b[i] as usize] == self.share_tic
                    && self.share_map[face_vertex_c[i] as usize] == self.share_tic
                {
                    face_render_type[i] = -1;
                }
            }
        }

        if let Some(face_render_type) = model_b.face_render_type.as_mut() {
            let face_vertex_a = model_b.face_vertex_a.as_ref().expect(FACES_HAVE_VERTICES);
            let face_vertex_b = model_b.face_vertex_b.as_ref().expect(FACES_HAVE_VERTICES);
            let face_vertex_c = model_b.face_vertex_c.as_ref().expect(FACES_HAVE_VERTICES);
            for i in 0..model_b.num_faces as usize {
                if self.share_map2[face_vertex_a[i] as usize] == self.share_tic
                    && self.share_map2[face_vertex_b[i] as usize] == self.share_tic
                    && self.share_map2[face_vertex_c[i] as usize] == self.share_tic
                {
                    face_render_type[i] = -1;
                }
            }
        }
    }

    pub(crate) fn model_share_light(
        &mut self,
        model_a: &mut Model,
        model_b: &mut Model,
        offset_x: i32,
        offset_y: i32,
        offset_z: i32,
        allow_face_removal: bool,
    ) -> Result<(), RenderLimit> {
        self.share_tic += 1;

        let vertex_count_b = model_b.num_points;

        {
            let count = model_a.num_points as usize;
            let additional = count.saturating_sub(self.share_map.len());
            reserve_vec(
                &mut self.share_map,
                additional,
                &mut self.storage_charges.share_map,
                self.head_misc.as_ref(),
            )?;
            self.share_map.resize(self.share_map.len().max(count), 0);
        }
        {
            let count = vertex_count_b as usize;
            let additional = count.saturating_sub(self.share_map2.len());
            reserve_vec(
                &mut self.share_map2,
                additional,
                &mut self.storage_charges.share_map2,
                self.head_misc.as_ref(),
            )?;
            self.share_map2.resize(self.share_map2.len().max(count), 0);
        }

        let merged = self.merge_coincident_vertices(model_a, model_b, offset_x, offset_y, offset_z);
        if merged < 3 || !allow_face_removal {
            return Ok(());
        }
        self.remove_merged_faces(model_a, model_b);
        Ok(())
    }
}
