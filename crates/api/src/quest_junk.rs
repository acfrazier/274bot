//! The bank quest-junk table of the rs2b0t script API (`api/bank/bankQuestJunk.ts:15-`): quest items that stay in a
//! bank after their quest, in the upstream table's order. Generated from the rs2b0t source into
//! `gather-catalog.json` by `tools/game-data/generate-gather-catalogs.ts` (an AST read; nothing is evaluated) and
//! compiled by this crate's build script. The table is an immutable process-wide static; the bank family's
//! `findQuestJunk` reads it.

use crate::selected::FactError;

/// One quest-junk row (`QuestJunkEntry`, `bankQuestJunk.ts:3-7`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuestJunkEntry {
    /// Obj id.
    pub id: i32,
    /// Item name.
    pub name: &'static str,
    /// The quest the item belongs to.
    pub quest: &'static str,
}

#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
mod generated {
    use super::*;
    include!(concat!(env!("OUT_DIR"), "/quest_junk.rs"));
}

/// Every quest-junk row in the upstream table's order.
pub fn quest_junk() -> Result<&'static [QuestJunkEntry], FactError> {
    #[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
    {
        Ok(generated::QUEST_JUNK)
    }
    #[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
    {
        Err(crate::selected::local_game_data_unavailable())
    }
}
