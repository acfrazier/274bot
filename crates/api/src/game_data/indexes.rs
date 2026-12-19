use super::*;

impl SelectedGameData {
    pub(super) fn build_indexes(&mut self) {
        self.build_item_indexes();
        self.build_consumption_indexes();
        self.build_npc_config_index();
        self.build_fixed_food_heals_index();
        self.build_fixed_food_heal_index();
    }

    fn build_item_indexes(&mut self) {
        let max_id = self
            .items
            .iter()
            .filter_map(|item| usize::try_from(item.id).ok())
            .max();
        self.item_id_index = max_id.map_or_else(Vec::new, |max| vec![None; max + 1]);
        self.item_alias_index.clear();
        self.item_alias_index.reserve(self.items.len());
        self.item_name_index.clear();
        self.item_name_index.reserve(self.items.len());
        for (index, item) in self.items.iter().enumerate() {
            if let Ok(id) = usize::try_from(item.id) {
                if self.item_id_index[id].is_none() {
                    self.item_id_index[id] = Some(index);
                }
            }
            if let Some(alias) = item.alias.as_deref() {
                self.item_alias_index
                    .entry(alias.to_owned())
                    .or_insert(index);
            }
            if let Some(name) = item.name.as_deref() {
                self.item_name_index
                    .entry(ascii_fold_hash(name))
                    .or_default()
                    .push(index);
            }
        }
    }

    fn build_consumption_indexes(&mut self) {
        self.consumption_alias_index.clear();
        self.consumption_alias_index.reserve(self.consumption.len());
        self.consumption_id_index.clear();
        self.consumption_id_index.reserve(self.consumption.len());
        for (index, fact) in self.consumption.iter().enumerate() {
            self.consumption_alias_index
                .entry(fact.item.alias.clone())
                .or_insert(index);
            self.consumption_id_index
                .entry(fact.item.id)
                .or_insert(index);
        }
    }

    fn build_npc_config_index(&mut self) {
        self.npc_config_index.clear();
        let Some(rows) = self.npc_names.as_ref().map(|facts| &facts.rows) else {
            return;
        };
        self.npc_config_index.reserve(rows.len());
        for (index, row) in rows.iter().enumerate() {
            self.npc_config_index
                .entry(row.config.clone())
                .or_insert(index);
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
