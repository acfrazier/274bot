//! Split from the monolithic router; see [`super`] for the module docs.
use super::outcome::SearchCursorError;
use super::sync::sort_unstable_by_cooperative;

pub(crate) struct IndexedZoneGoal {
    pub(crate) key: Vec<u16>,
    pub(crate) index: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FirstZoneIndexWidth {
    Compact,
    Native,
}

pub(crate) fn first_zone_index_width(
    target_count: usize,
    max_zones_per_tile: usize,
) -> FirstZoneIndexWidth {
    let largest_target_index = target_count.saturating_sub(1);
    let max_zone_key_count = target_count.checked_mul(max_zones_per_tile);
    if usize::BITS >= u32::BITS
        && u32::try_from(largest_target_index).is_ok()
        && max_zone_key_count.is_some_and(|count| u32::try_from(count).is_ok())
    {
        FirstZoneIndexWidth::Compact
    } else {
        FirstZoneIndexWidth::Native
    }
}

pub(crate) trait FirstZoneWord: Copy {
    fn from_usize(value: usize) -> Option<Self>;
    fn into_usize(self) -> usize;
}

impl FirstZoneWord for u32 {
    fn from_usize(value: usize) -> Option<Self> {
        u32::try_from(value).ok()
    }

    fn into_usize(self) -> usize {
        usize::try_from(self).expect("compact first-zone word fits usize")
    }
}

impl FirstZoneWord for usize {
    fn from_usize(value: usize) -> Option<Self> {
        Some(value)
    }

    fn into_usize(self) -> usize {
        self
    }
}

pub(crate) struct FirstZonePartitionData<I> {
    indices: Vec<I>,
    key_offsets: Vec<I>,
}

impl<I: FirstZoneWord> FirstZonePartitionData<I> {
    pub(crate) fn try_new(
        index_capacity: usize,
        offset_capacity: usize,
    ) -> Result<Self, SearchCursorError> {
        let mut indices = Vec::new();
        indices
            .try_reserve_exact(index_capacity)
            .map_err(|_| SearchCursorError::Allocation)?;
        let mut key_offsets = Vec::new();
        key_offsets
            .try_reserve_exact(offset_capacity)
            .map_err(|_| SearchCursorError::Allocation)?;
        key_offsets.push(I::from_usize(0).ok_or(SearchCursorError::ResultNotRepresentable)?);
        Ok(Self {
            indices,
            key_offsets,
        })
    }

    pub(crate) fn push_index(&mut self, index: usize) -> Result<(), SearchCursorError> {
        self.indices
            .push(I::from_usize(index).ok_or(SearchCursorError::ResultNotRepresentable)?);
        Ok(())
    }

    pub(crate) fn push_key_offset(&mut self, offset: usize) -> Result<(), SearchCursorError> {
        self.key_offsets
            .push(I::from_usize(offset).ok_or(SearchCursorError::ResultNotRepresentable)?);
        Ok(())
    }

    pub(crate) fn target_index_at(&self, position: usize) -> Result<usize, SearchCursorError> {
        self.indices
            .get(position)
            .copied()
            .map(|word| word.into_usize())
            .ok_or(SearchCursorError::ResultNotRepresentable)
    }

    pub(crate) fn target_key_range(
        &self,
        target_index: usize,
    ) -> Result<std::ops::Range<usize>, SearchCursorError> {
        let next_index = target_index
            .checked_add(1)
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
        let start = self
            .key_offsets
            .get(target_index)
            .copied()
            .map(|word| word.into_usize())
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
        let end = self
            .key_offsets
            .get(next_index)
            .copied()
            .map(|word| word.into_usize())
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
        if start > end {
            return Err(SearchCursorError::ResultNotRepresentable);
        }
        Ok(start..end)
    }

    pub(crate) fn len(&self) -> usize {
        self.indices.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    pub(crate) async fn sort_by_key(&mut self, keys: &[u16]) {
        let key_offsets = &self.key_offsets;
        sort_unstable_by_cooperative(&mut self.indices, |left, right| {
            zone_partition_key_cmp(key_offsets, keys, *left, *right)
        })
        .await;
    }
}

/// Order two partition indices by their key slices, tie-breaking on the
/// original index so the sort is stable in effect.
fn zone_partition_key_cmp<I: FirstZoneWord>(
    key_offsets: &[I],
    keys: &[u16],
    left: I,
    right: I,
) -> std::cmp::Ordering {
    let left_index = left.into_usize();
    let right_index = right.into_usize();
    let left_start = key_offsets[left_index].into_usize();
    let left_end = key_offsets[left_index + 1].into_usize();
    let right_start = key_offsets[right_index].into_usize();
    let right_end = key_offsets[right_index + 1].into_usize();
    keys[left_start..left_end]
        .cmp(&keys[right_start..right_end])
        .then_with(|| left_index.cmp(&right_index))
}

pub(crate) enum FirstZonePartitions {
    Compact(FirstZonePartitionData<u32>),
    Native(FirstZonePartitionData<usize>),
}

impl FirstZonePartitions {
    pub(crate) fn try_new(
        width: FirstZoneIndexWidth,
        index_capacity: usize,
        offset_capacity: usize,
    ) -> Result<Self, SearchCursorError> {
        match width {
            FirstZoneIndexWidth::Compact => Ok(Self::Compact(FirstZonePartitionData::try_new(
                index_capacity,
                offset_capacity,
            )?)),
            FirstZoneIndexWidth::Native => Ok(Self::Native(FirstZonePartitionData::try_new(
                index_capacity,
                offset_capacity,
            )?)),
        }
    }

    pub(crate) fn push_index(&mut self, index: usize) -> Result<(), SearchCursorError> {
        match self {
            Self::Compact(data) => data.push_index(index),
            Self::Native(data) => data.push_index(index),
        }
    }

    pub(crate) fn push_key_offset(&mut self, offset: usize) -> Result<(), SearchCursorError> {
        match self {
            Self::Compact(data) => data.push_key_offset(offset),
            Self::Native(data) => data.push_key_offset(offset),
        }
    }

    pub(crate) fn target_index_at(&self, position: usize) -> Result<usize, SearchCursorError> {
        match self {
            Self::Compact(data) => data.target_index_at(position),
            Self::Native(data) => data.target_index_at(position),
        }
    }

    pub(crate) fn target_key_range(
        &self,
        target_index: usize,
    ) -> Result<std::ops::Range<usize>, SearchCursorError> {
        match self {
            Self::Compact(data) => data.target_key_range(target_index),
            Self::Native(data) => data.target_key_range(target_index),
        }
    }

    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Compact(data) => data.len(),
            Self::Native(data) => data.len(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        match self {
            Self::Compact(data) => data.is_empty(),
            Self::Native(data) => data.is_empty(),
        }
    }

    pub(crate) async fn sort_by_key(&mut self, keys: &[u16]) {
        match self {
            Self::Compact(data) => data.sort_by_key(keys).await,
            Self::Native(data) => data.sort_by_key(keys).await,
        }
    }
}
