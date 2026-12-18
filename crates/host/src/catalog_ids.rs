use scenario::catalog_constants as shared;
use std::sync::{Arc, LazyLock};

pub(crate) const fn catalog_tile(tile: api::snapshot::WorldTile) -> (i32, i32, i32) {
    (tile.x, tile.z, tile.level)
}

static R289_GAME_DATA: LazyLock<Arc<api::game_data::SelectedGameData>> = LazyLock::new(|| {
    api::game_data::for_revision(client_adapter::io::ClientRevision::R289)
        .unwrap_or_else(|error| panic!("selected R289 game data unavailable: {error}"))
});

pub(crate) fn catalog_item_id(alias: &'static str) -> i32 {
    R289_GAME_DATA
        .item_by_alias(alias)
        .unwrap_or_else(|| panic!("selected R289 game data lacks item alias {alias:?}"))
        .id
}

pub const CORE_SCENARIOS: &str = "bone_burier|chicken_killer|chicken_killer_bank|thiever|alcher|alcher_defaults|alcher_custom|alcher_custom_alias|alcher_custom_name|alcher_ordered|alcher_large_batch|alcher_low|alcher_fire_battlestaff|alcher_swarm_drain|bank_fletcher|bank_fletcher_shafts|bank_fletcher_headless|bank_fletcher_string|bank_fletcher_cut_string|dart_fletcher|dart_fletcher_iron|herb_cleaner|herb_cleaner_named|herb_cleaner_empty_bank|gem_cutter|gem_cutter_named|door_opener|door_opener_gate|gnome_course|gnome_course_radius|wildy_agility|brimhaven_agility|flax_picker|superheater|superheater_steel|superheater_fire_battlestaff|superheater_silver_low_natures|vial_filler|vial_filler_east|potion_maker|potion_maker_named|tanner_bot|tanner_bot_hard|rune_crafter|rune_crafter_earth|mule_crafter|ardy_cakes|ardy_cakes_fight|ardy_thiever|ardy_thiever_fight|ardy_thiever_knight|gnome_chop|gnome_fletch_short|gnome_fletch_long|coal_trucks|cook_bot|cook_bot_lobster|smelter_bot|smelter_bot_steel|flax_spinner|flax_aio|flax_aio_pick|flax_aio_spin|herblore_secondaries|herblore_secondaries_newt|chaos_druid|chaos_druid_tower|chaos_druid_yanille|moss_giant|moss_giant_prepared|moss_giant_dart|hill_giant|auto_fighter|auto_fighter_mage|auto_fighter_range|rock_crab|rock_crab_range|green_dragon|green_dragon_prepared|green_dragon_mage_prepared|green_dragon_special|green_dragon_special_prepared|green_dragon_potions|green_dragon_potions_prepared|fire_giant|fire_giant_prepared|ardy_fighter|auto_fighter_bank|moss_giant_bank|hill_giant_bank|hill_giant_bank_prepared|chaos_druid_bank|ardy_fighter_bank|green_dragon_bank|green_dragon_bank_prepared|green_dragon_bank_default_prepared|green_dragon_tele|fire_giant_approach|fire_giant_bank|fire_giant_bank_prepared|fire_giant_camelot_prepared|aio_teleport|aio_teleport_falador|aio_teleport_no_staff|shop_buyout|shop_buyout_aubury|shop_buyout_lowe|shop_buyout_hickton|shop_buyout_harry|shop_buyout_betty|shop_buyout_gerrant|smithing_bot|smithing_bot_platebody|leather_crafter|leather_crafter_hard_body|firemaker|firemaker_oak|climbing_boots|climbing_boots_teleport|ranging_guild_round|ranging_guild_redeem|ranging_guild_bank|ranging_guild_full|brimhaven_moss_inspect_v1";
pub const CATALOG_COMMIT_A: &str = "100adccc037d9f6898080e1cad58fcfc43364775";
pub const CATALOG_COMMIT_B: &str = "8e7d965be2071d6ec65c3265e12af797082d720a";
/// High Level Alchemy pays 60% of shop cost: floor(2560 * 0.6) = 1536.
pub use scenario::catalog_constants::{
    ADAMANT_SCIMITAR_ALCH_COINS, HIGH_ALCH_MAGIC_XP, YEW_LONGBOW_ALCH_COINS,
};
/// Canonical 289 `magic_spells.dbrow`: Low needs 21 Magic and 31 client-scale
/// XP per cast; High needs 55 and 65. Low pays 40% of shop cost, High 60%.
pub const LOW_ALCH_LEVEL: i32 = 21;
pub const HIGH_ALCH_LEVEL: i32 = 55;
pub use scenario::catalog_constants::LOW_ALCH_MAGIC_XP;
/// High Level Alchemy pays 60% of shop cost: floor(50000 * 0.6) = 30000.
pub use scenario::catalog_constants::RUNE_CHAINBODY_HIGH_ALCH_COINS;
/// Low Level Alchemy pays 40% of shop cost: floor(50000 * 0.4) = 20000.
pub use scenario::catalog_constants::RUNE_CHAINBODY_LOW_ALCH_COINS;
/// Both selected catalogs require Attack 30 to wield a Fire battlestaff.
pub const FIRE_BATTLESTAFF_WIELD_ATTACK: i32 = 30;
/// Fire-rune staves, the default first: a spelled row proves the one it selected.
pub static ALCHER_FIRE_STAFFS: LazyLock<[i32; 2]> = LazyLock::new(|| {
    [
        catalog_item_id("staff_of_fire"),
        catalog_item_id("fire_battlestaff"),
    ]
});
/// Stock289 `rune_arrow`. MossGiant dart SETTINGS leave this unused on purpose.
/// Pinned `e2e/mossgiant-dart-test.ts` bank-only dart stack and food.
pub use scenario::catalog_constants::{
    MOSS_GIANT_DART_BANK_FOOD, MOSS_GIANT_DART_FIELD_RADIUS, MOSS_GIANT_DART_RANGED,
    MOSS_GIANT_DART_SUPPLY, WOODEN_DOOR_CLOSED_ID, WOODEN_DOOR_OPEN_ID, WOODEN_GATE_CLOSED_ID,
    WOODEN_GATE_OPEN_ID,
};
pub const LUMBRIDGE_DOOR: (i32, i32, i32) = catalog_tile(shared::LUMBRIDGE_DOOR);
pub const LUMBRIDGE_DOOR_STAND: (i32, i32, i32) = catalog_tile(shared::LUMBRIDGE_DOOR_STAND);
pub const LUMBRIDGE_GATE: (i32, i32, i32) = catalog_tile(shared::LUMBRIDGE_GATE);
pub const LUMBRIDGE_GATE_STAND: (i32, i32, i32) = catalog_tile(shared::LUMBRIDGE_GATE_STAND);
pub const GNOME_START: (i32, i32, i32) = catalog_tile(shared::GNOME_START);
pub const GNOME_RADIUS_START: (i32, i32, i32) = catalog_tile(shared::GNOME_RADIUS_WITNESS_TILE);
pub const GNOME_AFTER_LOG: (i32, i32, i32) = catalog_tile(shared::GNOME_AFTER_LOG);
pub const GNOME_GROUND_RETURN: (i32, i32, i32) = catalog_tile(shared::GNOME_GROUND_RETURN);
pub const GNOME_PIPE: (i32, i32, i32) = catalog_tile(shared::GNOME_PIPE);
pub const GNOME_SECOND_LOG_XP: i32 = 94;
pub const WILDY_START: (i32, i32, i32) = catalog_tile(shared::WILDY_START);
pub const WILDY_PIPE_DEST: (i32, i32, i32) = catalog_tile(shared::WILDY_PIPE_DEST);
pub const WILDY_ROPE_DEST: (i32, i32, i32) = catalog_tile(shared::WILDY_ROPE_DEST);
pub const WILDY_STONE_DEST: (i32, i32, i32) = catalog_tile(shared::WILDY_STONE_DEST);
pub const WILDY_LOG_DEST: (i32, i32, i32) = catalog_tile(shared::WILDY_LOG_DEST);
pub const WILDY_ROCKS_DEST: (i32, i32, i32) = catalog_tile(shared::WILDY_ROCKS_DEST);
pub const WILDY_LAP_XP: i32 = 586;
pub const WILDY_FURTHER_XP: i32 = 598;
pub const BRIMHAVEN_START: (i32, i32, i32) = catalog_tile(shared::BRIMHAVEN_START);
pub use scenario::catalog_constants::BRIMHAVEN_ARENA_VARP;
pub const FLAX_FIELD: (i32, i32, i32) = catalog_tile(shared::FLAX_FIELD);
pub const FLAX_FIELD_SCOPE: i32 = 12;
pub const FALADOR_CHICKENS: (i32, i32, i32) = catalog_tile(shared::FALADOR_CHICKENS);
pub const FALADOR_WEST_BANK: (i32, i32, i32) = (2946, 3369, 0);
pub const FALADOR_EAST_BANK: (i32, i32, i32) = catalog_tile(shared::FALADOR_EAST_BANK);
pub const FALADOR_FOUNTAIN: (i32, i32, i32) = catalog_tile(shared::FALADOR_FOUNTAIN);
pub const TANNER_IF: i32 = 679;
pub const SOFT_TAN_ALL_COM: i32 = 8686;
pub const HARD_TAN_ALL_COM: i32 = 8690;
pub const SHOPMAIN: i32 = 3824;
pub const AL_KHARID_BANK: (i32, i32, i32) = catalog_tile(shared::AL_KHARID_BANK);
pub const TANNER_STAND: (i32, i32, i32) = catalog_tile(shared::TANNER_STAND);
pub const DOMMIK_STAND: (i32, i32, i32) = (3316, 3192, 0);
pub const TEMPLE_Z: i32 = 4000;
pub const VARROCK_EAST_BANK: (i32, i32, i32) = catalog_tile(shared::VARROCK_EAST_BANK);
pub const RUNECRAFTER_AIR_RUINS: (i32, i32, i32) = catalog_tile(shared::RUNECRAFTER_AIR_RUINS);
pub const RUNECRAFTER_EARTH_RUINS: (i32, i32, i32) = catalog_tile(shared::RUNECRAFTER_EARTH_RUINS);
pub const MULECRAFTER_AIR_RUINS: (i32, i32, i32) = catalog_tile(shared::MULECRAFTER_AIR_RUINS);
pub const AIR_ALTAR: (i32, i32, i32) = (2841, 4829, 0);
pub const EARTH_ALTAR: (i32, i32, i32) = (2655, 4830, 0);
pub use scenario::catalog_constants::ARDY_CAKES_BALLAST_KNIVES;
pub const ARDY_CAKES_STAND: (i32, i32, i32) = catalog_tile(shared::ARDY_CAKES_STAND);
pub const ARDY_THIEVER_STAND: (i32, i32, i32) = catalog_tile(shared::ARDOUGNE_GUARD);
pub use scenario::catalog_constants::{
    AUTOCAST_ARMED_VALUE, AUTOCAST_MAGIC_VARP, AUTO_FIGHTER_MAGE_AIR_RUNES,
    AUTO_FIGHTER_MAGE_CASTS, AUTO_FIGHTER_MAGE_LEVEL,
};
pub const ARDY_BANK: (i32, i32, i32) = catalog_tile(shared::ARDY_BANK);
pub use scenario::catalog_constants::{COAL_BALLAST_KNIVES, GNOME_BALLAST_KNIVES, MAGIC_TREE_ID};
pub const GNOME_SOUTH_BANK_MAGIC_STAND: (i32, i32, i32) =
    catalog_tile(shared::GNOME_SOUTH_BANK_MAGIC_STAND);
pub const GNOME_SOUTH_BANK_MAGIC_TREE: (i32, i32, i32) =
    catalog_tile(shared::GNOME_SOUTH_BANK_MAGIC_TREE);

pub const GNOME_BANK_STAND: (i32, i32, i32) = catalog_tile(shared::GNOME_BANK_STAND);
pub const GNOME_BANK_STAIR_SOUTH: (i32, i32, i32) = catalog_tile(shared::GNOME_BANK_STAIR_SOUTH);
pub const COAL_MINE: (i32, i32, i32) = catalog_tile(shared::COAL_MINE);
pub const COAL_MINE_TRUCK_STAND: (i32, i32, i32) = catalog_tile(shared::COAL_MINE_TRUCK_STAND);
pub const SEERS_BANK: (i32, i32, i32) = catalog_tile(shared::SEERS_BANK);
pub use scenario::catalog_constants::COOKING_FIXTURE_LEVEL;
pub const CATHERBY_BANK: (i32, i32, i32) = catalog_tile(shared::CATHERBY_BANK);
pub const CATHERBY_RANGE_STAND: (i32, i32, i32) = catalog_tile(shared::CATHERBY_RANGE_STAND);
pub const AL_KHARID_FURNACE: (i32, i32, i32) = catalog_tile(shared::AL_KHARID_FURNACE);
pub const FLAX_SPINNER_BANK: (i32, i32, i32) = catalog_tile(shared::FLAX_SPINNER_BANK);
pub const FLAX_SPINNER_WHEEL: (i32, i32, i32) = catalog_tile(shared::FLAX_SPINNER_WHEEL);
pub const FLAX_AIO_BANK: (i32, i32, i32) = (2725, 3493, 0);
pub const EGG_FIELD: (i32, i32, i32) = catalog_tile(shared::EGG_FIELD);
pub const BETTY_SHOP: (i32, i32, i32) = catalog_tile(shared::BETTY_SHOP);
pub const CHAOS_DRUID_FIELD: (i32, i32, i32) = catalog_tile(shared::CHAOS_DRUID_FIELD);
pub const CHAOS_DRUID_TOWER_FIELD: (i32, i32, i32) = catalog_tile(shared::CHAOS_DRUID_TOWER_FIELD);
pub const CHAOS_DRUID_YANILLE_FIELD: (i32, i32, i32) =
    catalog_tile(shared::CHAOS_DRUID_YANILLE_FIELD);
/// ArdyCakes / ArdyThiever Flee kite tile. Fight mode must kill instead of landing here.
pub const ARDY_FLEE_TILE: (i32, i32, i32) = (2655, 3298, 0);
pub const MOSS_GIANT_SAFESPOT: (i32, i32, i32) = catalog_tile(shared::MOSS_GIANT_SAFESPOT);
pub const HILL_GIANT_PIT: (i32, i32, i32) = catalog_tile(shared::HILL_GIANT_PIT);
/// AutoFighter's BankRun withdraws food up to its declared `foodWithdraw`
/// default of 10.
pub use scenario::catalog_constants::AUTO_FIGHTER_BANK_RESTOCK;
/// ChaosDruidKiller's `tripPrepared` needs `foodWithdraw` (12) carried in the
/// field; below that its own first trip end is `prepare-trip`, so the bank cell
/// prepares the shortfall instead of a full pack.
pub use scenario::catalog_constants::CHAOS_DRUID_BANK_FOOD;
/// Bank cells prepare the pack below the card's own restock line so the bank
/// trip itself has to withdraw: MossGiant only banks once its food is gone.
/// Five Lobster matches the `moss_giant_bank` seed
/// (`crates/scenario/src/scenarios/combat/moss_giant.rs`).
pub use scenario::catalog_constants::MOSS_GIANT_BANK_FOOD;
pub use scenario::catalog_constants::{
    AUTO_FIGHTER_FOOD, CHAOS_DRUID_FOOD, HILL_GIANT_FOOD, MOSS_GIANT_FOOD,
};
/// Restock lines the other bank cards withdraw to: MossGiant's declared
/// `foodWithdraw` default 20 and HillGiant's 12 (8 carried + 4 withdrawn).
pub use scenario::catalog_constants::{HILL_GIANT_BANK_RESTOCK, MOSS_GIANT_BANK_RESTOCK};
pub const HILL_GIANT_BANK_PREPARED_RESTOCK: i32 = 12;
pub use scenario::catalog_constants::ROCK_CRAB_FOOD;
/// Camelot escape restock line; barrel prepared keeps `FIRE_GIANT_BANK_PREPARED_RESTOCK`.
pub use scenario::catalog_constants::{
    BANK_PRESSURE_PREPARED_LEVEL, COMBAT_ATTACK_LEVEL, FIRE_GIANT_CAMELOT_PREPARED_RESTOCK,
    GREEN_DRAGON_TELE_PREPARED_HP, GREEN_DRAGON_TELE_PREPARED_LEVEL,
    REMAINING_COMBAT_PREPARED_LEVEL,
};
/// Base GreenDragon's ordinary trip withdraws twenty Lobsters.
/// Special, potion, bank, and teleport cells retain their twelve-food inputs.
pub use scenario::catalog_constants::{
    FIRE_GIANT_BANK_PREPARED_INITIAL_FOOD, FIRE_GIANT_BANK_PREPARED_RESTOCK, FIRE_GIANT_FOOD,
    GREEN_DRAGON_BANK_PREPARED_FOOD, GREEN_DRAGON_BANK_PREPARED_RESTOCK, GREEN_DRAGON_BASE_FOOD,
    GREEN_DRAGON_FOOD,
};
pub const ROCK_CRAB_SPOT: (i32, i32, i32) = catalog_tile(shared::ROCK_CRAB_SPOT);
/// The dormant field resource the RockCrab branches wake: the frozen 289
/// content's `Rocks` NPC, which the source's own AI turns into the
/// `Rock Crab` target.
pub const ROCK_CRAB_DORMANT_NAME: &str = "Rocks";
/// Chebyshev radius around [`ROCK_CRAB_SPOT`] the dormant Rocks and the scoped
/// stand both live inside. The source's own `DEFAULT_SPOTS` field is smaller;
/// this stays the audited outer bound.
pub const ROCK_CRAB_FIELD_RADIUS: i32 = 50;
/// Dormant Rocks carried in the bounded per-frame projection: the nearest few
/// to the player, the ones this player can actually wake. A live frame can
/// hold more; only their index/tile identity is retained.
pub const DORMANT_ROCK_FACTS_MAX: usize = 8;
/// Inside the native visibility window while remaining outside dormant
/// RockCrab wake range; the live witness observes Rocks before Start.
pub const ROCK_CRAB_SAFE_STAND: (i32, i32, i32) = catalog_tile(shared::ROCK_CRAB_SAFE_STAND);
pub const GREEN_DRAGON_FIELD: (i32, i32, i32) = catalog_tile(shared::GREEN_DRAGON_FIELD);
pub const FIRE_GIANT_ROOM: (i32, i32, i32) = catalog_tile(shared::FIRE_GIANT_ROOM);
pub const WILDERNESS_MIN_Z: i32 = 3520;
pub const DUNGEON_MIN_Z: i32 = 9000;
/// `com_mode`: the combat-tab style varp the ranged branches set directly.
pub use scenario::catalog_constants::COMBAT_MODE_VARP;
/// `rapid`, the ranged style the range branches select through `setCombatMode`.
pub use scenario::catalog_constants::RAPID_COMBAT_MODE;
/// `%sa_energy`, the special-attack bar's 0-1000 pool.
pub use scenario::catalog_constants::SPECIAL_ENERGY_VARP as SA_ENERGY_VARP;
/// `%sa_attack`, set while a special is armed and cleared when the hit lands.
pub const SA_ARMED_VARP: i32 = 301;
pub const SA_ARMED_VALUE: i32 = 1;
/// Dragon dagger special cost, per the frozen card's own weapon table.
pub use scenario::catalog_constants::DRAGON_DAGGER_SPECIAL_COST;
/// Ranged level both range branches need before Start.
pub const RANGED_LEVEL: i32 = 40;
/// The bank stands the five bank cells have to reach. These are the frozen
/// cards' own declared walk targets (MossGiant `bankTile`, HillGiant
/// WEST_BANK, ChaosDruidKiller Edgeville `bankStand`) or the nearest bank the
/// card's own `nearestBank(here)` ranking resolves from its anchor (the two
/// Ardougne cards: East Ardougne, 3 tiles from `ARDY_BANK`).
pub const MOSS_GIANT_BANK: (i32, i32, i32) = catalog_tile(shared::MOSS_GIANT_BANK);
pub const HILL_GIANT_BANK: (i32, i32, i32) = catalog_tile(shared::VARROCK_WEST_BANK);
pub const CHAOS_DRUID_BANK: (i32, i32, i32) = (3094, 3491, 0);
pub const ARDOUGNE_EAST_BANK: (i32, i32, i32) = (2655, 3283, 0);
/// ArdyFighter's own DEFAULT_LOOT names, minus `clue scroll` (the card keeps
/// clue items in its deposit matcher and one id per scroll tier would be a
/// guess). These are the Guard drop-table rows the cards' lists were written
/// for: ArdyFighter's own loot list and the AutoFighter bank cell's injected
/// one.
/// The six verifiable Guard drops ArdyFighter lists in `DEFAULT_LOOT`
/// (`iron ore, steel arrow, body talisman, blood/chaos/nature rune`, whose
/// item names resolve to exactly these ids) and the class its bank trip
/// deposits. A clue-only or junk drop is not one of these.
pub static GUARD_DROP_IDS: LazyLock<[i32; 6]> = LazyLock::new(|| {
    [
        catalog_item_id("iron_ore"),
        catalog_item_id("steel_arrow"),
        catalog_item_id("body_talisman"),
        catalog_item_id("bloodrune"),
        catalog_item_id("chaosrune"),
        catalog_item_id("naturerune"),
    ]
});
/// Varrock teleport Magic level and the frozen GreenDragon rune recipe
/// (`Law×1 + Air×3 + Fire×1`). The cell carries three casts so one failed
/// click cannot starve the escape.
pub use scenario::catalog_constants::{
    FIRE_GIANT_BANK_RESTOCK, GREEN_DRAGON_BANK_RESTOCK, VARROCK_TELE_AIR, VARROCK_TELE_FIRE,
    VARROCK_TELE_LAW, VARROCK_TELE_MAGIC,
};
/// GreenDragon `bankTile` default (Edgeville), distinct from ChaosDruidKiller's
/// Edgeville stand at z=3491.
pub const GREEN_DRAGON_BANK: (i32, i32, i32) = (3094, 3493, 0);
/// FireGiantLogic `RAFT_STAND` / `WASHED_OUT` / `BARREL_BANK`.
pub const FIRE_GIANT_RAFT: (i32, i32, i32) = catalog_tile(shared::FIRE_GIANT_RAFT);
pub const FIRE_GIANT_WASH: (i32, i32, i32) = catalog_tile(shared::FIRE_GIANT_WASH);
pub const FIRE_GIANT_BANK: (i32, i32, i32) = catalog_tile(shared::FIRE_GIANT_BANK);
/// FireGiantLogic `ESCAPE_TELES.Camelot` land and Magic 45 / Air×5+Law×1.
pub const CAMELOT_TELE_LAND: (i32, i32, i32) = catalog_tile(shared::CAMELOT_TELE_LAND);
/// Source `teleStock` default 2 spare casts plus the one needed to leave.
pub use scenario::catalog_constants::{CAMELOT_AIR_CARRY, CAMELOT_LAW_CARRY, CAMELOT_TELE_STOCK};
pub use scenario::catalog_constants::{CAMELOT_TELE_AIR, CAMELOT_TELE_LAW, CAMELOT_TELE_MAGIC};
/// Frozen Varrock teleport land (the same tile FireGiant's Varrock escape uses).
pub const VARROCK_TELE_LAND: (i32, i32, i32) = catalog_tile(shared::VARROCK_TELE_LAND);
/// AIO Teleport start: Lumbridge bank, r8, so Varrock/Falador arrival is a
/// real tile change. Generated tele_coord `0_46_52_21_50` is Falador land.
pub const LUMBRIDGE_BANK: (i32, i32, i32) = catalog_tile(shared::LUMBRIDGE_BANK);
pub const FALADOR_TELE_LAND: (i32, i32, i32) = catalog_tile(shared::FALADOR_TELE_LAND);
pub use scenario::catalog_constants::FALADOR_TELE_MAGIC;
pub const AIO_LAW_PACK: i32 = 2;
pub const AIO_ELEMENT_PACK: i32 = 20;
pub const AIO_LAW_BANK: i32 = 200;
/// Frozen ShopBuyout presets: Aemad, Aubury, Lowe, Hickton, Harry, Betty, Gerrant.
pub const AEMAD_STAND: (i32, i32, i32) = catalog_tile(shared::AEMAD_STAND);
pub const AUBURY_STAND: (i32, i32, i32) = catalog_tile(shared::AUBURY_STAND);
pub const LOWE_STAND: (i32, i32, i32) = catalog_tile(shared::LOWE_STAND);
pub const HICKTON_STAND: (i32, i32, i32) = catalog_tile(shared::HICKTON_STAND);
pub const HARRY_STAND: (i32, i32, i32) = catalog_tile(shared::HARRY_STAND);
/// Frozen shopPresets Betty stand (3012,3258) — not herblore BETTY_SHOP 3259.
pub const BETTY_STAND: (i32, i32, i32) = catalog_tile(shared::BETTY_STAND);
pub const GERRANT_STAND: (i32, i32, i32) = catalog_tile(shared::GERRANT_STAND);
/// Frozen Gerrant bankStand / Draynor operable approach (not canonical 3093,3243).
pub const DRAYNOR_BANK: (i32, i32, i32) = catalog_tile(shared::DRAYNOR_BANK_APPROACH);
pub use scenario::catalog_constants::SHOP_BUYOUT_COIN_SEED as SHOP_COIN_BANK;
/// Varrock West anvil used by SmithingBot. Bronze platebody is Smithing 18,
/// not the audit's copied Smithing 1 (dagger) seed.
pub const VARROCK_WEST_BANK: (i32, i32, i32) = catalog_tile(shared::VARROCK_WEST_BANK);
pub const VARROCK_ANVIL: (i32, i32, i32) = catalog_tile(shared::VARROCK_ANVIL);
pub const BRONZE_PLATEBODY_SMITHING: i32 = 18;
pub const SMITH_BAR_BANK: i32 = 28;
/// Selected 274 leather-interface identity. 289 mismatch is LIVE unavailable,
/// not a new native.
pub const LEATHER_IF: i32 = 2311;
pub const LEATHER_GLOVES_MAKE10: i32 = 8636;
pub const HARD_LEATHER_CRAFTING: i32 = 28;
pub const LEATHER_BANK: i32 = 28;
pub const THREAD_BANK: i32 = 100;
pub const OAK_FIREMAKING: i32 = 15;
pub const FIRE_LOG_BANK: i32 = 28;
/// Posted native `FIRE_PLOTS` Varrock East AABB (not frozen FIRE_SPOTS).
pub const FIRE_PLOT_VARROCK_EAST_X0: i32 = 3235;
pub const FIRE_PLOT_VARROCK_EAST_X1: i32 = 3275;
pub const FIRE_PLOT_VARROCK_EAST_Z0: i32 = 3418;
pub const FIRE_PLOT_VARROCK_EAST_Z1: i32 = 3432;
/// ClimbingBoots native witness (frozen `ClimbingBoots.ts` + clean 289 pack).
/// Tenzing's standing targets: Falador West bank stand, the hut door, and the
/// inside tile he is bought from. These are route targets, never PASS
/// predicates. Boots id 3105 and the 12-coin pair come from
/// `death_sherpa.rs2` (inv_del(coins,12) + inv_add(death_climbingboots,1)).
pub use scenario::catalog_constants::CLIMBING_BOOTS_PAIR_COINS;
pub const TENZING_HUT_DOOR: (i32, i32, i32) = catalog_tile(shared::TENZING_DOOR);
pub const TENZING_INSIDE: (i32, i32, i32) = catalog_tile(shared::TENZING_INSIDE);
pub use scenario::catalog_constants::TENZING_NAME;
/// `useTeleport`/`runeStock` bounds and the Falador cast cost. Magic below 37
/// walks even with useTeleport=true, so the teleport cell must prove a real
/// cast: magic XP plus a Law/Air/Water spend and a landing, not the option.
pub const CLIMBING_BOOTS_RUNE_STOCK_MIN: i32 = 1;
pub use scenario::catalog_constants::{
    CLIMBING_BOOTS_TELE_PACK_COINS, CLIMBING_BOOTS_WALK_PACK_COINS,
};
