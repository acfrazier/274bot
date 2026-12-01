//! Identify the first held trail step over the posted pack page: a casket pass
//! then a clue pass, both in posted order. Takes the family directly so a
//! missing family is not an empty page.
//! The V8 wrapper is the only production caller.

use crate::clue_facts::TRAILS_UNAVAILABLE;
use crate::game_data::{TrailFacts, TrailMembershipRow};

/// Nothing held. A named error, never `ok` null: an append-only page of
/// unrelated items is a normal state, not a missed row.
pub const NONE_HELD: &str = "none-held";

/// The two decoder roles in the order they win. A clue earlier in the pack
/// does not beat a later casket.
const ROLES: [&str; 2] = ["casket", "clue"];

/// The first held step: first held casket, else first held clue, else
/// `none-held`. `held` is the posted `(obj id, count)` page in posted order,
/// which is the only held order — the membership table is catalog order.
///
/// A pair is held only when `count > 0`, and only an `i32` id equal to a row
/// id holds: no name, noted, cert, or alias match. A held id that is not a
/// membership row is skipped, not `unknown-id`; the challenge answers stay
/// unread. Duplicate ids would resolve to the first row with that id and the
/// role of the pass.
pub fn identify_step<'a>(
    held: &[(i32, i32)],
    facts: Option<&'a TrailFacts>,
) -> Result<&'a TrailMembershipRow, &'static str> {
    let Some(facts) = facts else {
        return Err(TRAILS_UNAVAILABLE);
    };
    for role in ROLES {
        for (id, count) in held {
            if *count <= 0 {
                continue;
            }
            if let Some(row) = facts
                .rows
                .iter()
                .find(|row| row.id == *id && row.role == role)
            {
                return Ok(row);
            }
        }
    }
    Err(NONE_HELD)
}
