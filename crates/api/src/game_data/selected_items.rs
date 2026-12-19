use super::*;

impl SelectedGameData {
    pub fn items(&self) -> &[GameItem] {
        &self.items
    }

    pub fn item_by_alias(&self, alias: &str) -> Option<&GameItem> {
        let index = *self.indexes().item_alias_index.get(alias)?;
        self.items.get(index)
    }

    /// Resolve an item key by exact alias, then by case-insensitive display
    /// name. Display-name collisions retain selected content order.
    pub fn resolve_item_name(&self, value: &str) -> Option<&GameItem> {
        if value.is_empty() {
            return None;
        }
        if let Some(item) = self.item_by_alias(value) {
            return Some(item);
        }
        self.items_by_name(value).next()
    }

    /// Iterate all items whose display name matches `value` (ASCII case-insensitive),
    /// preserving selected content order.
    pub fn items_by_name<'a, 'b>(
        &'a self,
        value: &'b str,
    ) -> impl Iterator<Item = &'a GameItem> + use<'a, 'b> {
        self.indexes()
            .item_name_index
            .get(&ascii_fold_hash(value))
            .into_iter()
            .flat_map(|indices| indices.iter())
            .filter_map(move |&index| {
                let item = self.items.get(index)?;
                item_name_matches(item, value).then_some(item)
            })
    }

    /// Generated consumption rows, including source effect and next item stage.
    pub fn consumption_facts(&self) -> &[ConsumptionFact] {
        &self.consumption
    }

    pub fn consumable(&self, alias: &str) -> Option<&ConsumptionFact> {
        let index = *self.indexes().consumption_alias_index.get(alias)?;
        self.consumption.get(index)
    }

    pub fn consumable_by_id(&self, id: i32) -> Option<&ConsumptionFact> {
        let index = *self.indexes().consumption_id_index.get(&id)?;
        self.consumption.get(index)
    }

    pub fn consume_next_stage(&self, alias: &str) -> Option<&str> {
        self.consumable(alias)?.next_stage.as_deref()
    }

    /// Generated consumption rows that are qualified as a fixed hitpoint heal.
    pub fn fixed_food_heals(&self) -> impl Iterator<Item = (&str, i32)> {
        self.indexes()
            .fixed_food_heals_index
            .iter()
            .map(|(_, name, heal)| (name.as_str(), *heal))
    }

    /// Fixed hitpoint heals joined to the selected object id for native combat.
    pub fn fixed_food_heal_items(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.indexes()
            .fixed_food_heals_index
            .iter()
            .map(|(id, _, heal)| (*id, *heal))
    }

    /// Fixed-heal food names for a settings choice list, best heal first
    /// (ties keep source order).
    pub fn fixed_food_options_best_first(&self) -> Vec<&str> {
        let mut foods: Vec<(&str, i32)> = self.fixed_food_heals().collect();
        foods.sort_by_key(|&(_, heal)| std::cmp::Reverse(heal));
        foods.into_iter().map(|(name, _)| name).collect()
    }

    pub fn fixed_food_heal(&self, name: &str) -> Option<i32> {
        let idx = self.indexes();
        idx.fixed_food_heal_index
            .get(&ascii_fold_hash(name))?
            .iter()
            .find_map(|index| {
                let (_, known, heal) = &idx.fixed_food_heals_index[*index];
                known.eq_ignore_ascii_case(name).then_some(*heal)
            })
    }

    pub fn item_by_id(&self, id: i32) -> Option<&GameItem> {
        let index = self
            .indexes()
            .item_id_index
            .get(usize::try_from(id).ok()?)
            .copied()
            .flatten()?;
        self.items.get(index)
    }

    /// Bounded slot search over generated wearpos facts. Empty query still
    /// returns only a capped page so the editor never serializes the table.
    pub fn search_slot_items(&self, slot: &str, query: &str, limit: usize) -> Vec<ItemSearchHit> {
        let Some(pos) = WornSlot::from_id(slot).map(WornSlot::wearpos) else {
            return Vec::new();
        };
        search_items(
            self.items.iter().filter(|item| {
                !item.is_certificate() && item.wear_position == pos && item.name.is_some()
            }),
            query,
            limit,
        )
    }

    /// Bounded name search for supply rows. Requires a query so the full
    /// object table is not copied into the UI.
    pub fn search_named_items(&self, query: &str, limit: usize) -> Vec<ItemSearchHit> {
        if query.trim().is_empty() {
            return Vec::new();
        }
        search_items(
            self.items
                .iter()
                .filter(|item| !item.is_certificate() && item.name.is_some()),
            query,
            limit,
        )
    }
}

fn item_name_matches(item: &GameItem, value: &str) -> bool {
    item.name
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case(value))
}
