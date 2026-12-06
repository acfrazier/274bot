use super::*;

/// Binary pack, server-definition and bound config bytes, hashed in read order.
struct BinaryInputs {
    varp_dat: Vec<u8>,
    varbit_dat: Vec<u8>,
    obj_dat: Vec<u8>,
    varp_pack: Vec<u8>,
    varbit_pack: Vec<u8>,
    obj_pack: Vec<u8>,
    config_bytes: Vec<u8>,
}

/// Engine and selected-content text sources, hashed in read order.
struct TextInputs {
    player_stat_source: Vec<u8>,
    player_source: Vec<u8>,
    cheat_handler_source: Vec<u8>,
    stat_encoder_source: Vec<u8>,
    network_player_source: Vec<u8>,
    controls_varp_source: Vec<u8>,
    controls_constant_source: Vec<u8>,
    controls_interface_source: Vec<u8>,
    cheat_other_source: Vec<u8>,
    cheat_clear_inventory_source: Vec<u8>,
    cheat_bank_source: Vec<u8>,
    cheat_debug_source: Vec<u8>,
}

/// The same text sources after UTF-8 validation.
struct TextSources {
    player_stat_source: String,
    player_source: String,
    cheat_handler_source: String,
    stat_encoder_source: String,
    network_player_source: String,
    controls_varp_source: String,
    controls_constant_source: String,
    controls_interface_source: String,
    cheat_other_source: String,
    cheat_clear_inventory_source: String,
    cheat_bank_source: String,
    cheat_debug_source: String,
}

/// Name tables decoded from the selected packs, with the object alias map.
struct PackNames {
    varp_names: BTreeMap<i32, String>,
    varbit_names: BTreeMap<i32, String>,
    objects: BTreeMap<String, i32>,
}

/// The engine-verified skill, XP and run-control facts of a loaded profile.
struct ProfileChecks {
    skills: BTreeMap<String, SkillDefinition>,
    xp_tenths_by_index: Vec<i32>,
    option_run_id: i32,
    option_run_on: i32,
}

fn read_binary_inputs(
    engine: &Path,
    content: &Path,
    bound_jag_dir: &Path,
    hasher: &mut Sha256,
) -> Result<BinaryInputs, String> {
    let server_pack = engine.join("data/pack/server");
    Ok(BinaryInputs {
        varp_dat: read_hashed(
            &server_pack.join("varp.dat"),
            "engine server varp.dat",
            MAX_PACK_BYTES,
            hasher,
        )?,
        varbit_dat: read_hashed(
            &server_pack.join("varbit.dat"),
            "engine server varbit.dat",
            MAX_PACK_BYTES,
            hasher,
        )?,
        obj_dat: read_hashed(
            &server_pack.join("obj.dat"),
            "engine server obj.dat",
            MAX_PACK_BYTES,
            hasher,
        )?,
        varp_pack: read_hashed(
            &content.join("pack/varp.pack"),
            "selected content varp.pack",
            MAX_PACK_BYTES,
            hasher,
        )?,
        varbit_pack: read_hashed(
            &content.join("pack/varbit.pack"),
            "selected content varbit.pack",
            MAX_PACK_BYTES,
            hasher,
        )?,
        obj_pack: read_hashed(
            &content.join("pack/obj.pack"),
            "selected content obj.pack",
            MAX_PACK_BYTES,
            hasher,
        )?,
        config_bytes: read_hashed(
            &bound_jag_dir.join("config"),
            "bound JAG config archive",
            MAX_CONFIG_ARCHIVE_BYTES,
            hasher,
        )?,
    })
}

/// The revision-377 content keeps its varp configs in the unpacked
/// `_unpack/377/all.varp` and its debug procs under `_test/scripts/debug`
/// (`[option_run]` at all.varp:277; the refusal at debug/debug.rs2).
fn controls_paths(revision: i32) -> (&'static str, &'static str) {
    if revision == 377 {
        (
            "scripts/_unpack/377/all.varp",
            "scripts/_test/scripts/debug/debug.rs2",
        )
    } else {
        (
            "scripts/interface_controls/configs/player_controls.varp",
            "scripts/_test/scripts/engine/debug.rs2",
        )
    }
}

fn read_text_inputs(
    revision: i32,
    engine: &Path,
    content: &Path,
    hasher: &mut Sha256,
) -> Result<TextInputs, String> {
    let (controls_varp_path, debug_path) = controls_paths(revision);
    Ok(TextInputs {
        player_stat_source: read_hashed(
            &engine.join("src/engine/entity/PlayerStat.ts"),
            "selected engine PlayerStat.ts",
            MAX_ENGINE_SOURCE_BYTES,
            hasher,
        )?,
        player_source: read_hashed(
            &engine.join("src/engine/entity/Player.ts"),
            "selected engine Player.ts",
            MAX_ENGINE_SOURCE_BYTES,
            hasher,
        )?,
        cheat_handler_source: read_hashed(
            &engine.join("src/network/game/client/handler/ClientCheatHandler.ts"),
            "selected engine ClientCheatHandler.ts",
            MAX_ENGINE_SOURCE_BYTES,
            hasher,
        )?,
        stat_encoder_source: read_hashed(
            &engine.join("src/network/game/server/codec/UpdateStatEncoder.ts"),
            "selected engine UpdateStatEncoder.ts",
            MAX_ENGINE_SOURCE_BYTES,
            hasher,
        )?,
        network_player_source: read_hashed(
            &engine.join("src/engine/entity/NetworkPlayer.ts"),
            "selected engine NetworkPlayer.ts",
            MAX_ENGINE_SOURCE_BYTES,
            hasher,
        )?,
        controls_varp_source: read_hashed(
            &content.join(controls_varp_path),
            "selected option_run varp config",
            MAX_PROFILE_TEXT_BYTES,
            hasher,
        )?,
        controls_constant_source: read_hashed(
            &content.join("scripts/interface_controls/configs/player_controls.constant"),
            "selected player_controls.constant",
            MAX_PROFILE_TEXT_BYTES,
            hasher,
        )?,
        controls_interface_source: read_hashed(
            &content.join("scripts/interface_controls/interfaces/controls.if"),
            "selected controls.if",
            MAX_PROFILE_TEXT_BYTES,
            hasher,
        )?,
        cheat_other_source: read_hashed(
            &content.join("scripts/_test/scripts/cheats/cheat_other.rs2"),
            "selected cheat_other.rs2",
            MAX_PROFILE_TEXT_BYTES,
            hasher,
        )?,
        cheat_clear_inventory_source: read_hashed(
            &content.join("scripts/_test/scripts/cheats/cheat_clearinv.rs2"),
            "selected cheat_clearinv.rs2",
            MAX_PROFILE_TEXT_BYTES,
            hasher,
        )?,
        cheat_bank_source: read_hashed(
            &content.join("scripts/_test/scripts/cheats/cheat_bank.rs2"),
            "selected cheat_bank.rs2",
            MAX_PROFILE_TEXT_BYTES,
            hasher,
        )?,
        cheat_debug_source: read_hashed(
            &content.join(debug_path),
            "selected debug.rs2",
            MAX_PROFILE_TEXT_BYTES,
            hasher,
        )?,
    })
}

fn decode_text_inputs(inputs: TextInputs) -> Result<TextSources, String> {
    Ok(TextSources {
        player_stat_source: source_text(inputs.player_stat_source, "PlayerStat.ts")?,
        player_source: source_text(inputs.player_source, "Player.ts")?,
        cheat_handler_source: source_text(inputs.cheat_handler_source, "ClientCheatHandler.ts")?,
        stat_encoder_source: source_text(inputs.stat_encoder_source, "UpdateStatEncoder.ts")?,
        network_player_source: source_text(inputs.network_player_source, "NetworkPlayer.ts")?,
        controls_varp_source: source_text(inputs.controls_varp_source, "player_controls.varp")?,
        controls_constant_source: source_text(
            inputs.controls_constant_source,
            "player_controls.constant",
        )?,
        controls_interface_source: source_text(inputs.controls_interface_source, "controls.if")?,
        cheat_other_source: source_text(inputs.cheat_other_source, "cheat_other.rs2")?,
        cheat_clear_inventory_source: source_text(
            inputs.cheat_clear_inventory_source,
            "cheat_clearinv.rs2",
        )?,
        cheat_bank_source: source_text(inputs.cheat_bank_source, "cheat_bank.rs2")?,
        cheat_debug_source: source_text(inputs.cheat_debug_source, "debug.rs2")?,
    })
}

/// Decodes the varp and varbit name packs and the object pack, validating each id.
fn parse_pack_names(
    binary: &BinaryInputs,
    varp_count: usize,
    varbit_count: usize,
) -> Result<PackNames, String> {
    let varp_names = parse_name_pack(&binary.varp_pack, "varp.pack")?;
    let varbit_names = parse_name_pack(&binary.varbit_pack, "varbit.pack")?;
    let object_names_by_id = parse_name_pack(&binary.obj_pack, "obj.pack")?;
    let object_count = record_count(&binary.obj_dat, "obj.dat")?;
    validate_pack_ids(&object_names_by_id, object_count, "obj.pack")?;
    validate_pack_ids(&varp_names, varp_count, "varp.pack")?;
    validate_pack_ids(&varbit_names, varbit_count, "varbit.pack")?;
    let objects = object_names_by_id
        .into_iter()
        .map(|(id, name)| (name, id))
        .collect();
    Ok(PackNames {
        varp_names,
        varbit_names,
        objects,
    })
}

/// Adds every selected varp name, checked against its server definition.
fn add_varp_variables(
    variables: &mut BTreeMap<String, VariableDefinition>,
    varps: &[VarpDefinition],
    varp_names: BTreeMap<i32, String>,
) -> Result<(), String> {
    for (id, name) in varp_names {
        let definition = varps
            .get(usize::try_from(id).map_err(|_| "invalid varp id".to_string())?)
            .ok_or_else(|| "varp.pack references a missing server definition".to_string())?;
        if !definition.debug_name.is_empty() && definition.debug_name != name {
            return Err("varp.pack name does not match its server definition".into());
        }
        if variables.contains_key(&name) {
            return Err("varp and varbit names are ambiguous in selected content".into());
        }
        variables.insert(
            name.clone(),
            VariableDefinition {
                name,
                id,
                kind: definition.kind,
                scope: definition.scope,
                base_varp: id,
                start_bit: None,
                end_bit: None,
                protect: definition.protect,
                transmit: definition.transmit,
            },
        );
    }
    Ok(())
}

/// Adds every selected varbit name as an integer view over its base varp.
fn add_varbit_variables(
    variables: &mut BTreeMap<String, VariableDefinition>,
    varps: &[VarpDefinition],
    raw_varbits: &[RawVarbitDefinition],
    varbit_names: &BTreeMap<i32, String>,
) -> Result<(), String> {
    for (id, raw) in raw_varbits.iter().enumerate() {
        let id = i32::try_from(id).map_err(|_| "varbit id is out of range".to_string())?;
        let Some(name) = varbit_names.get(&id) else {
            continue;
        };
        if !raw.debug_name.is_empty() && raw.debug_name != *name {
            return Err("varbit.pack name does not match its server definition".into());
        }
        if variables.contains_key(name) {
            return Err("varp and varbit names are ambiguous in selected content".into());
        }
        if raw.base_varp < 0 {
            // Neither selected pack defines its base or bits (the R377
            // server pack names varbits only), so it stays unavailable:
            // a varbit seed or read by this name is refused, never guessed.
            continue;
        }
        let base = usize::try_from(raw.base_varp)
            .ok()
            .and_then(|base| varps.get(base))
            .ok_or_else(|| "varbit references a missing base varp".to_string())?;
        if base.kind != VariableKind::Integer {
            return Err("varbit references a non-integer base varp".into());
        }
        variables.insert(
            name.clone(),
            VariableDefinition {
                name: name.clone(),
                id,
                kind: VariableKind::Integer,
                scope: base.scope,
                base_varp: raw.base_varp,
                start_bit: Some(raw.start_bit),
                end_bit: Some(raw.end_bit),
                protect: base.protect,
                transmit: base.transmit,
            },
        );
    }
    Ok(())
}

/// Builds the name-to-definition map from the selected varp and varbit packs.
fn build_variables(
    varps: &[VarpDefinition],
    raw_varbits: &[RawVarbitDefinition],
    varp_names: BTreeMap<i32, String>,
    varbit_names: &BTreeMap<i32, String>,
) -> Result<BTreeMap<String, VariableDefinition>, String> {
    let mut variables = BTreeMap::new();
    add_varp_variables(&mut variables, varps, varp_names)?;
    add_varbit_variables(&mut variables, varps, raw_varbits, varbit_names)?;
    validate_unique_variable_names(&variables)?;
    Ok(variables)
}

/// Verifies the engine skill, XP and run-control contract of the selected profile.
fn verify_profile(
    text: &TextSources,
    variables: &BTreeMap<String, VariableDefinition>,
    varps: &[VarpDefinition],
) -> Result<ProfileChecks, String> {
    verify_seed_sources(SeedSources {
        cheat_handler: &text.cheat_handler_source,
        stat_encoder: &text.stat_encoder_source,
        network_player: &text.network_player_source,
        controls_varp: &text.controls_varp_source,
        controls_interface: &text.controls_interface_source,
        cheat_other: &text.cheat_other_source,
        cheat_clear_inventory: &text.cheat_clear_inventory_source,
        cheat_bank: &text.cheat_bank_source,
        cheat_debug: &text.cheat_debug_source,
    })?;
    let (mut skills, enabled) = parse_engine_skills(&text.player_stat_source)?;
    validate_client_skills(&mut skills, &enabled)?;
    let xp_tenths_by_index = parse_engine_xp_table(&text.player_source)?;
    let (option_run_id, option_run_on) =
        check_option_run(variables, varps, &text.controls_constant_source)?;
    Ok(ProfileChecks {
        skills,
        xp_tenths_by_index,
        option_run_id,
        option_run_on,
    })
}

/// Checks the `option_run` varp against the selected player controls and the
/// engine run varp, returning its id and the verified `^player_run_on` value.
fn check_option_run(
    variables: &BTreeMap<String, VariableDefinition>,
    varps: &[VarpDefinition],
    controls_constant_source: &str,
) -> Result<(i32, i32), String> {
    let option_run_on = parse_named_constant(controls_constant_source, "^player_run_on")?;
    if option_run_on != 1 {
        return Err("selected player_controls.constant does not define ^player_run_on=1".into());
    }
    let option_run = variables
        .get("option_run")
        .ok_or_else(|| "selected profile has no option_run definition".to_string())?;
    if option_run.kind != VariableKind::Integer || !option_run.transmit {
        return Err("option_run is not a transmittable integer varp".into());
    }
    if !matches!(option_run.scope, 0 | 1) {
        return Err("option_run has an unsupported varp scope".into());
    }
    if option_run.start_bit.is_some() {
        return Err("option_run must resolve to a varp, not a varbit".into());
    }
    let engine_run_varp_id = varps
        .iter()
        .rposition(|definition| definition.client_code == 7)
        .and_then(|id| i32::try_from(id).ok());
    if engine_run_varp_id != Some(option_run.id) {
        return Err("option_run does not match the engine run varp".into());
    }
    Ok((option_run.id, option_run_on))
}

impl FixtureDefinitions {
    /// Load the bounded, selected-profile contract used by every fixture.
    pub fn load(
        revision: i32,
        engine: &Path,
        content: &Path,
        bound_jag_dir: &Path,
        profile_class: crate::profile::ProfileClass,
    ) -> Result<Self, String> {
        if !matches!(revision, 274 | 289 | 377) {
            return Err("fixture definitions do not support this profile revision".into());
        }
        if profile_class != crate::profile::ProfileClass::Local {
            return Err("fixture definitions require a Local profile".into());
        }

        let mut hasher = Sha256::new();
        hasher.update(b"host-play-scenario-fixtures-v1\0");
        hasher.update(revision.to_be_bytes());

        let mut binary = read_binary_inputs(engine, content, bound_jag_dir, &mut hasher)?;
        let text_inputs = read_text_inputs(revision, engine, content, &mut hasher)?;

        let (varps, raw_varbits) = decode_varp_and_varbit_records_with_archive(
            std::mem::take(&mut binary.varp_dat),
            std::mem::take(&mut binary.varbit_dat),
            std::mem::take(&mut binary.config_bytes),
        )?;
        let names = parse_pack_names(&binary, varps.len(), raw_varbits.len())?;
        let variables =
            build_variables(&varps, &raw_varbits, names.varp_names, &names.varbit_names)?;
        let text = decode_text_inputs(text_inputs)?;
        let checks = verify_profile(&text, &variables, &varps)?;
        let artifact_sha256 = format!("{:x}", hasher.finalize());
        Ok(Self {
            revision,
            artifact_sha256,
            skills: checks.skills,
            xp_tenths_by_index: checks.xp_tenths_by_index,
            variables,
            objects: names.objects,
            option_run_id: checks.option_run_id,
            option_run_on: checks.option_run_on,
        })
    }

    pub fn artifact_sha256(&self) -> &str {
        &self.artifact_sha256
    }

    /// Ids of the selected transmitted plain integer varps, the varp domain of
    /// the exact packet provider. Untransmitted varps have no client receipt.
    pub fn transmitted_varp_ids(&self) -> impl Iterator<Item = i32> + '_ {
        self.variables
            .values()
            .filter(|definition| {
                definition.start_bit.is_none()
                    && definition.transmit
                    && definition.kind == VariableKind::Integer
            })
            .map(|definition| definition.id)
    }

    pub(in crate::scenario_luau) fn resolve_pack_name(
        &self,
        selected: &SelectedGameData,
        table: NameTable,
        name: &str,
    ) -> Result<ResolvedName, String> {
        validate_name(name, table.as_str())?;
        let (resolved_name, id) = match table {
            NameTable::Item => self.resolve_item(selected, name)?,
            NameTable::Varp | NameTable::Varbit => self.resolve_variable(table, name)?,
            NameTable::Skill => self.resolve_skill(name)?,
            NameTable::Npc => {
                let npc = selected
                    .npc_by_config(name)
                    .ok_or_else(|| "NPC name is absent from selected game data".to_string())?;
                (npc.config.clone(), npc.id)
            }
            NameTable::Loc => {
                let loc = selected
                    .loc_by_config(name)
                    .ok_or_else(|| "loc name is absent from selected game data".to_string())?;
                (loc.config.clone(), loc.id)
            }
        };
        Ok(ResolvedName {
            name: resolved_name,
            id,
        })
    }

    fn resolve_item(
        &self,
        selected: &SelectedGameData,
        name: &str,
    ) -> Result<(String, i32), String> {
        let engine_id =
            self.objects.get(name).copied().ok_or_else(|| {
                "item alias is absent from selected engine definitions".to_string()
            })?;
        let item = selected
            .item_by_alias(name)
            .ok_or_else(|| "item alias is absent from selected game data".to_string())?;
        if item.id != engine_id {
            return Err("item alias does not match selected engine and game data".into());
        }
        Ok((name.to_owned(), engine_id))
    }

    fn resolve_variable(&self, table: NameTable, name: &str) -> Result<(String, i32), String> {
        let variable = self
            .variables
            .get(name)
            .ok_or_else(|| "variable name is absent from selected definitions".to_string())?;
        let is_varbit = variable.start_bit.is_some();
        if variable.kind != VariableKind::Integer || is_varbit != matches!(table, NameTable::Varbit)
        {
            return Err(format!(
                "selected variable {name:?} is not a numeric {}",
                table.as_str()
            ));
        }
        Ok((variable.name.clone(), variable.id))
    }

    fn resolve_skill(&self, name: &str) -> Result<(String, i32), String> {
        let skill = self
            .skills
            .get(name)
            .ok_or_else(|| "skill name is absent from selected engine definitions".to_string())?;
        let index = usize::try_from(skill.id)
            .map_err(|_| "selected skill has an invalid id".to_string())?;
        if !snapshot::stat_used(index) || snapshot::stat_name(index) != name {
            return Err("selected skill does not match the client skill table".into());
        }
        Ok((skill.name.clone(), skill.id))
    }
}
