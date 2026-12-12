//! Bounded memory accounts for the game-data initializer the producer charges.

use crate::map::producer::{charge_product, charge_sum};
use crate::map::MapError;

/// Source facts from api/data/game-data/{274,289,377}.json: uncompressed file
/// bytes, JSON object/array-element counts, decoded UTF-8 string bytes,
/// item-index extent, and the catalogue rows copied by this job.
#[derive(Clone, Copy)]
pub(super) struct GameDataSourceBounds {
    pub(super) json_bytes: usize,
    pub(super) json_objects: usize,
    pub(super) array_items: usize,
    pub(super) string_bytes: usize,
    pub(super) item_index_len: usize,
    pub(super) consumption_rows: usize,
    pub(super) quest_start_rows: usize,
    pub(super) npc_placement_rows: usize,
}

const GAME_DATA_274_BOUNDS: GameDataSourceBounds = GameDataSourceBounds {
    json_bytes: 6_038_060,
    json_objects: 25_738,
    array_items: 31_562,
    string_bytes: 2_138_078,
    item_index_len: 3_894,
    consumption_rows: 262,
    quest_start_rows: 43,
    npc_placement_rows: 7_322,
};

const GAME_DATA_289_BOUNDS: GameDataSourceBounds = GameDataSourceBounds {
    json_bytes: 7_087_637,
    json_objects: 29_383,
    array_items: 36_128,
    string_bytes: 2_533_683,
    item_index_len: 4_089,
    consumption_rows: 262,
    quest_start_rows: 44,
    npc_placement_rows: 8_141,
};

const GAME_DATA_377_BOUNDS: GameDataSourceBounds = GameDataSourceBounds {
    json_bytes: 13_329_389,
    json_objects: 48_055,
    array_items: 63_243,
    string_bytes: 4_912_526,
    item_index_len: 7_956,
    consumption_rows: 265,
    quest_start_rows: 50,
    npc_placement_rows: 11_662,
};

const GAME_DATA_READ_BUFFER_BYTES: usize = 64 * 1024;
/// flate2 reads through a private BufReader with a 32 KiB input buffer in both
/// 1.1.9 (bufreader.rs:40) and 1.1.10 (bufreader.rs:42), so the earlier 8 KiB
/// charge undercounted the read; the dependency update did not grow it.
const GZIP_READ_BUFFER_BYTES: usize = 32 * 1024;
/// miniz_oxide 0.9.1's boxed InflateState measured 43,296 bytes on x86_64.
/// Its 32 KiB dictionary and three lookup/Huffman tables fit this 64 KiB bound.
const GZIP_INFLATE_STATE_BOUND_BYTES: usize = 64 * 1024;
/// Every heap-stored object row in SelectedGameData is covered by this compiled
/// maximum; inline child objects are already part of their containing row or
/// the separately charged root. Update this list when the source schema adds
/// an allocated row type. Fourfold capacity headroom is applied below.
const GAME_DATA_TYPED_OBJECT_ROW_BYTES: usize = {
    use api_read::game_data as data;
    use std::mem::{align_of, size_of};

    let rows = [
        size_of::<data::GameItem>(),
        size_of::<data::NamedFact>(),
        size_of::<data::StatChange>(),
        size_of::<data::StatHeal>(),
        size_of::<data::ConsumptionFact>(),
        size_of::<Vec<data::NamedFact>>() + size_of::<i32>() + align_of::<Vec<data::NamedFact>>(),
        size_of::<data::SpecialBar>(),
        size_of::<data::SpecialWeapon>(),
        size_of::<data::TeleportSpell>(),
        size_of::<data::UtilitySpell>(),
        size_of::<data::SpellRune>(),
        size_of::<data::SpellFact>(),
        size_of::<data::StaffRune>(),
        size_of::<data::StaffFact>(),
        size_of::<data::DropItem>(),
        size_of::<data::DropTable>(),
        size_of::<data::HerbFact>(),
        size_of::<data::PrayerFact>(),
        size_of::<data::PickaxeShopFact>(),
        size_of::<data::EquipmentNameCandidate>(),
        size_of::<data::EquipmentNameEntry>(),
        size_of::<data::QuestItemAlias>(),
        size_of::<data::QuestSkillGate>(),
        size_of::<data::QuestIdentityRow>(),
        size_of::<data::QuestCoverageRecord>(),
        size_of::<data::JournalStageKeyProof>(),
        size_of::<data::QuestStartRow>(),
        size_of::<data::StyleSequenceFact>(),
        size_of::<data::StyleSpotanimFact>(),
        size_of::<data::CombatTabFact>(),
        size_of::<data::MeleeModeFact>(),
        size_of::<data::RangedWeaponFact>(),
        size_of::<data::RangedAmmoFact>(),
        size_of::<data::RangedModeFact>(),
        size_of::<data::WeaponStyleFact>(),
        size_of::<data::NpcNameRow>(),
        size_of::<data::LocNameRow>(),
        size_of::<data::ApTriggers>(),
        size_of::<api_read::shop_facts::ShopStockFacts>(),
        size_of::<api_read::shop_facts::ShopStockRow>(),
        size_of::<api_read::shop_facts::ShopStockItem>(),
        size_of::<data::NpcPlacementRow>(),
        size_of::<data::ObjSpawn>(),
        size_of::<data::KaramjaSpawn>(),
        size_of::<data::TrailParam>(),
        size_of::<data::TrailMembershipRow>(),
        size_of::<data::TrailChallengeAnswer>(),
        size_of::<data::TalkKeyTalkRow>(),
        size_of::<data::TalkKeyKeyRow>(),
        size_of::<data::TalkKeyCoverageRecord>(),
        size_of::<data::TrioGiverRow>(),
        size_of::<data::TrioGiverCoverageRecord>(),
        size_of::<data::SeekDirection>(),
        size_of::<data::DirectionSeekFacts>(),
        size_of::<api_read::combination_lock::CombinationLockFacts>(),
        size_of::<api_read::combination_lock::CombinationLock>(),
        size_of::<api_read::combination_lock::CombinationAnswer>(),
        size_of::<api_read::combination_lock::RiddleReading>(),
        size_of::<data::GatherResourceOption>(),
        size_of::<data::GatherSiteOption>(),
        size_of::<data::GatherSiteRequirement>(),
        size_of::<data::GatherSiteKey>(),
        size_of::<api_read::crossing_dialogue::CrossingDialogue>(),
        size_of::<api_read::crossing_dialogue::Answer>(),
        size_of::<api_read::crossing_dialogue::Condition>(),
        size_of::<api_read::crossing_dialogue::Step>(),
        size_of::<api_read::crossing_dialogue::Write>(),
        size_of::<api_read::crossing_dialogue::ChanceRetry>(),
        size_of::<api_read::prereq_steps::PrereqStep>(),
        size_of::<api_read::prereq_steps::PrereqCrossing>(),
        size_of::<api_read::prereq_steps::RefusalPage>(),
        size_of::<api_read::prereq_steps::PrereqPrecondition>(),
        size_of::<api_read::prereq_steps::TalkBranch>(),
        size_of::<api_read::prereq_steps::AfterRule>(),
        size_of::<api_read::prereq_steps::ReviewedWrite>(),
        size_of::<api_read::prereq_steps::PrereqJournal>(),
        size_of::<api_read::prereq_steps::JournalRule>(),
        size_of::<api_read::named_banks::BankPlacement>(),
        size_of::<api_read::cook_locations::CookSurface>(),
        size_of::<api_read::gather_methods::MiningHazard>(),
    ];
    let mut maximum = 0;
    let mut index = 0;
    while index < rows.len() {
        if rows[index] > maximum {
            maximum = rows[index];
        }
        index += 1;
    }
    maximum
};
pub(super) const VECTOR_CAPACITY_HEADROOM: usize = 4;

pub(super) fn game_data_source_bounds(revision: u16) -> Result<GameDataSourceBounds, MapError> {
    match revision {
        274 => Ok(GAME_DATA_274_BOUNDS),
        289 => Ok(GAME_DATA_289_BOUNDS),
        377 => Ok(GAME_DATA_377_BOUNDS),
        _ => Err(MapError::Invalid("unsupported game data revision")),
    }
}

pub(super) fn game_data_retained_owner_bound(
    source: GameDataSourceBounds,
) -> Result<usize, MapError> {
    let typed_row_capacity =
        charge_product(VECTOR_CAPACITY_HEADROOM, GAME_DATA_TYPED_OBJECT_ROW_BYTES)?;
    let object_rows = charge_product(source.json_objects, typed_row_capacity)?;
    let root_object = std::mem::size_of::<api_read::game_data::SelectedGameData>();
    let array_slots = charge_product(
        charge_product(VECTOR_CAPACITY_HEADROOM, source.array_items)?,
        std::mem::size_of::<String>(),
    )?;
    let parsed_strings = charge_product(VECTOR_CAPACITY_HEADROOM, source.json_bytes)?;
    let item_index = charge_product(source.item_index_len, std::mem::size_of::<Option<usize>>())?;
    let food_rows = charge_product(
        2 * source.consumption_rows,
        std::mem::size_of::<(i32, String, i32)>(),
    )?;
    let food_hash_entries = charge_product(
        2 * source.consumption_rows,
        std::mem::size_of::<(u64, Vec<usize>)>() + 3 * std::mem::size_of::<usize>(),
    )?;
    let food_hash_values =
        charge_product(2 * source.consumption_rows, std::mem::size_of::<usize>())?;
    charge_sum([
        object_rows,
        root_object,
        array_slots,
        parsed_strings,
        charge_product(2, source.string_bytes)?,
        item_index,
        food_rows,
        food_hash_entries,
        food_hash_values,
        2 * std::mem::size_of::<usize>(),
    ])
}

pub(super) fn game_data_initializer_peak_bound(
    source: GameDataSourceBounds,
) -> Result<usize, MapError> {
    charge_sum([
        game_data_retained_owner_bound(source)?,
        GAME_DATA_READ_BUFFER_BYTES,
        GZIP_READ_BUFFER_BYTES,
        GZIP_INFLATE_STATE_BOUND_BYTES,
        source.json_bytes,
    ])
}
