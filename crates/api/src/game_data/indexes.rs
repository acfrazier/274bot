use super::*;

impl SelectedGameData {
    pub(super) fn build_indexes(&mut self) {
        self.build_item_id_index();
        self.build_fixed_food_heals_index();
        self.build_fixed_food_heal_index();
    }

    fn build_item_id_index(&mut self) {
        let max_id = self
            .items
            .iter()
            .filter_map(|item| usize::try_from(item.id).ok())
            .max();
        self.item_id_index = max_id.map_or_else(Vec::new, |max| vec![None; max + 1]);
        for (index, item) in self.items.iter().enumerate() {
            let Ok(id) = usize::try_from(item.id) else {
                continue;
            };
            if self.item_id_index[id].is_none() {
                self.item_id_index[id] = Some(index);
            }
        }
    }

    fn build_fixed_food_heals_index(&mut self) {
        self.fixed_food_heals_index.clear();
        for (index, fact) in self.consumption.iter().enumerate() {
            let name = fact.item.name.as_str();
            if self.consumption[..index]
                .iter()
                .any(|prior| prior.item.name.eq_ignore_ascii_case(name))
            {
                continue;
            }
            let mut matching = self
                .consumption
                .iter()
                .filter(|other| other.item.name.eq_ignore_ascii_case(name));
            let Some(heal) = matching.next().and_then(ConsumptionFact::fixed_hp_heal) else {
                continue;
            };
            if matching.all(|other| other.fixed_hp_heal() == Some(heal)) {
                self.fixed_food_heals_index
                    .push((fact.item.id, name.to_string(), heal));
            }
        }
    }

    fn build_fixed_food_heal_index(&mut self) {
        self.fixed_food_heal_index.clear();
        for (index, (_, name, _)) in self.fixed_food_heals_index.iter().enumerate() {
            self.fixed_food_heal_index
                .entry(ascii_fold_hash(name))
                .or_default()
                .push(index);
        }
    }
}
