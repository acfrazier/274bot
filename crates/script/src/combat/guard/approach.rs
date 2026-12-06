//! The approach a followed route asks of upkeep: whether the walk is about to
//! cross a leg that needs a top-up, and which protection it pre-raises.
use super::super::risk::consts::{PACE_AHEAD, TOPUP_WINDOW};
use super::super::risk::{projected_legs, PathLeg, Style};
use super::GuardRoute;
use api::WorldTile;

#[derive(Default)]
pub(super) struct Approach {
    pub(super) top_up: bool,
    pub(super) protect: Option<Style>,
}

impl GuardRoute<'_> {
    pub(super) fn approach(self, here: WorldTile) -> Approach {
        let plan = &self.assessment.plan;
        if !plan.complete || plan.pack != Some(self.path.pack()) || plan.crossings.is_empty() {
            return Approach::default();
        }
        let Some((leg, index)) = self.nearest_leg(here) else {
            return Approach::default();
        };
        let mut approach = Approach::default();
        for crossing in &plan.crossings {
            let first = usize::from(crossing.first);
            if first > index + TOPUP_WINDOW as usize {
                break;
            }
            if usize::from(crossing.leg) == leg && index <= usize::from(crossing.last) {
                approach.top_up |= index < first;
                approach.protect = approach.protect.or(crossing.pre_raise);
            }
        }
        approach
    }

    /// The retained leg and the index within it that the player stands on: the
    /// nearest tile on the player's level within the drift bound. `None` when
    /// the nearest matches are ambiguous.
    fn nearest_leg(self, here: WorldTile) -> Option<(usize, usize)> {
        // The R289 walk can land up to four tiles from the retained leg.
        // A nearby match only guides upkeep; it does not authorize movement.
        const MAX_DRIFT: u32 = 4;
        let mut closest: Option<((u32, u32), usize, usize)> = None;
        let mut ambiguous = false;
        let mut start = 0;
        for (leg, row) in projected_legs(self.path).enumerate() {
            let tiles = match row {
                PathLeg::Walk(tiles) => tiles,
                PathLeg::Hold { attached, .. } => {
                    start += usize::from(!attached);
                    continue;
                }
            };
            for (local, tile) in tiles
                .iter()
                .enumerate()
                .filter(|(_, tile)| tile.level == here.level)
            {
                let dx = tile.x.abs_diff(here.x);
                let dz = tile.z.abs_diff(here.z);
                let distance = dx.max(dz);
                if distance > MAX_DRIFT {
                    continue;
                }
                let score = (distance, dx * dx + dz * dz);
                let index = start + local;
                if let Some((old_score, old_leg, old_index)) = closest {
                    if score >= old_score {
                        ambiguous |= score == old_score
                            && (distance == 0
                                || leg != old_leg
                                || index - old_index > usize::from(PACE_AHEAD));
                        continue;
                    }
                }
                closest = Some((score, leg, index));
                ambiguous = false;
            }
            start += tiles.len();
        }
        closest
            .filter(|_| !ambiguous)
            .map(|(_, leg, index)| (leg, index))
    }
}
