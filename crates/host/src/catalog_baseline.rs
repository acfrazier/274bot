use super::*;
pub fn validate_case_baseline(case: CoreCase, baseline: &Observation) -> Result<(), String> {
    validate_case_baseline_with_preparation(case, baseline, None)
}
pub fn validate_case_baseline_with_preparation(
    case: CoreCase,
    baseline: &Observation,
    start_preparation: Option<&HerbCleanerStartPreparationReceipt>,
) -> Result<(), String> {
    if case_baseline_ready(case, baseline, start_preparation) {
        return Ok(());
    }
    Err(format!(
        "{} Start baseline lacks required preparation ({}): {baseline:?}",
        case.scenario_name(),
        case_baseline_requirement(case)
    ))
}

fn case_baseline_ready(
    case: CoreCase,
    baseline: &Observation,
    start_preparation: Option<&HerbCleanerStartPreparationReceipt>,
) -> bool {
    baseline_ready_from_bone_burier(case, baseline)
        .or_else(|| baseline_ready_from_bank_fletcher_shafts(case, baseline))
        .or_else(|| baseline_ready_from_herb_cleaner_empty_bank(case, baseline, start_preparation))
        .or_else(|| baseline_ready_from_vial_filler(case, baseline))
        .or_else(|| baseline_ready_from_flax_spinner(case, baseline))
        .or_else(|| baseline_ready_from_shop_buyout_harry(case, baseline))
        .or_else(|| baseline_ready_from_climbing_boots(case, baseline))
        .unwrap_or(false)
}

fn baseline_ready_from_bone_burier(case: CoreCase, baseline: &Observation) -> Option<bool> {
    super::baseline_ready::baseline_ready_bone_burier(case, baseline)
        .or_else(|| super::baseline_ready::baseline_ready_thiever(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_alcher_low(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_alcher_fire_battlestaff(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_alcher_swarm_drain(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_alcher_defaults(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_alcher_custom_alias(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_bank_fletcher(case, baseline))
}

fn baseline_ready_from_bank_fletcher_shafts(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    super::baseline_ready::baseline_ready_bank_fletcher_shafts(case, baseline)
        .or_else(|| super::baseline_ready::baseline_ready_bank_fletcher_headless(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_bank_fletcher_string(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_bank_fletcher_cut_string(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_dart_fletcher(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_dart_fletcher_iron(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_herb_cleaner(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_herb_cleaner_named(case, baseline))
}

fn baseline_ready_from_herb_cleaner_empty_bank(
    case: CoreCase,
    baseline: &Observation,
    start_preparation: Option<&HerbCleanerStartPreparationReceipt>,
) -> Option<bool> {
    super::baseline_ready::baseline_ready_herb_cleaner_empty_bank(case, baseline, start_preparation)
        .or_else(|| super::baseline_ready::baseline_ready_gem_cutter(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_gem_cutter_named(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_door_opener(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_wildy_agility(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_brimhaven_agility(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_flax_picker(case, baseline))
        .or_else(|| {
            super::baseline_ready::baseline_ready_superheater_fire_battlestaff(case, baseline)
        })
}

fn baseline_ready_from_vial_filler(case: CoreCase, baseline: &Observation) -> Option<bool> {
    super::baseline_ready::baseline_ready_vial_filler(case, baseline)
        .or_else(|| super::baseline_ready::baseline_ready_potion_maker(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_potion_maker_named(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_tanner_bot(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_mule_crafter(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_ardy_cakes(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_ardy_cakes_fight(case, baseline))
        .or_else(|| super::baseline_ready::baseline_ready_gnome_fletch_long(case, baseline))
}

fn baseline_ready_from_flax_spinner(case: CoreCase, baseline: &Observation) -> Option<bool> {
    super::baseline_ready::baseline_ready_flax_spinner(case, baseline)
        .or_else(|| super::baseline_ready::baseline_ready_moss_giant_dart(case, baseline))
        .or_else(|| super::baseline_ready_services::baseline_ready_chaos_druid(case, baseline))
        .or_else(|| super::baseline_ready_services::baseline_ready_aio_teleport(case, baseline))
        .or_else(|| {
            super::baseline_ready_services::baseline_ready_aio_teleport_falador(case, baseline)
        })
        .or_else(|| {
            super::baseline_ready_services::baseline_ready_aio_teleport_no_staff(case, baseline)
        })
        .or_else(|| super::baseline_ready_services::baseline_ready_shop_buyout(case, baseline))
        .or_else(|| super::baseline_ready_services::baseline_ready_shop_buyout_lowe(case, baseline))
}

fn baseline_ready_from_shop_buyout_harry(case: CoreCase, baseline: &Observation) -> Option<bool> {
    super::baseline_ready_services::baseline_ready_shop_buyout_harry(case, baseline)
        .or_else(|| {
            super::baseline_ready_services::baseline_ready_shop_buyout_gerrant(case, baseline)
        })
        .or_else(|| super::baseline_ready_services::baseline_ready_smithing_bot(case, baseline))
        .or_else(|| {
            super::baseline_ready_services::baseline_ready_smithing_bot_platebody(case, baseline)
        })
        .or_else(|| super::baseline_ready_services::baseline_ready_leather_crafter(case, baseline))
        .or_else(|| {
            super::baseline_ready_services::baseline_ready_leather_crafter_hard_body(case, baseline)
        })
        .or_else(|| super::baseline_ready_services::baseline_ready_firemaker(case, baseline))
        .or_else(|| super::baseline_ready_services::baseline_ready_firemaker_oak(case, baseline))
}

fn baseline_ready_from_climbing_boots(case: CoreCase, baseline: &Observation) -> Option<bool> {
    super::baseline_ready_services::baseline_ready_climbing_boots(case, baseline)
        .or_else(|| {
            super::baseline_ready_services::baseline_ready_climbing_boots_teleport(case, baseline)
        })
        .or_else(|| {
            super::baseline_ready_services::baseline_ready_ranging_guild_round(case, baseline)
        })
}

fn case_baseline_requirement(case: CoreCase) -> &'static str {
    super::baseline_requirement::baseline_requirement_bone_burier(case)
        .or_else(|| super::baseline_requirement::baseline_requirement_alcher_defaults(case))
        .or_else(|| super::baseline_requirement::baseline_requirement_dart_fletcher_iron(case))
        .or_else(|| super::baseline_requirement::baseline_requirement_gnome_course(case))
        .or_else(|| {
            super::baseline_requirement::baseline_requirement_superheater_silver_low_natures(case)
        })
        .or_else(|| super::baseline_requirement::baseline_requirement_mule_crafter(case))
        .or_else(|| super::baseline_requirement::baseline_requirement_gnome_fletch_long(case))
        .or_else(|| super::baseline_requirement::baseline_requirement_flax_aio_pick(case))
        .or_else(|| super::baseline_requirement::baseline_requirement_moss_giant_prepared(case))
        .or_else(|| super::baseline_requirement::baseline_requirement_green_dragon_prepared(case))
        .or_else(|| super::baseline_requirement::baseline_requirement_fire_giant_prepared(case))
        .or_else(|| super::baseline_requirement::baseline_requirement_green_dragon_bank(case))
        .or_else(|| super::baseline_requirement::baseline_requirement_aio_teleport(case))
        .or_else(|| super::baseline_requirement::baseline_requirement_shop_buyout_betty(case))
        .or_else(|| super::baseline_requirement::baseline_requirement_climbing_boots(case))
        .expect("every core case has a baseline requirement")
}
