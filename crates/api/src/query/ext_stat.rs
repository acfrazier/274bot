use super::view_item::{StatQueryView, VarpQueryView};
use super::{normalized, Query};

/// Stat filters (the m8aq `StatQuery`).
pub trait StatQueryExt<'a, T> {
    fn with_name(&mut self, names: &[&str]) -> &mut Self;
    fn with_index(&mut self, indexes: &[i32]) -> &mut Self;
    fn with_effective(&mut self, levels: &[i32]) -> &mut Self;
    fn effective_at_least(&mut self, level: i32) -> &mut Self;
    fn effective_at_most(&mut self, level: i32) -> &mut Self;
    fn with_base(&mut self, levels: &[i32]) -> &mut Self;
    fn base_at_least(&mut self, level: i32) -> &mut Self;
    fn base_at_most(&mut self, level: i32) -> &mut Self;
    fn with_experience(&mut self, experience: &[i32]) -> &mut Self;
    fn experience_at_least(&mut self, experience: i32) -> &mut Self;
    fn experience_at_most(&mut self, experience: i32) -> &mut Self;
    fn boosted(&mut self) -> &mut Self;
    fn drained(&mut self) -> &mut Self;
    fn unchanged(&mut self) -> &mut Self;
    fn used(&mut self) -> &mut Self;
}

impl<'a, T: StatQueryView> StatQueryExt<'a, T> for Query<'a, T> {
    fn with_name(&mut self, names: &[&str]) -> &mut Self {
        let wanted: Vec<String> = names.iter().map(|n| normalized(n)).collect();
        self.where_(move |v: &T| !wanted.is_empty() && wanted.contains(&normalized(v.view_name())))
    }

    fn with_index(&mut self, indexes: &[i32]) -> &mut Self {
        let indexes: Vec<i32> = indexes.to_vec();
        self.where_(move |v: &T| indexes.contains(&v.view_index()))
    }

    fn with_effective(&mut self, levels: &[i32]) -> &mut Self {
        let levels: Vec<i32> = levels.to_vec();
        self.where_(move |v: &T| levels.contains(&v.view_effective()))
    }

    fn effective_at_least(&mut self, level: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_effective() >= level)
    }

    fn effective_at_most(&mut self, level: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_effective() <= level)
    }

    fn with_base(&mut self, levels: &[i32]) -> &mut Self {
        let levels: Vec<i32> = levels.to_vec();
        self.where_(move |v: &T| levels.contains(&v.view_base()))
    }

    fn base_at_least(&mut self, level: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_base() >= level)
    }

    fn base_at_most(&mut self, level: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_base() <= level)
    }

    fn with_experience(&mut self, experience: &[i32]) -> &mut Self {
        let experience: Vec<i32> = experience.to_vec();
        self.where_(move |v: &T| experience.contains(&v.view_xp()))
    }

    fn experience_at_least(&mut self, experience: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_xp() >= experience)
    }

    fn experience_at_most(&mut self, experience: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_xp() <= experience)
    }

    fn boosted(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_effective() > v.view_base())
    }

    fn drained(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_effective() < v.view_base())
    }

    fn unchanged(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_effective() == v.view_base())
    }

    fn used(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_used())
    }
}

/// Varp filters (the m8aq `VarpQuery`).
pub trait VarpQueryExt<'a, T> {
    fn with_index(&mut self, indexes: &[i32]) -> &mut Self;
    fn with_value(&mut self, values: &[i32]) -> &mut Self;
    fn zero(&mut self) -> &mut Self;
    fn non_zero(&mut self) -> &mut Self;
    fn value_at_least(&mut self, value: i32) -> &mut Self;
    fn value_at_most(&mut self, value: i32) -> &mut Self;
}

impl<'a, T: VarpQueryView> VarpQueryExt<'a, T> for Query<'a, T> {
    fn with_index(&mut self, indexes: &[i32]) -> &mut Self {
        let indexes: Vec<i32> = indexes.to_vec();
        self.where_(move |v: &T| indexes.contains(&v.view_index()))
    }

    fn with_value(&mut self, values: &[i32]) -> &mut Self {
        let values: Vec<i32> = values.to_vec();
        self.where_(move |v: &T| values.contains(&v.view_value()))
    }

    fn zero(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_value() == 0)
    }

    fn non_zero(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_value() != 0)
    }

    fn value_at_least(&mut self, value: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_value() >= value)
    }

    fn value_at_most(&mut self, value: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_value() <= value)
    }
}
