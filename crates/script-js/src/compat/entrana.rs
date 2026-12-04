use api::game_data::SelectedGameData;

/// The monk's restriction from `content/scripts/areas/area_port_sarim/scripts/monk_of_entrana.rs2:26-50`.
/// Categories at lines 27–49 apply to both the pack and worn equipment;
/// the `cannon_parts` category at line 50 applies to the pack alone.
pub(crate) fn restricted_item(selected: Option<&SelectedGameData>, id: i32, pack: bool) -> bool {
    let Some(category) = selected
        .and_then(|data| data.item_by_id(id))
        .and_then(|item| item.category.as_deref())
    else {
        return false;
    };
    match category {
        "armour_hands" | "weapon_staff" | "armour_helmet" | "armour_body" | "armour_legs"
        | "armour_shield" | "armour_cape" | "armour_godcape" | "weapon_slash" | "weapon_blunt"
        | "weapon_stab" | "weapon_crossbow" | "weapon_axe" | "weapon_pickaxe"
        | "weapon_javelin" | "weapon_2h_sword" | "weapon_spear" | "weapon_spiked"
        | "weapon_thrown" | "weapon_scythe" | "weapon_bow" | "weapon_claws" | "weapon_polearm" => {
            true
        }
        "cannon_parts" => pack,
        _ => false,
    }
}
