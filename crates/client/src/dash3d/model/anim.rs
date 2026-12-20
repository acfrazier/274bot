use super::*;

type Origin = (i32, i32, i32);

struct MaskCursor {
    counter: usize,
    base: i32,
}

impl MaskCursor {
    fn new(mask: &[i32]) -> Self {
        Self {
            counter: 1,
            base: mask[0],
        }
    }

    fn advance(&mut self, mask: &[i32], base: i32) {
        while base > self.base {
            if self.counter >= mask.len() {
                break;
            }
            self.base = mask[self.counter];
            self.counter += 1;
        }
    }
}

struct MaskedFrame<'a> {
    frame: &'a AnimFrame,
    skeleton_type: &'a [u8],
    skeleton_labels: &'a [Option<Vec<u8>>],
    primary: bool,
}

impl Model {
    pub fn animate(&mut self, id: i32) {
        if self.label_vertices.is_none() || id == -1 {
            return;
        }
        let Some(transform) = AnimFrame::get(id) else {
            return;
        };
        let Some(base) = &transform.base else { return };

        let mut origin = (0i32, 0i32, 0i32);

        for i in 0..transform.size as usize {
            let Some(ti) = &transform.ti else { continue };
            let Some(tx) = &transform.tx else { continue };
            let Some(ty) = &transform.ty else { continue };
            let Some(tz) = &transform.tz else { continue };
            let Some(base_labels) = &base.labels else {
                continue;
            };
            let Some(base_type) = &base.r#type else {
                continue;
            };

            let ti = ti[i] as usize;
            let (Some(labels), Some(&r#type)) = (
                base_labels.get(ti).and_then(|l| l.as_deref()),
                base_type.get(ti),
            ) else {
                continue;
            };
            origin = self.animate2(tx[i], ty[i], tz[i], labels, r#type as i32, origin);
        }
    }

    /// `maskAnimate(primaryId, secondaryId, mask)` from client-ts.
    pub fn mask_animate(&mut self, primary_id: i32, secondary_id: i32, mask: Option<&[i32]>) {
        if primary_id == -1 {
            return;
        }

        let Some(mask) = mask else {
            self.animate(primary_id);
            return;
        };

        let Some(primary) = AnimFrame::get(primary_id) else {
            return;
        };
        let Some(secondary) = AnimFrame::get(secondary_id) else {
            self.animate(primary_id);
            return;
        };

        let Some(skeleton) = &primary.base else {
            return;
        };
        let skeleton_type = skeleton.r#type.as_deref().unwrap_or(&[]);
        let skeleton_labels = skeleton.labels.as_deref().unwrap_or(&[]);

        let mut cursor = MaskCursor::new(mask);
        let _ = self.apply_masked_frame(
            MaskedFrame {
                frame: &primary,
                skeleton_type,
                skeleton_labels,
                primary: true,
            },
            &mut cursor,
            mask,
            (0, 0, 0),
        );

        let mut cursor = MaskCursor::new(mask);
        let _ = self.apply_masked_frame(
            MaskedFrame {
                frame: &secondary,
                skeleton_type,
                skeleton_labels,
                primary: false,
            },
            &mut cursor,
            mask,
            (0, 0, 0),
        );
    }

    fn apply_masked_frame(
        &mut self,
        masked: MaskedFrame<'_>,
        cursor: &mut MaskCursor,
        mask: &[i32],
        mut origin: Origin,
    ) -> Origin {
        for i in 0..masked.frame.size as usize {
            let (Some(ti), Some(tx), Some(ty), Some(tz)) = (
                &masked.frame.ti,
                &masked.frame.tx,
                &masked.frame.ty,
                &masked.frame.tz,
            ) else {
                continue;
            };
            let base = ti[i];
            cursor.advance(mask, base);
            let transform_type = masked
                .skeleton_type
                .get(base as usize)
                .copied()
                .unwrap_or(0) as i32;
            let selected = if masked.primary {
                base != cursor.base || transform_type == 0
            } else {
                base == cursor.base || transform_type == 0
            };
            if !selected {
                continue;
            }
            if let Some(labels) = masked
                .skeleton_labels
                .get(base as usize)
                .and_then(|l| l.as_deref())
            {
                origin = self.animate2(tx[i], ty[i], tz[i], labels, transform_type, origin);
            }
        }
        origin
    }

    /// `animate2(x, y, z, labels, type)` from client-ts; the anim origin is
    /// threaded through the call (the TS keeps it on `Model.oX/oY/oZ`).
    fn animate2(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        labels: &[u8],
        r#type: i32,
        origin: Origin,
    ) -> Origin {
        match r#type {
            crate::dash3d::AnimTransform::ORIGIN => self.animate_origin(x, y, z, labels),
            crate::dash3d::AnimTransform::TRANSLATE => {
                self.animate_translate(x, y, z, labels, origin)
            }
            crate::dash3d::AnimTransform::ROTATE => self.animate_rotate(x, y, z, labels, origin),
            crate::dash3d::AnimTransform::SCALE => self.animate_scale(x, y, z, labels, origin),
            crate::dash3d::AnimTransform::TRANSPARENCY => {
                self.animate_transparency(x, labels, origin)
            }
            _ => origin,
        }
    }

    fn animate_origin(&mut self, x: i32, y: i32, z: i32, labels: &[u8]) -> Origin {
        let mut count = 0i32;
        let mut tx = 0i32;
        let mut ty = 0i32;
        let mut tz = 0i32;
        let label_vertices = self.label_vertices.as_deref();
        for &label in labels {
            let Some(lv) = label_vertices else { continue };
            let Some(vertices) = lv.get(label as usize).and_then(|v| v.as_deref()) else {
                continue;
            };
            for &v in vertices {
                tx += self.point_x.as_ref().expect(VERTICES)[v as usize];
                ty += self.point_y.as_ref().expect(VERTICES)[v as usize];
                tz += self.point_z.as_ref().expect(VERTICES)[v as usize];
                count += 1;
            }
        }
        if count > 0 {
            (tx / count + x, ty / count + y, tz / count + z)
        } else {
            (x, y, z)
        }
    }

    fn animate_translate(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        labels: &[u8],
        origin: Origin,
    ) -> Origin {
        for &group in labels {
            let Some(lv) = self.label_vertices.as_deref() else {
                continue;
            };
            let Some(vertices) = lv.get(group as usize).and_then(|v| v.as_deref()) else {
                continue;
            };
            for &v in vertices {
                self.point_x.as_mut().expect(VERTICES)[v as usize] += x;
                self.point_y.as_mut().expect(VERTICES)[v as usize] += y;
                self.point_z.as_mut().expect(VERTICES)[v as usize] += z;
            }
        }
        origin
    }

    fn for_each_labeled_vertex(
        &mut self,
        labels: &[u8],
        mut operation: impl FnMut(&mut [i32], &mut [i32], &mut [i32], usize),
    ) {
        let Some(lv) = self.label_vertices.as_deref() else {
            return;
        };
        let point_x = self.point_x.as_mut().expect(VERTICES);
        let point_y = self.point_y.as_mut().expect(VERTICES);
        let point_z = self.point_z.as_mut().expect(VERTICES);
        for &group in labels {
            let Some(vertices) = lv.get(group as usize).and_then(|v| v.as_deref()) else {
                continue;
            };
            for &v in vertices {
                operation(point_x, point_y, point_z, v as usize);
            }
        }
    }

    fn animate_rotate(&mut self, x: i32, y: i32, z: i32, labels: &[u8], origin: Origin) -> Origin {
        let angles = [
            ((x & 0xff) * 8) as usize,
            ((y & 0xff) * 8) as usize,
            ((z & 0xff) * 8) as usize,
        ];
        self.for_each_labeled_vertex(labels, |px, py, pz, v| {
            Self::animate_rotate_vertex(px, py, pz, v, angles, origin)
        });
        origin
    }

    fn animate_rotate_vertex(
        point_x: &mut [i32],
        point_y: &mut [i32],
        point_z: &mut [i32],
        v: usize,
        angles: [usize; 3],
        origin: Origin,
    ) {
        let (ox, oy, oz) = origin;
        point_x[v] -= ox;
        point_y[v] -= oy;
        point_z[v] -= oz;

        Self::rotate_roll(v, angles[2], point_x, point_y);
        Self::rotate_pitch(v, angles[0], point_y, point_z);
        Self::rotate_yaw(v, angles[1], point_x, point_z);

        point_x[v] += ox;
        point_y[v] += oy;
        point_z[v] += oz;
    }

    fn rotate_roll(v: usize, angle: usize, point_x: &mut [i32], point_y: &mut [i32]) {
        if angle == 0 {
            return;
        }
        let sin = crate::graphics::Pix3D::sin_table()[angle];
        let cos = crate::graphics::Pix3D::cos_table()[angle];
        let x = (point_y[v] * sin + point_x[v] * cos) >> 16;
        point_y[v] = (point_y[v] * cos - point_x[v] * sin) >> 16;
        point_x[v] = x;
    }

    fn rotate_pitch(v: usize, angle: usize, point_y: &mut [i32], point_z: &mut [i32]) {
        if angle == 0 {
            return;
        }
        let sin = crate::graphics::Pix3D::sin_table()[angle];
        let cos = crate::graphics::Pix3D::cos_table()[angle];
        let y = (point_y[v] * cos - point_z[v] * sin) >> 16;
        point_z[v] = (point_y[v] * sin + point_z[v] * cos) >> 16;
        point_y[v] = y;
    }

    fn rotate_yaw(v: usize, angle: usize, point_x: &mut [i32], point_z: &mut [i32]) {
        if angle == 0 {
            return;
        }
        let sin = crate::graphics::Pix3D::sin_table()[angle];
        let cos = crate::graphics::Pix3D::cos_table()[angle];
        let x = (point_z[v] * sin + point_x[v] * cos) >> 16;
        point_z[v] = (point_z[v] * cos - point_x[v] * sin) >> 16;
        point_x[v] = x;
    }

    fn animate_scale(&mut self, x: i32, y: i32, z: i32, labels: &[u8], origin: Origin) -> Origin {
        let scale = [x, y, z];
        self.for_each_labeled_vertex(labels, |px, py, pz, v| {
            Self::animate_scale_vertex(px, py, pz, v, scale, origin)
        });
        origin
    }

    fn animate_scale_vertex(
        point_x: &mut [i32],
        point_y: &mut [i32],
        point_z: &mut [i32],
        v: usize,
        scale: [i32; 3],
        origin: Origin,
    ) {
        let (ox, oy, oz) = origin;
        point_x[v] -= ox;
        point_y[v] -= oy;
        point_z[v] -= oz;
        point_x[v] = (point_x[v] * scale[0]) / 128;
        point_y[v] = (point_y[v] * scale[1]) / 128;
        point_z[v] = (point_z[v] * scale[2]) / 128;
        point_x[v] += ox;
        point_y[v] += oy;
        point_z[v] += oz;
    }

    fn animate_transparency(&mut self, x: i32, labels: &[u8], origin: Origin) -> Origin {
        let Some(lf) = self.label_faces.as_deref() else {
            return origin;
        };
        let Some(fa) = self.face_alpha.as_mut() else {
            return origin;
        };
        for &label in labels {
            let Some(faces) = lf.get(label as usize).and_then(|f| f.as_deref()) else {
                continue;
            };
            for &t in faces {
                let alpha = &mut fa[t as usize];
                *alpha = (*alpha + x * 8).clamp(0, 255);
            }
        }
        origin
    }
}
