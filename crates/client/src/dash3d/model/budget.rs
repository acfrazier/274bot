use super::*;

impl Model {
    pub(super) fn byte_total_add(
        total: &mut usize,
        count: usize,
        element_size: usize,
    ) -> Option<()> {
        *total = total.checked_add(count.checked_mul(element_size)?)?;
        Some(())
    }

    fn add_optional_vec_bytes<T>(
        total: &mut usize,
        values: Option<&Vec<T>>,
        use_capacity: bool,
    ) -> Option<()> {
        if let Some(values) = values {
            let count = if use_capacity {
                values.capacity()
            } else {
                values.len()
            };
            Self::byte_total_add(total, count, std::mem::size_of::<T>())?;
        }
        Some(())
    }

    fn add_nested_vec_bytes(
        total: &mut usize,
        values: Option<&Vec<Option<Vec<i32>>>>,
        use_capacity: bool,
    ) -> Option<()> {
        let Some(values) = values else {
            return Some(());
        };
        let outer_count = if use_capacity {
            values.capacity()
        } else {
            values.len()
        };
        Self::byte_total_add(total, outer_count, std::mem::size_of::<Option<Vec<i32>>>())?;
        for inner in values.iter().flatten() {
            let inner_count = if use_capacity {
                inner.capacity()
            } else {
                inner.len()
            };
            Self::byte_total_add(total, inner_count, std::mem::size_of::<i32>())?;
        }
        Some(())
    }

    fn add_geometry_vec_bytes(&self, total: &mut usize, use_capacity: bool) -> Option<()> {
        for values in [
            &self.point_x,
            &self.point_y,
            &self.point_z,
            &self.face_vertex_a,
            &self.face_vertex_b,
            &self.face_vertex_c,
            &self.face_render_type,
            &self.face_priority,
            &self.face_alpha,
            &self.face_colour,
            &self.face_texture_p,
            &self.face_texture_m,
            &self.face_texture_n,
        ] {
            Self::add_optional_vec_bytes(total, values.as_ref(), use_capacity)?;
        }
        Some(())
    }

    fn add_label_and_normal_bytes(&self, total: &mut usize, use_capacity: bool) -> Option<()> {
        Self::add_optional_vec_bytes(total, self.vertex_label.as_ref(), use_capacity)?;
        Self::add_optional_vec_bytes(total, self.face_label.as_ref(), use_capacity)?;
        Self::add_nested_vec_bytes(total, self.label_vertices.as_ref(), use_capacity)?;
        Self::add_nested_vec_bytes(total, self.label_faces.as_ref(), use_capacity)?;
        Self::add_optional_vec_bytes(total, self.point_normal.as_ref(), use_capacity)?;
        Self::add_optional_vec_bytes(total, self.shared_point_normal.as_ref(), use_capacity)?;
        Some(())
    }

    fn add_face_appearance_bytes(&self, total: &mut usize, use_capacity: bool) -> Option<()> {
        for values in [
            &self.face_colour_a,
            &self.face_colour_b,
            &self.face_colour_c,
        ] {
            Self::add_optional_vec_bytes(total, values.as_ref(), use_capacity)?;
        }
        Some(())
    }

    pub(super) fn checked_retained_bytes(&self, use_capacity: bool) -> Option<usize> {
        let mut total = std::mem::size_of::<Self>();
        self.add_geometry_vec_bytes(&mut total, use_capacity)?;
        self.add_label_and_normal_bytes(&mut total, use_capacity)?;
        self.add_face_appearance_bytes(&mut total, use_capacity)?;
        Some(total)
    }

    /// Logical retained storage, including the Model value and every nested
    /// vector capacity. Overflow saturates so a subsequent budget request
    /// fails closed.
    pub fn retained_bytes(&self) -> usize {
        self.checked_retained_bytes(true).unwrap_or(usize::MAX)
    }

    fn shared_allocation_bytes(model_bytes: usize) -> Option<usize> {
        model_bytes.checked_add(2usize.checked_mul(std::mem::size_of::<usize>())?)
    }

    pub(crate) fn shared_bytes_for_model(model: &RenderModel) -> Option<usize> {
        Self::shared_allocation_bytes(model.retained_bytes())
    }

    fn checked_decoded_bytes(meta: &ModelMeta) -> Option<usize> {
        let points = usize::try_from(meta.num_points).ok()?;
        let faces = usize::try_from(meta.num_faces).ok()?;
        let textures = usize::try_from(meta.num_t).ok()?;
        let mut total = std::mem::size_of::<Self>();
        Self::byte_total_add(&mut total, points, 3 * std::mem::size_of::<i32>())?;
        Self::byte_total_add(&mut total, faces, 4 * std::mem::size_of::<i32>())?;
        Self::byte_total_add(&mut total, textures, 3 * std::mem::size_of::<i32>())?;
        if meta.vertex_label_offset >= 0 {
            Self::byte_total_add(&mut total, points, std::mem::size_of::<i32>())?;
        }
        if meta.face_render_type_offset >= 0 {
            Self::byte_total_add(&mut total, faces, std::mem::size_of::<i32>())?;
        }
        if meta.face_priority_offset >= 0 {
            Self::byte_total_add(&mut total, faces, std::mem::size_of::<i32>())?;
        }
        if meta.face_alpha_offset >= 0 {
            Self::byte_total_add(&mut total, faces, std::mem::size_of::<i32>())?;
        }
        if meta.face_label_offset >= 0 {
            Self::byte_total_add(&mut total, faces, std::mem::size_of::<i32>())?;
        }
        Self::shared_allocation_bytes(total)
    }

    pub(super) fn render_error_for_overflow(budget: &ByteBudget) -> RenderLimit {
        RenderLimit::new(budget.resource(), usize::MAX, budget.maximum())
    }

    pub(super) fn reserve_render_model(
        budget: &ByteBudget,
        bytes: usize,
    ) -> Result<BudgetCharge, RenderLimit> {
        budget.reserve(
            RenderModel::charged_bytes(bytes)
                .ok_or_else(|| Self::render_error_for_overflow(budget))?,
        )
    }

    /// Clone this complete model only after its nested payload has been
    /// admitted. The clone owns an independent charge.
    pub fn try_clone_for_render(&self, budget: &ByteBudget) -> Result<RenderModel, RenderLimit> {
        let bytes = self
            .checked_retained_bytes(false)
            .ok_or_else(|| Self::render_error_for_overflow(budget))?;
        let charge = Self::reserve_render_model(budget, bytes)?;
        Ok(RenderModel::charged(self.clone(), charge))
    }

    pub fn try_temp_model_for_render(budget: &ByteBudget) -> Result<RenderModel, RenderLimit> {
        let charge = Self::reserve_render_model(budget, std::mem::size_of::<Self>())?;
        Ok(RenderModel::charged(Self::temp_model(), charge))
    }
    fn add_default_vec_bytes<T>(
        bytes: &mut usize,
        values: Option<&Vec<T>>,
        default_len: usize,
    ) -> Option<()> {
        let len = values.map_or(default_len, Vec::len);
        Self::byte_total_add(bytes, len, std::mem::size_of::<T>())
    }

    fn checked_copy_for_anim_bytes(src: &Self) -> Option<usize> {
        let mut bytes = std::mem::size_of::<Self>();
        for values in [&src.point_x, &src.point_y, &src.point_z, &src.face_colour] {
            Self::add_default_vec_bytes(&mut bytes, values.as_ref(), 0)?;
        }
        Self::add_default_vec_bytes(
            &mut bytes,
            src.face_alpha.as_ref(),
            usize::try_from(src.num_faces).ok()?,
        )?;
        for values in [
            &src.vertex_label,
            &src.face_label,
            &src.face_render_type,
            &src.face_vertex_a,
            &src.face_vertex_b,
            &src.face_vertex_c,
            &src.face_priority,
            &src.face_texture_p,
            &src.face_texture_m,
            &src.face_texture_n,
        ] {
            Self::add_optional_vec_bytes(&mut bytes, values.as_ref(), false)?;
        }
        Some(bytes)
    }

    pub fn try_copy_for_anim(
        src: &Model,
        flags: AnimCopyFlags,
        budget: &ByteBudget,
    ) -> Result<RenderModel, RenderLimit> {
        let bytes = Self::checked_copy_for_anim_bytes(src)
            .ok_or_else(|| Self::render_error_for_overflow(budget))?;
        let charge = Self::reserve_render_model(budget, bytes)?;
        let copied = Self::copy_for_anim(src, flags);
        Ok(RenderModel::charged(copied, charge))
    }

    fn checked_hill_skew_copy_bytes(src: &Self, copy_faces: bool) -> Option<usize> {
        let mut bytes = std::mem::size_of::<Self>();
        Self::add_optional_vec_bytes(&mut bytes, src.point_y.as_ref(), false)?;
        for values in [&src.point_x, &src.point_z] {
            Self::add_optional_vec_bytes(&mut bytes, values.as_ref(), false)?;
        }
        if copy_faces {
            for values in [&src.face_colour_a, &src.face_colour_b, &src.face_colour_c] {
                Self::add_default_vec_bytes(&mut bytes, values.as_ref(), 0)?;
            }
            Self::add_default_vec_bytes(
                &mut bytes,
                src.face_render_type.as_ref(),
                usize::try_from(src.num_faces).ok()?,
            )?;
            Self::add_default_vec_bytes(
                &mut bytes,
                src.point_normal.as_ref(),
                usize::try_from(src.num_points).ok()?,
            )?;
            Self::add_optional_vec_bytes(&mut bytes, src.shared_point_normal.as_ref(), false)?;
        } else {
            for values in [
                &src.face_colour_a,
                &src.face_colour_b,
                &src.face_colour_c,
                &src.face_render_type,
            ] {
                Self::add_optional_vec_bytes(&mut bytes, values.as_ref(), false)?;
            }
        }
        for values in [
            &src.face_colour,
            &src.face_alpha,
            &src.face_priority,
            &src.face_vertex_a,
            &src.face_vertex_b,
            &src.face_vertex_c,
            &src.face_texture_p,
            &src.face_texture_m,
            &src.face_texture_n,
        ] {
            Self::add_optional_vec_bytes(&mut bytes, values.as_ref(), false)?;
        }
        Some(bytes)
    }

    pub fn try_hill_skew_copy(
        src: &Model,
        flags: HillSkewCopyFlags,
        budget: &ByteBudget,
    ) -> Result<RenderModel, RenderLimit> {
        let bytes = Self::checked_hill_skew_copy_bytes(src, flags.copy_faces)
            .ok_or_else(|| Self::render_error_for_overflow(budget))?;
        let charge = Self::reserve_render_model(budget, bytes)?;
        let copied = Self::hill_skew_copy(src, flags);
        Ok(RenderModel::charged(copied, charge))
    }

    pub(super) fn checked_set_bytes(src: &Self) -> Option<usize> {
        let mut bytes = std::mem::size_of::<Self>();
        for values in [
            &src.point_x,
            &src.point_y,
            &src.point_z,
            &src.face_render_type,
            &src.face_colour,
            &src.face_priority,
            &src.face_vertex_a,
            &src.face_vertex_b,
            &src.face_vertex_c,
            &src.face_colour_a,
            &src.face_colour_b,
            &src.face_colour_c,
            &src.face_texture_p,
            &src.face_texture_m,
            &src.face_texture_n,
        ] {
            Self::add_optional_vec_bytes(&mut bytes, values.as_ref(), false)?;
        }
        Self::add_default_vec_bytes(
            &mut bytes,
            src.face_alpha.as_ref(),
            usize::try_from(src.num_faces).ok()?,
        )?;
        Self::add_nested_vec_bytes(&mut bytes, src.label_faces.as_ref(), false)?;
        Self::add_nested_vec_bytes(&mut bytes, src.label_vertices.as_ref(), false)?;
        Some(bytes)
    }

    fn promote_shared_model(
        shared_store: &mut GeometryStore,
        id: i32,
        model: Arc<RenderModel>,
        budget: &ByteBudget,
    ) -> Result<Option<Arc<RenderModel>>, RenderLimit> {
        crate::render::store::prepare_render_model_slot(shared_store, budget, id, Some(&model))?;
        if model.has_render_charge_for(budget) {
            crate::render::store::track_render_model(id, &model);
            return Ok(Some(model));
        }
        if matches!(model.as_ref(), RenderModel::Charged { .. }) {
            return Err(Self::render_error_for_overflow(budget));
        }
        let bytes = model
            .checked_retained_bytes(false)
            .and_then(RenderModel::charged_bytes)
            .and_then(Self::shared_allocation_bytes)
            .ok_or_else(|| Self::render_error_for_overflow(budget))?;
        let charge = crate::render::store::reserve_shared_bytes(shared_store, budget, bytes)?;
        let charged = Arc::new(RenderModel::charged(
            model.as_ref().as_ref().clone(),
            charge,
        ));
        shared_store.replace_model(id, charged.clone());
        crate::render::store::track_render_model(id, &charged);
        Ok(Some(charged))
    }

    fn decoded_render_bytes(id: i32, budget: &ByteBudget) -> Result<Option<usize>, RenderLimit> {
        let metadata = store().lock().unwrap_or_else(|error| error.into_inner());
        let Some(meta) = metadata.meta.get(id as usize).and_then(Option::as_ref) else {
            return Ok(None);
        };
        if meta.src.is_none() {
            return Ok(None);
        }
        let bytes = Self::checked_decoded_bytes(meta)
            .and_then(RenderModel::charged_bytes)
            .ok_or_else(|| Self::render_error_for_overflow(budget))?;
        Ok(Some(bytes))
    }

    fn decode_shared_model(
        shared_store: &mut GeometryStore,
        id: i32,
        estimated: usize,
        budget: &ByteBudget,
    ) -> Result<Option<Arc<RenderModel>>, RenderLimit> {
        crate::render::store::prepare_render_model_slot(shared_store, budget, id, None)?;
        let charge = crate::render::store::reserve_shared_bytes(shared_store, budget, estimated)?;
        let Some(model) = Self::load_raw_with_charge(id, charge) else {
            return Ok(None);
        };
        let shared = shared_store.publish_model(id, model);
        crate::render::store::track_render_model(id, &shared);
        Ok(Some(shared))
    }

    /// Load a shared decoded model under a byte ceiling. Decoding is charged
    /// from metadata before any geometry allocation; only store-only entries
    /// are eligible for LRU eviction.
    pub fn try_load_shared_for_render(
        id: i32,
        budget: &ByteBudget,
    ) -> Result<Option<Arc<RenderModel>>, RenderLimit> {
        let mut shared_store = GeometryStore::instance()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(model) = shared_store.find_model(id) {
            return Self::promote_shared_model(&mut shared_store, id, model, budget);
        }
        let Some(estimated) = Self::decoded_render_bytes(id, budget)? else {
            return Ok(None);
        };
        Self::decode_shared_model(&mut shared_store, id, estimated, budget)
    }

    /// Load an independently owned render model, charging both the process
    /// shared decode and this caller's clone. A scoped budget separates the
    /// two owners; an unscoped explicit call uses the supplied budget for both.
    pub fn try_load_for_render(
        id: i32,
        budget: &ByteBudget,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        let shared_budget = RenderBudget::current_resource(RenderResource::SharedModels)
            .unwrap_or_else(|| budget.clone());
        let Some(shared) = Self::try_load_shared_for_render(id, &shared_budget)? else {
            return Ok(None);
        };
        Self::try_clone_for_render(&shared, budget).map(Some)
    }

    fn load_raw_with_charge(id: i32, charge: BudgetCharge) -> Option<RenderModel> {
        let mut state = store().lock().unwrap_or_else(|error| error.into_inner());
        let has_source = state
            .meta
            .get(id as usize)
            .and_then(Option::as_ref)
            .and_then(|meta| meta.src.as_ref())
            .is_some();
        if !has_source {
            return None;
        }
        state.loaded += 1;
        let meta = state.meta.get(id as usize)?.as_ref()?;
        Some(RenderModel::charged(Self::decode(meta), charge))
    }
}
