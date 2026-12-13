//! The step and predicate handler tables that the compiler dispatches on.

use super::{
    acquire, cast, combat, common, gather, herd, interact, npc_area, partner, predicate_chat,
    predicate_player, predicate_scene, progress_predicates, prompt, s2, seek, setting, talk,
    thieve, use_on, wait, walk,
};

pub fn handlers() -> &'static [crate::quester::compile::StepHandler] {
    static HANDLERS: &[crate::quester::compile::StepHandler] = &[
        crate::quester::compile::StepHandler {
            kind: "walk",
            version: 1,
            advance: crate::quester::compile::AdvanceClass::Default,
            args_schema: crate::quester::schema::args_schema::<walk::WalkArgs>(),
            compile: walk::compile_walk,
        },
        crate::quester::compile::step!("seek", 1, Default, seek::Args, seek::compile),
        crate::quester::compile::step!("talk", 1, Explicit, talk::TalkArgs, talk::compile_talk),
        crate::quester::compile::step!(
            "interact",
            1,
            Explicit,
            interact::InteractArgs,
            interact::compile_interact
        ),
        crate::quester::compile::step!("herd", 1, Explicit, herd::Args, herd::compile),
        crate::quester::compile::step!(
            "use_on",
            1,
            Explicit,
            use_on::UseOnArgs,
            use_on::compile_use_on
        ),
        crate::quester::compile::step!("cast", 1, Explicit, cast::CastArgs, cast::compile_cast),
        crate::quester::compile::step!(
            "acquire",
            1,
            Default,
            acquire::AcquireArgs,
            acquire::compile_acquire
        ),
        crate::quester::compile::step!("wait", 1, Default, wait::WaitArgs, wait::compile_wait),
        crate::quester::compile::step!("bank", 1, Default, s2::BankArgs, s2::compile_bank),
        crate::quester::compile::step!("buy", 1, Default, s2::BuyArgs, s2::compile_buy),
        crate::quester::compile::step!("make", 1, Explicit, s2::MakeArgs, s2::compile_make),
        crate::quester::compile::step!("equip", 1, Default, s2::EquipArgs, s2::compile_equip),
        crate::quester::compile::step!("unequip", 1, Default, s2::EquipArgs, s2::compile_unequip),
        crate::quester::compile::step!("loadout", 1, Default, s2::LoadoutArgs, s2::compile_loadout),
        crate::quester::compile::step!(
            "setting",
            1,
            Default,
            setting::SettingArgs,
            setting::compile_setting
        ),
        crate::quester::compile::step!("combat", 1, Explicit, combat::CombatArgs, combat::compile),
        crate::quester::compile::step!("partner", 1, Default, partner::Args, partner::compile),
        crate::quester::compile::step!("gather", 1, Explicit, gather::Args, gather::compile),
        crate::quester::compile::step!("thieve", 1, Explicit, thieve::Args, thieve::compile),
        crate::quester::compile::step!(
            "answer_count",
            1,
            Explicit,
            prompt::AnswerCountArgs,
            prompt::compile_answer_count
        ),
        crate::quester::compile::step!(
            "if_button",
            1,
            Explicit,
            prompt::IfButtonArgs,
            prompt::compile_if_button
        ),
    ];
    HANDLERS
}

pub fn predicate_handlers() -> &'static [crate::quester::compile::PredicateHandler] {
    static HANDLERS: &[crate::quester::compile::PredicateHandler] = &[
        crate::quester::compile::fact!(
            "has_item",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_player::ObjArg,
            predicate_player::compile_has_item
        ),
        crate::quester::compile::fact!(
            "near",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_scene::NearArg,
            predicate_scene::compile_near
        ),
        crate::quester::compile::fact!(
            "message",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_chat::MessageArg,
            predicate_chat::compile_message
        ),
        crate::quester::compile::fact!(
            "message_state",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_chat::MessageStateArg,
            predicate_chat::compile_message_state
        ),
        crate::quester::compile::fact!(
            "quest_colour",
            1,
            crate::quester::compile::ProgressRead::Colour,
            predicate_player::ColourArg,
            predicate_player::compile_quest_colour
        ),
        crate::quester::compile::fact!(
            "in_combat",
            1,
            crate::quester::compile::ProgressRead::None,
            common::NoArgs,
            predicate_scene::compile_in_combat
        ),
        crate::quester::compile::fact!(
            "npc_present",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_scene::NpcArg,
            predicate_scene::compile_npc_present
        ),
        crate::quester::compile::fact!(
            "npc_near",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_scene::NpcNearArg,
            predicate_scene::compile_npc_near
        ),
        crate::quester::compile::fact!(
            "npc_in_area",
            1,
            crate::quester::compile::ProgressRead::None,
            npc_area::Args,
            npc_area::compile
        ),
        crate::quester::compile::fact!(
            "loc_present",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_scene::LocArg,
            predicate_scene::compile_loc_present
        ),
        crate::quester::compile::fact!(
            "ground_item_near",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_scene::GroundArg,
            predicate_scene::compile_ground_item_near
        ),
        crate::quester::compile::fact!(
            "modal_open",
            1,
            crate::quester::compile::ProgressRead::None,
            common::NoArgs,
            predicate_scene::compile_modal_open
        ),
        crate::quester::compile::fact!(
            "chat_page_open",
            1,
            crate::quester::compile::ProgressRead::None,
            common::NoArgs,
            predicate_scene::compile_chat_page_open
        ),
        crate::quester::compile::fact!(
            "members_world",
            1,
            crate::quester::compile::ProgressRead::None,
            common::NoArgs,
            predicate_scene::compile_members_world
        ),
        crate::quester::compile::fact!(
            "item_count_at_least",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_player::CountArg,
            predicate_player::compile_item_count_at_least
        ),
        crate::quester::compile::fact!(
            "worn",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_player::ObjArg,
            predicate_player::compile_worn
        ),
        crate::quester::compile::fact!(
            "on_level",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_scene::LevelArg,
            predicate_scene::compile_on_level
        ),
        crate::quester::compile::fact!(
            "in_area",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_scene::AreaArg,
            predicate_scene::compile_in_area
        ),
        crate::quester::compile::fact!(
            "npc_absent",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_scene::NpcArg,
            predicate_scene::compile_npc_absent
        ),
        crate::quester::compile::fact!(
            "skill_at_least",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_player::SkillArg,
            predicate_player::compile_skill_at_least
        ),
        crate::quester::compile::fact!(
            "hp_fraction_below",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_player::FractionArg,
            predicate_player::compile_hp_fraction_below
        ),
        crate::quester::compile::fact!(
            "prayer_points_at_least",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_scene::LevelArg,
            predicate_player::compile_prayer_points_at_least
        ),
        crate::quester::compile::fact!(
            "prayer_active",
            1,
            crate::quester::compile::ProgressRead::None,
            predicate_player::PrayerArg,
            predicate_player::compile_prayer_active
        ),
        crate::quester::compile::fact!(
            "combat_end",
            1,
            crate::quester::compile::ProgressRead::None,
            combat::CombatEndArgs,
            combat::compile_end_predicate
        ),
        crate::quester::compile::fact!(
            "stage_in",
            1,
            crate::quester::compile::ProgressRead::Journal,
            progress_predicates::StageInArgs,
            progress_predicates::compile_stage_in
        ),
        crate::quester::compile::fact!(
            "flag",
            1,
            crate::quester::compile::ProgressRead::Journal,
            progress_predicates::FlagArgs,
            progress_predicates::compile_flag
        ),
        crate::quester::compile::fact!(
            "bank_known",
            1,
            crate::quester::compile::ProgressRead::None,
            common::NoArgs,
            s2::compile_bank_known
        ),
        crate::quester::compile::fact!(
            "bank_has",
            1,
            crate::quester::compile::ProgressRead::None,
            s2::BankHasArgs,
            s2::compile_bank_has
        ),
        crate::quester::compile::fact!(
            "loadout_ready",
            1,
            crate::quester::compile::ProgressRead::None,
            s2::LoadoutArgs,
            s2::compile_loadout_ready
        ),
        crate::quester::compile::fact!(
            "retaliate",
            1,
            crate::quester::compile::ProgressRead::None,
            setting::SettingArgs,
            setting::compile_predicate
        ),
        crate::quester::compile::fact!(
            "equipment_only",
            1,
            crate::quester::compile::ProgressRead::None,
            s2::EquipmentOnlyArgs,
            s2::compile_equipment_only
        ),
        crate::quester::compile::fact!(
            "pack_only",
            1,
            crate::quester::compile::ProgressRead::None,
            s2::PackOnlyArgs,
            s2::compile_pack_only
        ),
        crate::quester::compile::fact!(
            "partner_item_count_at_least",
            1,
            crate::quester::compile::ProgressRead::None,
            partner::PartnerItemCountArgs,
            partner::compile_partner_item_count
        ),
    ];
    HANDLERS
}
