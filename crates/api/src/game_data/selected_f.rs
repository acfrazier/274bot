use super::*;

impl SelectedGameData {
    /// One generated gather option by skill and selectable key or legacy alias
    /// (both trimmed, ASCII case-insensitive). Used by prepare to resolve a
    /// setting value to its method group.
    pub fn gather_option(&self, skill: &str, key: &str) -> Option<&GatherResourceOption> {
        let skill = skill.trim();
        let key = key.trim();
        self.gather_resources
            .iter()
            .find(|row| gather_row_matches(row, skill, key))
    }

    /// Named sites in generator order, without decoding the gathering family.
    pub fn gather_sites(&self) -> &[GatherSiteOption] {
        &self.gather_sites
    }

    pub fn gather_sites_for<'a>(
        &'a self,
        skill: &'a str,
    ) -> impl Iterator<Item = &'a GatherSiteOption> {
        let wanted = skill.trim();
        self.gather_sites
            .iter()
            .filter(move |row| row.skill.eq_ignore_ascii_case(wanted))
    }

    pub fn gather_site(&self, skill: &str, id: &str) -> Option<&GatherSiteOption> {
        let skill = skill.trim();
        let id = id.trim();
        self.gather_sites
            .iter()
            .find(|row| row.skill.eq_ignore_ascii_case(skill) && row.id.eq_ignore_ascii_case(id))
    }

    pub fn herb_by_key(&self, key: &str) -> Option<&HerbFact> {
        let wanted = key.trim().to_ascii_lowercase();
        self.herbs
            .iter()
            .find(|herb| herb.key.eq_ignore_ascii_case(&wanted))
    }

    pub fn teleport(&self, name: &str) -> Option<&TeleportSpell> {
        let wanted = teleport_key(name);
        if wanted.is_empty() {
            return None;
        }
        self.teleports
            .iter()
            .find(|spell| teleport_spell_matches(spell, &wanted))
    }

    /// Every non-combat, non-teleport spellbook row.
    pub fn utility_spells(&self) -> &[UtilitySpell] {
        &self.utility_spells
    }

    /// The spellbook entry a `cast` step names: a teleport (by
    /// [`Self::teleport`]'s keys), a utility spell, or a combat spell, each by
    /// display name, `spell` constant or dbrow name, ignoring case. A teleport
    /// without a control is not castable.
    pub fn cast_spell(&self, name: &str) -> Option<CastSpell<'_>> {
        let wanted = name.trim();
        const NO_WORN: Option<crate::spell_requirements::WornNeed<'static>> = None;
        if wanted.is_empty() {
            return None;
        }
        if let Some(row) = self.utility_spells.iter().find(|row| {
            row.name.eq_ignore_ascii_case(wanted)
                || row.spell.eq_ignore_ascii_case(wanted)
                || row.source_row.eq_ignore_ascii_case(wanted)
        }) {
            return Some(CastSpell {
                name: &row.name,
                source_row: &row.source_row,
                component_id: row.component_id,
                level: row.level,
                members: row.members,
                runes: &row.runes,
                aims: &row.targets,
                worn: NO_WORN,
            });
        }
        if let Some(row) = self
            .teleport(wanted)
            .or_else(|| self.teleport_by_source(wanted))
        {
            return Some(CastSpell {
                name: &row.name,
                source_row: &row.source_row,
                component_id: row.component_id,
                level: row.level,
                members: row.members,
                runes: &row.runes,
                aims: &[],
                worn: NO_WORN,
            });
        }
        let combat = self
            .spells
            .iter()
            .find(|row| combat_spell_row_matches(row, wanted))?;
        Some(self.combat_cast_spell(combat))
    }

    fn teleport_by_source(&self, wanted: &str) -> Option<&TeleportSpell> {
        self.teleports
            .iter()
            .find(|row| row.available() && row.source_row.eq_ignore_ascii_case(wanted))
    }

    /// The cast view of one combat spell row, with its worn requirement
    /// resolved against the selected items.
    pub fn combat_cast_spell<'a>(&'a self, spell: &'a SpellFact) -> CastSpell<'a> {
        const NPC_ONLY: &[CastAim] = &[CastAim::Npc];
        CastSpell {
            name: &spell.name,
            source_row: &spell.source_row,
            component_id: spell.component_id,
            level: spell.level,
            members: spell.members,
            runes: &spell.runes,
            aims: NPC_ONLY,
            worn: spell
                .wornrequired
                .as_deref()
                .map(|alias| self.worn_need_for(alias, spell)),
        }
    }

    fn worn_need_for<'s>(
        &self,
        alias: &str,
        spell: &'s SpellFact,
    ) -> crate::spell_requirements::WornNeed<'s> {
        crate::spell_requirements::WornNeed {
            item_id: self.item_by_alias(alias).map_or(-1, |item| item.id),
            message: spell.worn_reqmessage.as_deref(),
        }
    }

    /// The spellbook entry whose magic-tab button is `component_id` (a
    /// teleport, utility or combat spell), for callers that hold the posted
    /// button and not the spell's name.
    pub fn cast_spell_by_component(&self, component_id: i32) -> Option<CastSpell<'_>> {
        if component_id < 0 {
            return None;
        }
        if let Some(hit) = self
            .utility_spells
            .iter()
            .find(|row| row.component_id == component_id)
            .and_then(|row| self.cast_spell(&row.source_row))
        {
            return Some(hit);
        }
        if let Some(hit) = self
            .teleports
            .iter()
            .find(|row| row.available() && row.component_id == component_id)
            .and_then(|row| self.cast_spell(&row.source_row))
        {
            return Some(hit);
        }
        self.spells
            .iter()
            .find(|row| row.component_id == component_id)
            .map(|row| self.combat_cast_spell(row))
    }

    pub fn spell(&self, name: &str) -> Option<&SpellFact> {
        self.spells
            .iter()
            .find(|spell| spell.name.eq_ignore_ascii_case(name.trim()))
    }

    /// Staff display name → rune display names it provides.
    pub fn staff_runes_table(&self) -> Vec<(&str, Vec<&str>)> {
        self.staves
            .iter()
            .map(|staff| staff_rune_pair(staff))
            .collect()
    }

    fn provided_runes(&self, wielded: &[impl AsRef<str>]) -> HashSet<String> {
        let mut provided = HashSet::new();
        for item in wielded {
            let wanted = item.as_ref().trim();
            if let Some(staff) = self
                .staves
                .iter()
                .find(|staff| staff.name.eq_ignore_ascii_case(wanted))
            {
                for rune in &staff.runes {
                    provided.insert(rune.name.to_ascii_lowercase());
                }
            }
        }
        provided
    }

    /// Remaining per-cast rune costs after staff substitution.
    /// `None` is an unknown spell; `Some([])` means no remaining cost.
    pub fn runes_per_cast(
        &self,
        spell_name: &str,
        wielded: &[impl AsRef<str>],
    ) -> Option<Vec<RemainingRuneCost>> {
        let spell = self.spell(spell_name)?;
        let provided = self.provided_runes(wielded);
        Some(
            spell
                .runes
                .iter()
                .filter(|rune| !provided.contains(&rune.name.to_ascii_lowercase()))
                .map(|rune| RemainingRuneCost {
                    rune: rune.name.clone(),
                    count: rune.count,
                })
                .collect(),
        )
    }

    /// Staff-spell grid component for a known autocast-selectable spell, otherwise -1.
    /// Manual-only spells resolve through their own `component_id`, never this grid.
    /// A posted selected-cache `spell_grid_base` overrides the `STAFF_SPELLS_COM0` default.
    pub fn spell_button_com(&self, spell_name: &str) -> i32 {
        let base = self
            .autocast
            .as_ref()
            .map(|controls| controls.spell_grid_base)
            .unwrap_or(STAFF_SPELLS_COM0);
        self.spell(spell_name)
            .filter(|spell| spell.autocast_selectable)
            .map(|spell| base + spell.ssb)
            .unwrap_or(-1)
    }

    pub fn item_by_id(&self, id: i32) -> Option<&GameItem> {
        let index = self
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

fn gather_row_matches(row: &GatherResourceOption, skill: &str, key: &str) -> bool {
    row.skill.eq_ignore_ascii_case(skill)
        && (row.key.eq_ignore_ascii_case(key)
            || row
                .aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(key)))
}

fn teleport_spell_matches(spell: &TeleportSpell, wanted: &str) -> bool {
    spell.available()
        && (teleport_key(&spell.name) == wanted
            || spell.spell.eq_ignore_ascii_case(wanted)
            || spell
                .spell
                .strip_suffix("_teleport")
                .is_some_and(|dest| dest.eq_ignore_ascii_case(wanted)))
}

fn combat_spell_row_matches(row: &SpellFact, wanted: &str) -> bool {
    row.name.eq_ignore_ascii_case(wanted)
        || row.source_row.eq_ignore_ascii_case(wanted)
        || row.spellcom.eq_ignore_ascii_case(wanted)
        || row
            .spellcom
            .split_once(':')
            .is_some_and(|(_, com)| com.eq_ignore_ascii_case(wanted))
}

fn staff_rune_pair(staff: &StaffFact) -> (&str, Vec<&str>) {
    (
        staff.name.as_str(),
        staff.runes.iter().map(|rune| rune.name.as_str()).collect(),
    )
}
