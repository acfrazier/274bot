//! The snapshot proof predicates a File run's terminal proof may name.

use api::snapshot::WorldTile;

#[derive(Debug)]
pub enum SnapshotProof {
    ItemIdAny {
        ids: Vec<i32>,
        count: i32,
    },
    BankItemIdAny {
        ids: Vec<i32>,
        count: i32,
    },
    QuestDone {
        name: String,
    },
    NpcIdsAbsentNear {
        ids: Vec<usize>,
        radius: i32,
    },
    GroundItemIdsAbsentNear {
        ids: Vec<i32>,
        x: i32,
        z: i32,
        level: i32,
        radius: i32,
    },
    Npc {
        type_id: usize,
        near: Option<WorldTile>,
        radius: Option<i32>,
        index: Option<usize>,
        form: Option<usize>,
        options: Vec<String>,
        no_option: Option<String>,
        sequence: Option<i32>,
        frame: Option<i32>,
        present: bool,
    },
    Loc {
        at: WorldTile,
        name: Option<String>,
        form: Option<i32>,
        options: Vec<String>,
        first_option: Option<String>,
        no_option: Option<String>,
    },
    NpcNameNear {
        name: String,
        x: i32,
        z: i32,
        level: i32,
        radius: i32,
    },
    NpcNameTargetingLocal {
        name: String,
    },
    LocalTargetingNpcName {
        name: String,
    },
    NpcNameUnengagedInSight {
        name: String,
        radius: i32,
    },
    LocActionNear {
        id: i32,
        x: i32,
        z: i32,
        level: i32,
        radius: i32,
        action: String,
        present: bool,
    },
    VisitedWithin {
        min_x: i32,
        max_x: i32,
        min_z: i32,
        max_z: i32,
        level: i32,
    },
    Chat {
        needle: String,
    },
    FreshTutorial {
        since: u64,
    },
    FreshChat {
        needle: String,
        since: u64,
    },
    FreshChatSincePreviousStep {
        needle: String,
        since: u64,
    },
    FreshQuestCompletion {
        chat_needle: String,
        main_root_component_id: i32,
        component_id: i32,
        text: String,
        since: u64,
    },
    StatXpGain {
        id: i32,
        min: i32,
        since: u64,
    },
    FreshStatXpGain {
        id: i32,
        min: i32,
        since: u64,
    },
    XpDelta {
        id: i32,
        min: i32,
        since: u64,
    },
    ProductDelta {
        id: i32,
        count: i32,
        since: u64,
    },
    InputConsumed {
        id: i32,
        count: i32,
        since: u64,
    },
    ClueReplaced {
        seeded: i32,
        since: u64,
    },
}
