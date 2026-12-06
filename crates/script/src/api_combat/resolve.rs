//! Resolution of a validated request: its names against the slot's selected game data.

use super::*;

impl CombatSessionRequest {
    /// Resolve names against the slot's selected game data into the native
    /// request. A refusal is the keyed setting error the host reports as
    /// `invalid-setting:<field>:<code>`.
    pub fn resolve(&self, tables: &CombatTables) -> Result<CombatRequest, ConfigError> {
        let target = match &self.target {
            TargetSpec::Names(names) => {
                let mut types: Vec<i32> = Vec::with_capacity(names.len());
                for name in names.iter() {
                    let before = types.len();
                    resolve_name(tables, name, &mut types);
                    if types.len() == before {
                        return Err(refuse("target", "unknown-npc"));
                    }
                }
                npc_target(tables, types, self)?
            }
            TargetSpec::Ids(ids) => {
                if ids.iter().any(|id| tables.npc(*id).is_none()) {
                    return Err(refuse("target", "unknown-npc"));
                }
                npc_target(tables, ids.to_vec(), self)?
            }
            TargetSpec::Attackers { npcs, players } => Target::Attacker {
                npcs: *npcs,
                players: *players,
            },
            TargetSpec::Player(name) => Target::Player {
                name: Arc::clone(name),
            },
        };
        let spells = match &self.spells {
            None => None,
            Some(names) => Some(spell_refs(tables, names)?),
        };
        if self.style == Style::Mage && tables.selected().spells().is_empty() {
            return Err(refuse("style", "unavailable"));
        }
        Ok(CombatRequest {
            target,
            style: self.style,
            melee_mode: self.melee_mode,
            ranged_style: self.ranged_mode,
            spells,
            fallback_spells: self.fallback_spells,
            search_bounds: search_bounds_of(&self.area),
            engage_radius: self.radius,
            lost_radius: self.lost_radius,
            budget_ticks: self.budget_ticks,
            allow: Allowances {
                prayer: self.prayer,
                food: self.food,
                potions: self.potions,
                ..Allowances::default()
            },
            retaliate: self.retaliate,
            pvp: self.pvp,
            ..CombatRequest::default()
        })
    }
}

/// A config name matches exactly; otherwise every npc with that display name
/// (ASCII case-insensitive) that has combat facts.
fn resolve_name(tables: &CombatTables, name: &str, types: &mut Vec<i32>) {
    let selected = tables.selected();
    if let Some(row) = selected.npc_by_config(name) {
        if !types.contains(&row.id) {
            types.push(row.id);
        }
        return;
    }
    let Some(names) = selected.npc_names() else {
        return;
    };
    for row in &names.rows {
        if row
            .display
            .as_deref()
            .is_some_and(|display| display.eq_ignore_ascii_case(name))
            && tables.npc_fact(row.id).is_some_and(|fact| fact.attackable)
            && !types.contains(&row.id)
        {
            types.push(row.id);
        }
    }
}

fn npc_target(
    tables: &CombatTables,
    types: Vec<i32>,
    request: &CombatSessionRequest,
) -> Result<Target, ConfigError> {
    if types.len() > MAX_TARGETS {
        return Err(refuse("target", "too-many"));
    }
    if !types.iter().any(|id| is_attackable(tables, *id)) {
        return Err(refuse("target", "unattackable"));
    }
    Ok(Target::Npc {
        types: Arc::from(types),
        pick: request.pick,
        not_targeting_others: request.not_targeting_others,
    })
}

fn refuse(field: &str, code: &str) -> ConfigError {
    ConfigError::new(field, code, "combat request")
}

/// Whether the npc type `id` has combat facts and can be attacked.
fn is_attackable(tables: &CombatTables, id: i32) -> bool {
    tables.npc_fact(id).is_some_and(|fact| fact.attackable)
}

/// The spell refs of a magic request's names, in order; an unknown name refuses the request.
fn spell_refs(tables: &CombatTables, names: &[Arc<str>]) -> Result<Arc<[SpellRef]>, ConfigError> {
    names.iter().map(|name| spell_ref(tables, name)).collect()
}

/// The spell ref one name selects in the selected spell table.
fn spell_ref(tables: &CombatTables, name: &str) -> Result<SpellRef, ConfigError> {
    let index = crate::combat::style::magic::spell_index(tables, name)
        .ok_or_else(|| refuse("spells", "unknown-spell"))?;
    Ok(SpellRef {
        alias: Arc::from(
            tables.selected().spells()[usize::from(index)]
                .source_row
                .as_str(),
        ),
    })
}

/// The scene regions of a request's search boxes, when it names any.
fn search_bounds_of(area: &[[i32; 5]]) -> Option<Arc<[SceneRegionInput]>> {
    (!area.is_empty()).then(|| area.iter().map(scene_region).collect())
}

/// One search box as a scene region.
fn scene_region(&[min_x, min_z, max_x, max_z, level]: &[i32; 5]) -> SceneRegionInput {
    SceneRegionInput {
        min_x,
        min_z,
        max_x,
        max_z,
        level,
    }
}
