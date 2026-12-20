use super::*;

fn face_normal(
    point_x: &[i32],
    point_y: &[i32],
    point_z: &[i32],
    a: usize,
    b: usize,
    c: usize,
) -> (i32, i32, i32) {
    let dx_ab = point_x[b] - point_x[a];
    let dy_ab = point_y[b] - point_y[a];
    let dz_ab = point_z[b] - point_z[a];
    let dx_ac = point_x[c] - point_x[a];
    let dy_ac = point_y[c] - point_y[a];
    let dz_ac = point_z[c] - point_z[a];
    let mut nx = dy_ab * dz_ac - dy_ac * dz_ab;
    let mut ny = dz_ab * dx_ac - dz_ac * dx_ab;
    let mut nz = dx_ab * dy_ac - dx_ac * dy_ab;
    while nx > 8192 || ny > 8192 || nz > 8192 || nx < -8192 || ny < -8192 || nz < -8192 {
        nx >>= 1;
        ny >>= 1;
        nz >>= 1;
    }
    let mut length = ((nx * nx + ny * ny + nz * nz) as f64).sqrt() as i32;
    if length <= 0 {
        length = 1;
    }
    (
        (nx * 256) / length,
        (ny * 256) / length,
        (nz * 256) / length,
    )
}

fn add_face_normal(normal: &mut Option<PointNormal>, nx: i32, ny: i32, nz: i32) {
    if let Some(n) = normal {
        n.x += nx;
        n.y += ny;
        n.z += nz;
        n.w += 1;
    }
}

fn default_normals(count: i32) -> Vec<Option<PointNormal>> {
    (0..count).map(|_| Some(PointNormal::default())).collect()
}

#[derive(Clone, Copy)]
struct NormalLight {
    ambient: i32,
    scale: i32,
    x: i32,
    y: i32,
    z: i32,
}

fn add_normal_colour_allocation(
    colours: [Option<&Vec<i32>>; 3],
    colour_bytes: usize,
    running: &mut usize,
    peak: &mut usize,
) -> Option<()> {
    for old in colours {
        let old_bytes = if let Some(values) = old {
            values.capacity().checked_mul(std::mem::size_of::<i32>())?
        } else {
            0
        };
        let allocated = running.checked_add(colour_bytes)?;
        *peak = (*peak).max(allocated);
        *running = allocated.checked_sub(old_bytes)?;
    }
    Some(())
}

impl Model {
    pub(super) fn checked_calculate_normals_peak_bytes(
        &self,
        do_not_share_light: bool,
    ) -> Option<usize> {
        let mut running = self.checked_retained_bytes(true)?;
        let mut peak = running;
        let faces = usize::try_from(self.num_faces).ok()?;
        let points = usize::try_from(self.num_points).ok()?;
        let colour_bytes = faces.checked_mul(std::mem::size_of::<i32>())?;
        if self.face_colour_a.is_none()
            || self.face_colour_b.is_none()
            || self.face_colour_c.is_none()
        {
            add_normal_colour_allocation(
                [
                    self.face_colour_a.as_ref(),
                    self.face_colour_b.as_ref(),
                    self.face_colour_c.as_ref(),
                ],
                colour_bytes,
                &mut running,
                &mut peak,
            )?;
        }
        let new_normal_bytes = points.checked_mul(std::mem::size_of::<Option<PointNormal>>())?;
        if self.point_normal.is_none() {
            running = running.checked_add(new_normal_bytes)?;
            peak = peak.max(running);
        }
        if !do_not_share_light {
            let old_shared_bytes = if let Some(values) = &self.shared_point_normal {
                values
                    .capacity()
                    .checked_mul(std::mem::size_of::<Option<PointNormal>>())?
            } else {
                0
            };
            let cloned_normal_count = self.point_normal.as_ref().map_or(points, Vec::len);
            let cloned_normal_bytes =
                cloned_normal_count.checked_mul(std::mem::size_of::<Option<PointNormal>>())?;
            let allocated = running.checked_add(cloned_normal_bytes)?;
            peak = peak.max(allocated);
            allocated.checked_sub(old_shared_bytes)?;
        }
        Some(peak)
    }

    fn ensure_normal_colours(&mut self) {
        if self.face_colour_a.is_none()
            || self.face_colour_b.is_none()
            || self.face_colour_c.is_none()
        {
            self.face_colour_a = Some(vec![0; self.num_faces as usize]);
            self.face_colour_b = Some(vec![0; self.num_faces as usize]);
            self.face_colour_c = Some(vec![0; self.num_faces as usize]);
        }
    }

    fn accumulate_normal_face(&mut self, f: usize, light: NormalLight) {
        let a = self.face_vertex_a.as_ref().expect(FACES)[f] as usize;
        let b = self.face_vertex_b.as_ref().expect(FACES)[f] as usize;
        let c = self.face_vertex_c.as_ref().expect(FACES)[f] as usize;
        let point_x = self.point_x.as_deref().expect(VERTICES);
        let point_y = self.point_y.as_deref().expect(VERTICES);
        let point_z = self.point_z.as_deref().expect(VERTICES);
        let (nx, ny, nz) = face_normal(point_x, point_y, point_z, a, b, c);
        let face_is_lit = self
            .face_render_type
            .as_ref()
            .map(|rt| (rt[f] & 0x1) == 0)
            .unwrap_or(true);

        if face_is_lit {
            let point_normal = self.point_normal.as_mut().expect(NORMALS);
            add_face_normal(&mut point_normal[a], nx, ny, nz);
            add_face_normal(&mut point_normal[b], nx, ny, nz);
            add_face_normal(&mut point_normal[c], nx, ny, nz);
        } else {
            let lightness = light.ambient
                + ((light.x * nx + light.y * ny + light.z * nz)
                    / (light.scale + (light.scale / 2)));
            // Only a flat face (render type bit 0) reaches here, so the
            // render types are present.
            if let (Some(fc), Some(render_type)) =
                (self.face_colour.as_ref(), self.face_render_type.as_ref())
            {
                self.face_colour_a.as_mut().expect(NORMALS)[f] =
                    Model::get_colour(fc[f], lightness, render_type[f]);
            }
        }
    }

    pub fn calculate_normals(
        &mut self,
        ambient: i32,
        contrast: i32,
        x: i32,
        y: i32,
        z: i32,
        do_not_share_light: bool,
    ) {
        let light_magnitude = ((x * x + y * y + z * z) as f64).sqrt() as i32;
        let scale = (contrast * light_magnitude) >> 8;
        self.ensure_normal_colours();
        if self.point_normal.is_none() {
            self.point_normal = Some(default_normals(self.num_points));
        }
        let light = NormalLight {
            ambient,
            scale,
            x,
            y,
            z,
        };
        for f in 0..self.num_faces as usize {
            self.accumulate_normal_face(f, light);
        }

        if do_not_share_light {
            self.light(ambient, scale, x, y, z);
            self.calc_bounding_cylinder();
        } else {
            let shared = match &self.point_normal {
                Some(normals) => normals.clone(),
                None => default_normals(self.num_points),
            };
            self.shared_point_normal = Some(shared);
            self.calc_bounding_cube();
        }
    }

    /// `light(ambient, contrast, x, y, z)` from client-ts.
    pub fn light(&mut self, ambient: i32, contrast: i32, x: i32, y: i32, z: i32) {
        for f in 0..self.num_faces as usize {
            let a = self.face_vertex_a.as_ref().expect(FACES)[f] as usize;
            let b = self.face_vertex_b.as_ref().expect(FACES)[f] as usize;
            let c = self.face_vertex_c.as_ref().expect(FACES)[f] as usize;

            let face_unlit = self
                .face_render_type
                .as_ref()
                .map(|rt| (rt[f] & 0x1) == 0)
                .unwrap_or(true);

            if face_unlit {
                // The TS splits on `faceRenderType` only to pick the shade
                // info: 0 for a model without render types.
                let info = self.face_render_type.as_ref().map_or(0, |rt| rt[f]);
                let colour = self.face_colour.as_ref().expect(UNLIT_COLOURS)[f];
                let pn = self.point_normal.as_ref().expect(NORMALS);
                let fca = self.face_colour_a.as_mut().expect(NORMALS);
                if let Some(va) = pn[a].as_ref() {
                    fca[f] = Model::get_colour(
                        colour,
                        ambient + ((x * va.x + y * va.y + z * va.z) / (contrast * va.w)),
                        info,
                    );
                }
                let fcb = self.face_colour_b.as_mut().expect(NORMALS);
                if let Some(vb) = pn[b].as_ref() {
                    fcb[f] = Model::get_colour(
                        colour,
                        ambient + ((x * vb.x + y * vb.y + z * vb.z) / (contrast * vb.w)),
                        info,
                    );
                }
                let fcc = self.face_colour_c.as_mut().expect(NORMALS);
                if let Some(vc) = pn[c].as_ref() {
                    fcc[f] = Model::get_colour(
                        colour,
                        ambient + ((x * vc.x + y * vc.y + z * vc.z) / (contrast * vc.w)),
                        info,
                    );
                }
            }
        }

        self.point_normal = None;
        self.shared_point_normal = None;
        self.vertex_label = None;
        self.face_label = None;

        if let Some(rt) = self.face_render_type.as_ref() {
            for &render in rt.iter().take(self.num_faces as usize) {
                if render & 0x2 == 0x2 {
                    return;
                }
            }
        }

        self.face_colour = None;
    }

    /// `Model.getColour(hsl, scalar, faceRenderType)` from client-ts.
    pub fn get_colour(hsl: i32, scalar: i32, face_render_type: i32) -> i32 {
        if face_render_type & 0x2 == 0x2 {
            127 - scalar.clamp(0, 127)
        } else {
            (hsl & 0xff80) + ((scalar * (hsl & 0x7f)) >> 7).clamp(2, 126)
        }
    }
}
