//! Evidence naming for every [`Proof`] variant: the JSON `predicate` field
//! strings, split into per-family helpers.

use super::Proof;

impl Proof {
    /// The predicate's evidence name (also the JSON `predicate` field).
    pub fn name(&self) -> String {
        match self {
            Proof::Item { .. }
            | Proof::ItemAtMost { .. }
            | Proof::ItemId { .. }
            | Proof::ItemIdAtMost { .. }
            | Proof::ProductDelta { .. }
            | Proof::InputConsumed { .. }
            | Proof::ItemIdAny { .. }
            | Proof::ItemIdInFullPack { .. }
            | Proof::ClueReplaced { .. } => name_inventory(self),
            Proof::ClueProtectWindow { .. }
            | Proof::EquipmentId { .. }
            | Proof::BankItem { .. }
            | Proof::BankItemAtMost { .. }
            | Proof::BankItemId { .. }
            | Proof::BankItemIdAny { .. }
            | Proof::BankItemIdAtMost { .. }
            | Proof::BankClosed
            | Proof::BankOpen => name_bank(self),
            Proof::AmountPrompt
            | Proof::CameraDelta
            | Proof::MenuHasEntry { .. }
            | Proof::ActorChatStyle { .. }
            | Proof::OverheadText { .. }
            | Proof::OverheadTextLifetime { .. }
            | Proof::SideTabAvailable { .. }
            | Proof::ChatClosed => name_interface(self),
            Proof::Arrived { .. }
            | Proof::ArrivedNear { .. }
            | Proof::ArrivedRing { .. }
            | Proof::VisitedWithin { .. } => name_arrived(self),
            Proof::ScriptReceipt { .. }
            | Proof::ScriptRunning
            | Proof::ScriptIdle
            | Proof::EssenceMine
            | Proof::ChatChoice
            | Proof::QuestDone { .. }
            | Proof::TutorialClosed
            | Proof::ActiveContinue => name_lifecycle(self),
            Proof::NoActiveContinue
            | Proof::Varp { .. }
            | Proof::VarpExact { .. }
            | Proof::VarbitEquals { .. }
            | Proof::Stat { .. }
            | Proof::StatAtMost { .. }
            | Proof::Chat { .. }
            | Proof::FreshTutorial => name_stats(self),
            Proof::FreshChat { .. }
            | Proof::FreshChatSincePreviousStep { .. }
            | Proof::FreshQuestCompletion { .. }
            | Proof::WorldSpeedChanged { .. }
            | Proof::StatXpGain { .. }
            | Proof::FreshStatXpGain { .. }
            | Proof::XpDelta { .. } => name_freshness(self),
            Proof::NpcAt { .. }
            | Proof::NpcNear { .. }
            | Proof::NpcIdsAbsentNear { .. }
            | Proof::GroundItemIdsAbsentNear { .. }
            | Proof::NpcNameNear { .. }
            | Proof::NpcNameTargetingLocal { .. }
            | Proof::NpcNameUnengagedInSight { .. }
            | Proof::LocalTargetingNpcName { .. } => name_npcs(self),
            Proof::LocIdNear { .. }
            | Proof::LocActionNear { .. }
            | Proof::LoggedOut
            | Proof::IngameScene2
            | Proof::RenderViewReady { .. }
            | Proof::All(_) => name_locations(self),
        }
    }
}

/// Evidence names for the inventory predicates.
fn name_inventory(proof: &Proof) -> String {
    match proof {
        Proof::Item { name, count } => format!("has_item({name})>={count}"),
        Proof::ItemAtMost { name, count } => format!("has_item({name})<={count}"),
        Proof::ItemId { id, count } => format!("has_item_id({id})>={count}"),
        Proof::ItemIdAtMost { id, count } => format!("has_item_id({id})<={count}"),
        Proof::ProductDelta { id, count } => format!("product_delta({id})>={count}"),
        Proof::InputConsumed { id, count } => format!("input_consumed({id})>={count}"),
        Proof::ItemIdAny { ids, count } => format!(
            "has_item_id_any({})>={count}",
            ids.iter().map(i32::to_string).collect::<Vec<_>>().join(",")
        ),
        Proof::ItemIdInFullPack { id, count } => {
            format!("has_item_id({id})>={count}_in_full_pack")
        }
        Proof::ClueReplaced { seeded } => format!("clue_replaced({seeded})"),
        _ => unreachable!("name_inventory covers the inventory family"),
    }
}

/// Evidence names for the bank and clue-guard predicates.
fn name_bank(proof: &Proof) -> String {
    match proof {
        Proof::ClueProtectWindow { seeded } => format!("clue_protect_window({seeded})"),
        Proof::EquipmentId { id } => format!("has_equipment_id({id})"),
        Proof::BankItem { name, count } => format!("fresh_bank_item({name})>={count}"),
        Proof::BankItemAtMost { name, count } => format!("fresh_bank_item({name})<={count}"),
        Proof::BankItemId { id, count } => format!("fresh_bank_item_id({id})>={count}"),
        Proof::BankItemIdAny { ids, count } => format!(
            "fresh_bank_item_id_any({})>={count}",
            ids.iter()
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
                .join(",")
        ),
        Proof::BankItemIdAtMost { id, count } => {
            format!("fresh_bank_item_id({id})<={count}")
        }
        Proof::BankClosed => "bank_closed".to_string(),
        Proof::BankOpen => "bank_open".to_string(),
        _ => unreachable!("name_bank covers the bank family"),
    }
}

/// Evidence names for the interface predicates.
fn name_interface(proof: &Proof) -> String {
    match proof {
        Proof::AmountPrompt => "amount_prompt".to_string(),
        Proof::CameraDelta => "camera_delta".to_string(),
        Proof::MenuHasEntry { operation, target } => {
            format!("menu_has_entry({operation:?},{target:?})")
        }
        Proof::ActorChatStyle {
            actor,
            colour,
            effect,
        } => {
            format!("actor_chat_style({actor:?},{colour},{effect})")
        }
        Proof::OverheadText { actor, text } => format!("overhead_text({actor:?},{text:?})"),
        Proof::OverheadTextLifetime { actor, text } => {
            format!("overhead_text_lifetime({actor:?},{text:?})")
        }
        Proof::SideTabAvailable { index } => format!("side_tab({index})_available"),
        Proof::ChatClosed => "chat_closed".to_string(),
        _ => unreachable!("name_interface covers the interface family"),
    }
}

/// Evidence names for the arrival and tile predicates.
fn name_arrived(proof: &Proof) -> String {
    match proof {
        Proof::Arrived { x, z, level } => format!("arrived({x},{z},{level})"),
        Proof::ArrivedNear {
            x,
            z,
            level,
            radius,
        } => format!("arrived_near({x},{z},{level},{radius})"),
        Proof::ArrivedRing {
            x,
            z,
            level,
            min,
            max,
        } => format!("arrived_ring({x},{z},{level},{min}..={max})"),
        Proof::VisitedWithin {
            min_x,
            max_x,
            min_z,
            max_z,
            level,
        } => format!("visited_within({min_x}..={max_x},{min_z}..={max_z},{level})"),
        _ => unreachable!("name_arrived covers the arrival family"),
    }
}

/// Evidence names for the lifecycle and receipt predicates.
fn name_lifecycle(proof: &Proof) -> String {
    match proof {
        Proof::ScriptReceipt { prefix } => format!("script_receipt({prefix})"),
        Proof::ScriptRunning => "script_running".to_string(),
        Proof::ScriptIdle => "script_idle".to_string(),
        Proof::EssenceMine => "in_essence_mine".to_string(),
        Proof::ChatChoice => "chat_choice".to_string(),
        Proof::QuestDone { name } => format!("quest_done({name})"),
        Proof::TutorialClosed => "tutorial_closed".to_string(),
        Proof::ActiveContinue => "active_continue".to_string(),
        _ => unreachable!("name_lifecycle covers the lifecycle family"),
    }
}

/// Evidence names for the stat, varp and chat predicates.
fn name_stats(proof: &Proof) -> String {
    match proof {
        Proof::NoActiveContinue => "no_active_continue".to_string(),
        Proof::Varp { id, min } => format!("varp({id})>={min}"),
        Proof::VarpExact { id, value } => format!("varp({id})=={value}"),
        Proof::VarbitEquals { id, value, .. } => format!("varbit({id})=={value}"),
        Proof::Stat { id, min } => format!("stat({id})>={min}"),
        Proof::StatAtMost { id, max } => format!("stat({id})<={max}"),
        Proof::Chat { needle } => format!("chat(contains \"{needle}\")"),
        Proof::FreshTutorial => format!(
            "fresh_chat(contains \"{}\")",
            crate::tutorial::TUTORIAL_CHAT_NEEDLE
        ),
        _ => unreachable!("name_stats covers the stats family"),
    }
}

/// Evidence names for the freshness and XP predicates.
fn name_freshness(proof: &Proof) -> String {
    match proof {
        Proof::FreshChat { needle } => format!("fresh_chat(contains \"{needle}\")"),
        Proof::FreshChatSincePreviousStep { needle } => {
            format!("fresh_chat_since_previous_step(contains \"{needle}\")")
        }
        Proof::FreshQuestCompletion {
            chat_needle,
            main_root_component_id,
            component_id,
            text,
        } => format!(
            "fresh_quest_completion(chat contains \"{chat_needle}\",main={main_root_component_id}/{component_id}=\"{text}\")"
        ),
        Proof::WorldSpeedChanged { ms } => format!("world_speed_changed({ms}ms)"),
        Proof::StatXpGain { id, min } => format!("stat_xp_gain({id})>={min}"),
        Proof::FreshStatXpGain { id, min } => {
            format!("fresh_stat_xp_gain({id})>={min}")
        }
        Proof::XpDelta { id, min } => format!("xp_delta({id})>={min}"),
        _ => unreachable!("name_freshness covers the freshness family"),
    }
}

/// Evidence names for the NPC predicates.
fn name_npcs(proof: &Proof) -> String {
    match proof {
        Proof::NpcAt { r#type, x, z } => format!("npc({type})@({x},{z})"),
        Proof::NpcNear { r#type, radius } => format!("npc_near({type},{radius})"),
        Proof::NpcIdsAbsentNear { ids, radius } => {
            format!(
                "npc_ids_absent_near({},{radius})",
                ids.iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        Proof::GroundItemIdsAbsentNear {
            ids,
            x,
            z,
            level,
            radius,
        } => {
            format!("ground_item_ids_absent_near({ids:?},{x},{z},{level},r{radius})")
        }
        Proof::NpcNameNear {
            name,
            x,
            z,
            level,
            radius,
        } => format!("npc_name({name})@({x},{z},{level},r{radius})"),
        Proof::NpcNameTargetingLocal { name } => {
            format!("npc_name({name})_targeting_local")
        }
        Proof::NpcNameUnengagedInSight { name, radius } => {
            format!("npc_name({name})_unengaged_in_sight(r{radius})")
        }
        Proof::LocalTargetingNpcName { name } => {
            format!("local_targeting_npc_name({name})")
        }
        _ => unreachable!("name_npcs covers the NPC family"),
    }
}

/// Evidence names for the loc, state and aggregate predicates.
fn name_locations(proof: &Proof) -> String {
    match proof {
        Proof::LocIdNear {
            id,
            x,
            z,
            level,
            radius,
        } => format!("loc_id({id})@({x},{z},{level},r{radius})"),
        Proof::LocActionNear {
            id,
            x,
            z,
            level,
            radius,
            action,
            present,
        } => {
            let rel = if *present { "has" } else { "lacks" };
            format!("loc_id({id})@({x},{z},{level},r{radius})_{rel}_{action}")
        }
        Proof::LoggedOut => "logged_out".to_string(),
        Proof::IngameScene2 => "ingame_scene_2".to_string(),
        Proof::RenderViewReady {
            x,
            z,
            level,
            orbit_yaw,
            orbit_pitch,
        } => format!("render_view_ready({x},{z},{level},yaw={orbit_yaw},pitch={orbit_pitch})"),
        Proof::All(proofs) => format!("all({} predicates)", proofs.len()),
        _ => unreachable!("name_locations covers the loc family"),
    }
}
