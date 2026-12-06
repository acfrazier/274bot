use super::*;

impl SelectedGameData {
    pub(super) fn validate_karamja(&self) -> Result<(), String> {
        if self.karamja.is_some() && !self.karamja_facts_ok() {
            return Err("karamja facts are incomplete or do not join selected content".to_string());
        }
        Ok(())
    }

    fn karamja_facts_ok(&self) -> bool {
        self.karamja_spawn_fields_ok()
            && self.karamja_banana_configs_ok()
            && self.karamja_banana_spawns_ok()
            && self.karamja_dialogue_ok()
            && self.karamja_join_ok()
    }

    fn karamja_spawn_fields_ok(&self) -> bool {
        let Some(facts) = self.karamja.as_ref() else {
            return true;
        };
        facts.luthas_spawn.valid()
            && facts.crate_spawn.valid()
            && facts.crate_capacity > 0
            && facts.coin_payout > 0
    }

    fn karamja_banana_configs_ok(&self) -> bool {
        let Some(facts) = self.karamja.as_ref() else {
            return true;
        };
        !facts.banana_tree_configs.is_empty()
            && facts
                .banana_tree_configs
                .iter()
                .all(|config| !config.is_empty() && self.karamja_loc_has_ops(config))
    }

    fn karamja_banana_spawns_ok(&self) -> bool {
        let Some(facts) = self.karamja.as_ref() else {
            return true;
        };
        !facts.banana_tree_spawns.is_empty()
            && facts.banana_tree_spawns.iter().all(|spawn| {
                spawn.valid()
                    && facts.banana_tree_configs.contains(&spawn.config)
                    && self.karamja_loc_has_ops(&spawn.config)
            })
    }

    fn karamja_loc_has_ops(&self, config: &str) -> bool {
        self.loc_by_config(config)
            .is_some_and(|loc| !loc.ops.is_empty())
    }

    fn karamja_dialogue_ok(&self) -> bool {
        let Some(facts) = self.karamja.as_ref() else {
            return true;
        };
        !facts.dialogue.employment.trim().is_empty()
            && !facts.dialogue.paid.trim().is_empty()
            && !facts.dialogue.incomplete.trim().is_empty()
    }

    fn karamja_join_ok(&self) -> bool {
        let Some(facts) = self.karamja.as_ref() else {
            return true;
        };
        let npc_ok = self
            .npc_by_config(&facts.luthas_spawn.config)
            .is_some_and(karamja_npc_row_joins);
        let crate_loc_ok = self
            .loc_by_config(&facts.crate_spawn.config)
            .is_some_and(|loc| !loc.ops.is_empty());
        npc_ok && crate_loc_ok
    }

    pub(super) fn validate_crossing_dialogues(&self) -> Result<(), String> {
        if let Some(facts) = &self.crossing_dialogues {
            facts.validate().map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    pub(super) fn validate_bank_placements(&self) -> Result<(), String> {
        let Some(facts) = &self.bank_placements else {
            return Ok(());
        };
        if facts
            .rows
            .iter()
            .any(|row| row.width < 1 || row.length < 1 || !(0..4).contains(&row.level))
        {
            return Err("bank_placements invalid access footprint".to_string());
        }
        Ok(())
    }

    pub(super) fn validate_cook_surfaces(&self) -> Result<(), String> {
        if self
            .cook_surfaces
            .as_ref()
            .is_some_and(|facts| facts.rows.is_empty())
        {
            return Err("cook_surfaces present with no placed surfaces".to_string());
        }
        Ok(())
    }

    pub(super) fn validate_quest_identity(&self) -> Result<(), String> {
        let Some(facts) = &self.quest_identity else {
            return Ok(());
        };
        if facts.rows.is_empty() {
            return Err("quest_identity present with no identity rows".to_string());
        }
        if facts
            .rows
            .iter()
            .any(|row| row.requirements.qualification != "partial")
        {
            return Err("quest_identity requirements must stay partial".to_string());
        }
        if facts
            .rows
            .iter()
            .any(|row| row.requirements.unknown_as_satisfied)
        {
            return Err("quest_identity empty mustHave is not unknown-satisfied".to_string());
        }
        quest_identity_sides_ok(facts)
    }

    pub(super) fn validate_quest_starts(&self) -> Result<(), String> {
        let Some(facts) = &self.quest_starts else {
            return Ok(());
        };
        if facts.schema != 1 {
            return Err("quest_starts schema mismatch".to_string());
        }
        if facts.rows.iter().any(|row| {
            row.quest.is_empty()
                || row.op == 0
                || row.op > 5
                || row.target.id < 0
                || !matches!(row.target.kind.as_str(), "npc" | "loc")
        }) {
            return Err("quest_starts contains an invalid target row".to_string());
        }
        Ok(())
    }

    pub(super) fn validate_sparse_facts(&self) -> Result<(), String> {
        require_rows(
            self.npc_names.as_ref().map(|facts| facts.rows.as_slice()),
            "npc_names",
        )?;
        require_rows(
            self.loc_names.as_ref().map(|facts| facts.rows.as_slice()),
            "loc_names",
        )?;
        require_rows(
            self.npc_placements
                .as_ref()
                .map(|facts| facts.rows.as_slice()),
            "npc_placements",
        )?;
        self.validate_obj_spawns()
    }

    fn validate_obj_spawns(&self) -> Result<(), String> {
        let Some(facts) = &self.obj_spawns else {
            return Ok(());
        };
        if facts.rows.is_empty() {
            return Err("obj_spawns present with no rows".to_string());
        }
        if facts.rows.len() > usize::from(u16::MAX) {
            return Err("obj_spawns has more rows than the u16 pick index holds".to_string());
        }
        if facts
            .rows
            .iter()
            .any(|row| !(0..=3).contains(&row.plane) || row.count == 0)
        {
            return Err("obj_spawns row has a plane outside 0..=3 or a zero count".to_string());
        }
        Ok(())
    }

    pub(super) fn validate_trails(&self) -> Result<(), String> {
        let Some(facts) = &self.trails else {
            return Ok(());
        };
        if facts.rows.is_empty() {
            return Err("trails present with no membership rows".to_string());
        }
        if facts.challenge_answers.is_empty() {
            return Err("trails present with no selected challenge answers".to_string());
        }
        if facts
            .rows
            .iter()
            .any(|row| row.role != "clue" && row.role != "casket")
        {
            return Err("trails row role must be clue or casket".to_string());
        }
        trails_access_ok(facts)
    }

    pub(super) fn validate_talk_key(&self) -> Result<(), String> {
        let Some(facts) = &self.talk_key else {
            return Ok(());
        };
        if facts.talk.is_empty() {
            return Err("talk_key present with no talk steps".to_string());
        }
        if facts.keys.is_empty() {
            return Err("talk_key present with no key keepers".to_string());
        }
        if facts.coverage.is_empty() {
            return Err("talk_key present with no coverage".to_string());
        }
        for row in &facts.keys {
            talk_key_keeper_ok(&row.keeper)?;
        }
        Ok(())
    }

    pub(super) fn validate_trio_givers(&self) -> Result<(), String> {
        let Some(facts) = &self.trio_givers else {
            return Ok(());
        };
        if facts.rows.is_empty() {
            return Err("trio_givers present with no givers".to_string());
        }
        if facts.coverage.iter().any(trio_coverage_record_invalid) {
            return Err("trio_givers coverage must be a named unknown with a reason".to_string());
        }
        if !trio_givers_coverage_pairs(facts) {
            return Err(
                "trio_givers coverage must be exactly the givers without a unique spawn"
                    .to_string(),
            );
        }
        Ok(())
    }
}

fn karamja_npc_row_joins(row: &NpcNameRow) -> bool {
    row.display
        .as_deref()
        .is_some_and(|display| !display.is_empty())
        && row.ops.iter().any(|op| op.eq_ignore_ascii_case("Talk-to"))
}

fn quest_identity_sides_ok(facts: &QuestIdentityFacts) -> Result<(), String> {
    if facts.rows.iter().any(quest_row_has_bad_side) {
        return Err("quest_identity contains an unsupported unknown_sides value".to_string());
    }
    if facts.rows.iter().any(quest_row_empty_must_have_conflict) {
        return Err("quest_identity empty mustHave cannot carry items or skills".to_string());
    }
    Ok(())
}

fn quest_row_has_bad_side(row: &QuestIdentityRow) -> bool {
    row.unknown_sides
        .iter()
        .any(|side| !QUEST_IDENTITY_UNKNOWN_SIDES.contains(&side.as_str()))
}

fn quest_row_empty_must_have_conflict(row: &QuestIdentityRow) -> bool {
    row.requirements.empty_must_have
        && (!row.requirements.items.is_empty() || !row.requirements.skills.is_empty())
}

fn require_rows<T>(rows: Option<&[T]>, family: &str) -> Result<(), String> {
    if rows.is_some_and(|rows| rows.is_empty()) {
        return Err(format!("{family} present with no rows"));
    }
    Ok(())
}

fn trails_access_ok(facts: &TrailFacts) -> Result<(), String> {
    if facts.rows.iter().any(trail_access_unbounded) {
        return Err("trails access is only the constrained membership row".to_string());
    }
    if facts.rows.iter().filter(|row| row.access.is_some()).count() > 1 {
        return Err("trails access must stay on one bounded row".to_string());
    }
    Ok(())
}

fn trail_access_unbounded(row: &TrailMembershipRow) -> bool {
    row.access
        .as_deref()
        .is_some_and(|access| access != "constrained")
}

fn talk_key_keeper_ok(keeper: &TalkKeyKeeper) -> Result<(), String> {
    match keeper.kind.as_str() {
        "type" => {
            if keeper.alias.is_none() || keeper.id.is_none() || keeper.category.is_some() {
                return Err("talk_key type keeper must join one packed npc id".to_string());
            }
        }
        "category" => {
            if keeper.category.is_none()
                || keeper.alias.is_some()
                || keeper.id.is_some()
                || keeper.name.is_some()
            {
                return Err("talk_key category keeper must be the bare category".to_string());
            }
        }
        "name" => {
            if keeper.name.is_none()
                || keeper.alias.is_some()
                || keeper.id.is_some()
                || keeper.category.is_some()
            {
                return Err("talk_key name keeper must be the bare name".to_string());
            }
        }
        other => {
            return Err(format!("talk_key keeper kind {other} is not a keeper"));
        }
    }
    Ok(())
}

fn trio_coverage_record_invalid(record: &TrioGiverCoverageRecord) -> bool {
    record.class != "unknown" || record.family != "trio_givers" || record.reason.is_empty()
}

fn trio_givers_coverage_pairs(facts: &TrioGiverFacts) -> bool {
    facts
        .coverage
        .iter()
        .all(|record| trio_row_pairs_coverage(facts, record))
        && facts
            .rows
            .iter()
            .all(|row| trio_coverage_pairs_row(facts, row))
}

fn trio_row_pairs_coverage(facts: &TrioGiverFacts, record: &TrioGiverCoverageRecord) -> bool {
    facts
        .rows
        .iter()
        .any(|row| row.alias == record.alias && row.spawn.is_none())
}

fn trio_coverage_pairs_row(facts: &TrioGiverFacts, row: &TrioGiverRow) -> bool {
    row.spawn.is_some()
        || facts
            .coverage
            .iter()
            .any(|record| record.alias == row.alias)
}
