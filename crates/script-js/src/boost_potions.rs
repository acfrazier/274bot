//! Frozen boost comparison: preserve coercion order for caller-supplied JS operands.

pub const DEFAULT_WANT: i64 = 1;
pub const BOOST_FLOOR: f64 = 0.1;

pub enum FadedOperand {
    Base,
    Effective,
    Floor,
}

pub fn boost_faded_by<C: ?Sized, E>(
    cx: &mut C,
    mut read: impl FnMut(&mut C, FadedOperand) -> Result<f64, E>,
) -> Result<bool, E> {
    let boost = read(cx, FadedOperand::Effective)? - read(cx, FadedOperand::Base)?;
    Ok(read(cx, FadedOperand::Base)? > 0.0
        && boost >= 0.0
        && boost <= read(cx, FadedOperand::Floor)? * read(cx, FadedOperand::Base)?)
}
