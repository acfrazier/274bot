use super::*;

#[derive(Debug, Default)]
pub(super) struct SelectedGameDataIndexes {
    pub(super) item_id_index: Vec<Option<usize>>,
    pub(super) item_alias_index: HashMap<String, usize>,
    pub(super) item_name_index: HashMap<u64, Vec<usize>>,
    pub(super) consumption_alias_index: HashMap<String, usize>,
    pub(super) consumption_id_index: HashMap<i32, usize>,
    pub(super) npc_config_index: HashMap<String, usize>,
    pub(super) fixed_food_heals_index: Vec<(i32, String, i32)>,
    pub(super) fixed_food_heal_index: HashMap<u64, Vec<usize>>,
}

impl SelectedGameData {
    #[inline]
    pub(super) fn indexes(&self) -> &SelectedGameDataIndexes {
        self.indexes.get_or_init(|| self.compute_indexes())
    }

    fn compute_indexes(&self) -> SelectedGameDataIndexes {
        let mut idx = SelectedGameDataIndexes::default();
        self.fill_item_indexes(&mut idx);
        self.fill_consumption_indexes(&mut idx);
        self.fill_npc_config_index(&mut idx);
        self.fill_fixed_food_heals_index(&mut idx);
        fill_fixed_food_heal_index(&mut idx);
        idx
    }

    fn fill_item_indexes(&self, idx: &mut SelectedGameDataIndexes) {
        let max_id = self
            .items
            .iter()
            .filter_map(|item| usize::try_from(item.id).ok())
            .max();
        idx.item_id_index = max_id.map_or_else(Vec::new, |max| vec![None; max + 1]);
        idx.item_alias_index.reserve(self.items.len());
        idx.item_name_index.reserve(self.items.len());
        for (index, item) in self.items.iter().enumerate() {
            if let Ok(id) = usize::try_from(item.id) {
                if idx.item_id_index[id].is_none() {
                    idx.item_id_index[id] = Some(index);
                }
            }
            if let Some(alias) = item.alias.as_deref() {
                idx.item_alias_index
                    .entry(alias.to_owned())
                    .or_insert(index);
            }
            if let Some(name) = item.name.as_deref() {
                idx.item_name_index
                    .entry(ascii_fold_hash(name))
                    .or_default()
                    .push(index);
            }
        }
    }

    fn fill_consumption_indexes(&self, idx: &mut SelectedGameDataIndexes) {
        idx.consumption_alias_index.reserve(self.consumption.len());
        idx.consumption_id_index.reserve(self.consumption.len());
        for (index, fact) in self.consumption.iter().enumerate() {
            idx.consumption_alias_index
                .entry(fact.item.alias.clone())
                .or_insert(index);
            idx.consumption_id_index
                .entry(fact.item.id)
                .or_insert(index);
        }
    }

    fn fill_npc_config_index(&self, idx: &mut SelectedGameDataIndexes) {
        let Some(rows) = self.npc_names.as_ref().map(|facts| &facts.rows) else {
            return;
        };
        idx.npc_config_index.reserve(rows.len());
        for (index, row) in rows.iter().enumerate() {
            idx.npc_config_index
                .entry(row.config.clone())
                .or_insert(index);
        }
    }

    fn fill_fixed_food_heals_index(&self, idx: &mut SelectedGameDataIndexes) {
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
                idx.fixed_food_heals_index
                    .push((fact.item.id, name.to_string(), heal));
            }
        }
    }
}

fn fill_fixed_food_heal_index(idx: &mut SelectedGameDataIndexes) {
    for (index, (_, name, _)) in idx.fixed_food_heals_index.iter().enumerate() {
        idx.fixed_food_heal_index
            .entry(ascii_fold_hash(name))
            .or_default()
            .push(index);
    }
}
