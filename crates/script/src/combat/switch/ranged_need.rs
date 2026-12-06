//! The ranged need of a pending kit: the ammunition or thrown weapon that
//! the mandatory ranged capability requires, read from the frame's rows.

use super::*;

impl Combat {
    /// §4.4 (Codex F1): the mandatory ranged capability of the **pending** kit
    /// `kits.get(to)` (`to == Ranged`), from the weapon's `RangedWeaponFact`:
    /// a thrown weapon (`ranged::thrown`) needs its own quantity in the pack or
    /// worn, and nothing in slot 13 (the content reads the ammunition from the
    /// right hand, `pvp_rune_thrownaxe.rs2:77-79`); any other ranged weapon
    /// needs accepted ammunition (`ranged::accepts`): the kit's slot-13 row when
    /// it is held or worn and accepted, else the first worn (slot 13) or held
    /// row that is accepted. Reads the frame's rows only; never the old style's
    /// `RangedState` and never a removed request field. `None` when the need
    /// cannot be met from the held and worn rows.
    pub(in crate::combat) fn pending_ranged_need(
        &self,
        to: Style,
        frame: &Frame<'_>,
    ) -> Option<RangedNeed> {
        if to != Style::Ranged {
            return None;
        }
        let weapon_id = self.weapon_for(to, frame)?;
        let weapon = ranged::weapon(&self.tables, weapon_id)?;
        if ranged::thrown(weapon) {
            let quantity = frame
                .inventory
                .iter()
                .chain(frame.equipment)
                .filter(|row| row.def.id == weapon_id)
                .fold(0i32, |sum, row| sum.saturating_add(row.count));
            return (quantity >= 1 || self.in_flight(weapon_id))
                .then_some(RangedNeed::Thrown { weapon: weapon_id });
        }
        let literal = self
            .request
            .kits
            .get(to)
            .and_then(|kit| literal_wanted(kit, 13));
        let ammo = literal
            .filter(|id| {
                self.held_or_worn(frame, *id) && ranged::accepts(&self.tables, weapon, *id)
            })
            .or_else(|| self.accepted_quiver_row(frame, weapon))
            // Ammunition the machine itself is wearing whose pack and worn
            // updates have not both arrived: the fallback pick of an earlier
            // frame, still awaiting its echo (see `in_flight`).
            .or_else(|| self.in_flight_ammo(weapon))?;
        Some(RangedNeed::Quiver {
            weapon: weapon_id,
            ammo,
        })
    }

    /// The ammunition of a quiver wear row that still awaits its echo and that
    /// `weapon` accepts.
    fn in_flight_ammo(&self, weapon: &api::game_data::RangedWeaponFact) -> Option<i32> {
        self.pending
            .iter()
            .find(|pending| {
                pending.row.kind == RowKind::Wear
                    && pending.row.aux == 13
                    && ranged::accepts(&self.tables, weapon, pending.row.id)
            })
            .map(|pending| pending.row.id)
    }

    /// Whether `id` is in flight, or held or worn in the frame.
    fn held_or_worn(&self, frame: &Frame<'_>, id: i32) -> bool {
        self.in_flight(id)
            || frame
                .equipment
                .iter()
                .chain(frame.inventory)
                .any(|row| row.def.id == id && row.count > 0)
    }

    /// The first worn quiver row, or else the first held row, that `weapon`
    /// accepts.
    fn accepted_quiver_row(
        &self,
        frame: &Frame<'_>,
        weapon: &api::game_data::RangedWeaponFact,
    ) -> Option<i32> {
        frame
            .equipment
            .iter()
            .filter(|row| row.slot == 13)
            .chain(frame.inventory)
            .find(|row| row.count > 0 && ranged::accepts(&self.tables, weapon, row.def.id))
            .map(|row| row.def.id)
    }
}
