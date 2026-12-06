use super::*;

pub(in crate::scenario_luau) fn parse_engine_skills(
    source: &str,
) -> Result<(BTreeMap<String, SkillDefinition>, Vec<bool>), String> {
    let enum_ids = parse_skill_enum(source)?;
    let names_by_id = parse_skill_map(source, &enum_ids)?;
    let enabled = parse_enabled(source, enum_ids.len())?;
    let skills = build_skill_definitions(&enum_ids, &names_by_id, &enabled)?;
    Ok((skills, enabled))
}

/// Engine `PlayerStat` enum ids, which must be unique and contiguous from zero.
fn parse_skill_enum(source: &str) -> Result<BTreeMap<String, usize>, String> {
    let enum_body = delimited_body(source, "enum PlayerStat", b'{', b'}')?;
    let enum_source = strip_comments(enum_body);
    let mut enum_ids = BTreeMap::new();
    let mut next_id = 0_usize;
    for raw in enum_source.split(',') {
        let entry = raw.trim();
        if entry.is_empty() {
            continue;
        }
        let (name, explicit_id) = match entry.split_once('=') {
            Some((name, id)) => (
                name.trim(),
                Some(
                    id.trim()
                        .parse::<usize>()
                        .map_err(|_| "PlayerStat enum has an invalid explicit id".to_string())?,
                ),
            ),
            None => (entry, None),
        };
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
        {
            return Err("PlayerStat enum contains an invalid identifier".into());
        }
        let id = explicit_id.unwrap_or(next_id);
        if id != next_id || enum_ids.insert(name.to_owned(), id).is_some() {
            return Err("PlayerStat enum ids are not unique and contiguous".into());
        }
        next_id += 1;
    }
    if enum_ids.is_empty() {
        return Err("PlayerStat enum is empty".into());
    }
    Ok(enum_ids)
}

/// One `PlayerStatMap` row: its lowercase alias and the enum id it names.
fn parse_skill_row(
    row: &str,
    enum_ids: &BTreeMap<String, usize>,
) -> Result<(usize, String), String> {
    let (alias_text, enum_text) = row
        .split_once(',')
        .ok_or_else(|| "PlayerStatMap row is missing its enum value".to_string())?;
    let raw_alias = parse_quoted(alias_text.trim())?;
    if raw_alias.bytes().any(|byte| byte.is_ascii_lowercase()) {
        return Err("PlayerStatMap alias cannot be found by uppercase command lookup".into());
    }
    let alias = raw_alias.to_ascii_lowercase();
    validate_name(&alias, "skill alias")?;
    let enum_name = enum_text
        .trim()
        .strip_prefix("PlayerStat.")
        .ok_or_else(|| "PlayerStatMap row does not reference PlayerStat".to_string())?;
    let id = *enum_ids
        .get(enum_name)
        .ok_or_else(|| "PlayerStatMap references an unknown skill".to_string())?;
    Ok((id, alias))
}

/// `PlayerStatMap` rows: each quoted lowercase alias bound to one enum id.
fn parse_skill_map(
    source: &str,
    enum_ids: &BTreeMap<String, usize>,
) -> Result<BTreeMap<usize, String>, String> {
    let map_body = delimited_body(source, "PlayerStatMap", b'[', b']')?;
    let mut names_by_id = BTreeMap::new();
    let mut aliases = BTreeSet::new();
    let mut rest = map_body;
    while let Some(open) = rest.find('[') {
        let after_open = &rest[open + 1..];
        let close = after_open
            .find(']')
            .ok_or_else(|| "PlayerStatMap contains an unterminated row".to_string())?;
        let (id, alias) = parse_skill_row(after_open[..close].trim(), enum_ids)?;
        if !aliases.insert(alias.clone()) || names_by_id.insert(id, alias).is_some() {
            return Err("PlayerStatMap contains a duplicate skill alias or id".into());
        }
        rest = &after_open[close + 1..];
    }
    Ok(names_by_id)
}

/// `PlayerStatEnabled`: one boolean per enum id, in enum order.
fn parse_enabled(source: &str, skill_count: usize) -> Result<Vec<bool>, String> {
    let enabled_body = delimited_body(source, "PlayerStatEnabled", b'[', b']')?;
    let enabled_source = strip_comments(enabled_body);
    let mut enabled = Vec::new();
    for raw in enabled_source.split(',') {
        match raw.trim() {
            "" => {}
            "true" => enabled.push(true),
            "false" => enabled.push(false),
            _ => return Err("PlayerStatEnabled contains a non-boolean entry".into()),
        }
    }
    if enabled.len() != skill_count {
        return Err("PlayerStatEnabled length does not match PlayerStat".into());
    }
    Ok(enabled)
}

fn build_skill_definitions(
    enum_ids: &BTreeMap<String, usize>,
    names_by_id: &BTreeMap<usize, String>,
    enabled: &[bool],
) -> Result<BTreeMap<String, SkillDefinition>, String> {
    let mut skills = BTreeMap::new();
    for id in enum_ids.values() {
        if !enabled[*id] {
            continue;
        }
        let alias = names_by_id
            .get(id)
            .ok_or_else(|| "enabled PlayerStat has no PlayerStatMap name".to_string())?;
        skills.insert(
            alias.clone(),
            SkillDefinition {
                id: i32::try_from(*id).map_err(|_| "skill id is out of range".to_string())?,
                name: alias.clone(),
            },
        );
    }
    if skills.is_empty() {
        return Err("selected engine has no enabled PlayerStat entries".into());
    }
    Ok(skills)
}

/// The client table must publish every engine-enabled skill a seed can
/// target. A skill the engine enables but the client marks unused (R377
/// `PlayerStatEnabled` enables SLAYER and FARMING, `PlayerStat.ts:51`) has no
/// client stat receipt, so it is removed from the seedable set rather than
/// confirmed by guess. A client-used slot the engine disables still fails.
pub(in crate::scenario_luau) fn validate_client_skills(
    skills: &mut BTreeMap<String, SkillDefinition>,
    enabled: &[bool],
) -> Result<(), String> {
    let client_count = snapshot::stat_count();
    if enabled.len() > client_count {
        return Err("selected engine skill table exceeds the client skill capacity".into());
    }
    for index in 0..client_count {
        // The engine omits unused trailing client slots.
        if snapshot::stat_used(index) && !enabled.get(index).copied().unwrap_or(false) {
            return Err("selected engine and client enabled skill slots do not match".into());
        }
    }
    skills.retain(|_, skill| usize::try_from(skill.id).is_ok_and(snapshot::stat_used));
    for (name, skill) in skills.iter() {
        let index = usize::try_from(skill.id).map_err(|_| "invalid engine skill id".to_string())?;
        if snapshot::stat_name(index) != name || skill.name != *name {
            return Err("selected engine skill name does not match the client table".into());
        }
    }
    Ok(())
}

pub(in crate::scenario_luau) fn parse_engine_xp_table(source: &str) -> Result<Vec<i32>, String> {
    let compact: String = source
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    if !compact.contains("newInt32Array(99)")
        || !compact.contains("Math.floor(level+Math.pow(2.0,level/7.0)*300.0)")
        || !compact.contains("levelExperience[i]=Math.floor(acc/4)*10")
        || !compact.contains("levelExperience[level-2]")
    {
        return Err(
            "selected engine Player.ts XP table does not match the supported formula".into(),
        );
    }
    let mut table = Vec::with_capacity(99);
    let mut accumulated = 0_i64;
    for index in 0..99 {
        let level = index + 1;
        let delta = (level as f64 + 300.0 * 2.0_f64.powf(level as f64 / 7.0)).floor();
        if !delta.is_finite() || delta < 0.0 || delta > i64::MAX as f64 {
            return Err("selected engine XP table formula is out of range".into());
        }
        accumulated = accumulated
            .checked_add(delta as i64)
            .ok_or_else(|| "selected engine XP table overflowed".to_string())?;
        let xp_tenths = (accumulated / 4)
            .checked_mul(10)
            .ok_or_else(|| "selected engine XP table overflowed".to_string())?;
        table.push(
            i32::try_from(xp_tenths)
                .map_err(|_| "selected engine XP table overflowed".to_string())?,
        );
    }
    Ok(table)
}

pub(in crate::scenario_luau) fn engine_xp_tenths(table: &[i32], level: i32) -> Result<i32, String> {
    if level == 1 {
        return Ok(0);
    }
    let index = usize::try_from(level - 2).map_err(|_| "invalid target skill level".to_string())?;
    table
        .get(index)
        .copied()
        .ok_or_else(|| "target level is outside the selected engine XP table".into())
}
