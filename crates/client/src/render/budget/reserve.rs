use std::collections::{TryReserveError, VecDeque};

use super::{BudgetCharge, ByteBudget, RenderLimit};

trait BudgetedSeq<T> {
    fn seq_len(&self) -> usize;
    fn seq_capacity(&self) -> usize;
    fn seq_try_reserve_exact(&mut self, additional: usize) -> Result<(), TryReserveError>;
    fn seq_new() -> Self;
    fn seq_append(&mut self, other: &mut Self);
}

impl<T> BudgetedSeq<T> for Vec<T> {
    fn seq_len(&self) -> usize {
        self.len()
    }

    fn seq_capacity(&self) -> usize {
        self.capacity()
    }

    fn seq_try_reserve_exact(&mut self, additional: usize) -> Result<(), TryReserveError> {
        self.try_reserve_exact(additional)
    }

    fn seq_new() -> Self {
        Self::new()
    }

    fn seq_append(&mut self, other: &mut Self) {
        self.append(other);
    }
}

impl<T> BudgetedSeq<T> for VecDeque<T> {
    fn seq_len(&self) -> usize {
        self.len()
    }

    fn seq_capacity(&self) -> usize {
        self.capacity()
    }

    fn seq_try_reserve_exact(&mut self, additional: usize) -> Result<(), TryReserveError> {
        self.try_reserve_exact(additional)
    }

    fn seq_new() -> Self {
        Self::new()
    }

    fn seq_append(&mut self, other: &mut Self) {
        self.append(other);
    }
}

fn unrepresentable_limit(budget: &ByteBudget) -> RenderLimit {
    RenderLimit::new(budget.resource(), usize::MAX, budget.maximum())
}

fn reserve_replacement(
    budget: &ByteBudget,
    required_len: usize,
    current_capacity: usize,
    element_size: usize,
) -> Result<(usize, BudgetCharge), RenderLimit> {
    let required_bytes = required_len
        .checked_mul(element_size)
        .ok_or_else(|| unrepresentable_limit(budget))?;
    let available_bytes = budget.maximum().saturating_sub(budget.live());
    let affordable_capacity = available_bytes / element_size;
    let geometric_capacity = current_capacity.max(1).saturating_mul(2).max(required_len);
    let candidate_capacity = geometric_capacity
        .min(affordable_capacity)
        .max(required_len);
    let candidate_bytes = candidate_capacity.checked_mul(element_size);
    match candidate_bytes {
        Some(bytes) => match budget.reserve(bytes) {
            Ok(charge) => Ok((candidate_capacity, charge)),
            Err(_) if candidate_capacity > required_len => {
                Ok((required_len, budget.reserve(required_bytes)?))
            }
            Err(error) => Err(error),
        },
        None if candidate_capacity > required_len => {
            Ok((required_len, budget.reserve(required_bytes)?))
        }
        None => Err(unrepresentable_limit(budget)),
    }
}

fn sync_existing_charge(
    charge: &mut Option<BudgetCharge>,
    budget: &ByteBudget,
    old_bytes: usize,
) -> Result<(), RenderLimit> {
    match charge.as_mut() {
        Some(existing) if !existing.belongs_to(budget) => Err(unrepresentable_limit(budget)),
        Some(existing) => existing.resize(old_bytes),
        None => {
            *charge = Some(budget.reserve(old_bytes)?);
            Ok(())
        }
    }
}

fn allocate_replacement<T, C: BudgetedSeq<T>>(
    budget: &ByteBudget,
    target_capacity: usize,
    element_size: usize,
    new_charge: &mut BudgetCharge,
) -> Result<C, RenderLimit> {
    let mut replacement = C::seq_new();
    replacement
        .seq_try_reserve_exact(target_capacity)
        .map_err(|_| unrepresentable_limit(budget))?;
    if replacement.seq_capacity() < target_capacity {
        return Err(unrepresentable_limit(budget));
    }
    let replacement_bytes = replacement
        .seq_capacity()
        .checked_mul(element_size)
        .ok_or_else(|| unrepresentable_limit(budget))?;
    new_charge.resize(replacement_bytes)?;
    Ok(replacement)
}

fn reserve_scoped<T, C: BudgetedSeq<T>>(
    values: &mut C,
    additional: usize,
    charge: &mut Option<BudgetCharge>,
    budget: &ByteBudget,
) -> Result<(), RenderLimit> {
    let required_len = values
        .seq_len()
        .checked_add(additional)
        .ok_or_else(|| unrepresentable_limit(budget))?;
    let element_size = std::mem::size_of::<T>();
    let old_bytes = values
        .seq_capacity()
        .checked_mul(element_size)
        .ok_or_else(|| unrepresentable_limit(budget))?;
    sync_existing_charge(charge, budget, old_bytes)?;

    if required_len <= values.seq_capacity() {
        return Ok(());
    }
    if element_size == 0 {
        return values
            .seq_try_reserve_exact(additional)
            .map_err(|_| unrepresentable_limit(budget));
    }

    let (target_capacity, mut new_charge) =
        reserve_replacement(budget, required_len, values.seq_capacity(), element_size)?;
    let mut replacement =
        allocate_replacement::<T, C>(budget, target_capacity, element_size, &mut new_charge)?;
    replacement.seq_append(values);
    let old_values = std::mem::replace(values, replacement);
    drop(old_values);
    let old_charge = charge.replace(new_charge);
    drop(old_charge);
    Ok(())
}

fn reserve_vec_unscoped<T>(values: &mut Vec<T>, additional: usize) {
    let Some(required_len) = values.len().checked_add(additional) else {
        values.reserve(additional);
        return;
    };
    if required_len <= values.capacity() {
        return;
    }
    let target_capacity = required_len
        .checked_next_power_of_two()
        .unwrap_or(required_len);
    let additional = target_capacity - values.len();
    if values.capacity() == 0 {
        // Keep Vec's initial minimum allocation for small element types.
        values.reserve(additional);
    } else {
        values.reserve_exact(additional);
    }
}

/// Ensure vector capacity while keeping its charged allocation paired with
/// the vector. Scoped growth admits old and replacement capacity together.
pub(crate) fn reserve_vec<T>(
    values: &mut Vec<T>,
    additional: usize,
    charge: &mut Option<BudgetCharge>,
    budget: Option<&ByteBudget>,
) -> Result<(), RenderLimit> {
    match budget {
        Some(budget) => reserve_scoped(values, additional, charge, budget),
        None => {
            reserve_vec_unscoped(values, additional);
            Ok(())
        }
    }
}

/// Ensure deque capacity while keeping its charged allocation paired with
/// the deque. Scoped growth admits old and replacement capacity together.
pub(crate) fn reserve_deque<T>(
    values: &mut VecDeque<T>,
    additional: usize,
    charge: &mut Option<BudgetCharge>,
    budget: Option<&ByteBudget>,
) -> Result<(), RenderLimit> {
    match budget {
        Some(budget) => reserve_scoped(values, additional, charge, budget),
        None => {
            values.reserve(additional);
            Ok(())
        }
    }
}
