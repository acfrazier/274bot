use super::*;

/// Packed Duel Arena modal roots, offer containers, rule toggle and controls.
///
/// `rule_buttons` holds the 14 rule-toggle components from
/// `minigames/game_duelarena/scripts/duel_arena_settings.rs2:1-85`, indexed by
/// the `duelarena.constant:1-14` bit values (`NoForfeit = 0` .. `NoSpecs = 13`).
#[derive(Debug, Deserialize, Clone, Copy)]
pub struct DuelControls {
    pub select_modal: i32,
    pub confirm_modal: i32,
    pub win_modal: i32,
    pub select_accept: i32,
    pub confirm_accept: i32,
    pub select_partner: i32,
    pub select_status: i32,
    pub confirm_status: i32,
    pub select_mine: i32,
    pub select_theirs: i32,
    pub confirm_mine: i32,
    pub confirm_theirs: i32,
    pub obstacles: i32,
    pub options_varp: i32,
    /// Rule-toggle component per duel-option bit; 0 when the generated data predates it.
    #[serde(default)]
    pub rule_buttons: [i32; 14],
}

impl DuelControls {
    pub fn available(&self) -> bool {
        self.select_modal >= 0
            && self.confirm_modal >= 0
            && self.win_modal >= 0
            && self.select_accept >= 0
            && self.confirm_accept >= 0
            && self.select_partner >= 0
            && self.select_status >= 0
            && self.confirm_status >= 0
            && self.select_mine >= 0
            && self.select_theirs >= 0
            && self.confirm_mine >= 0
            && self.confirm_theirs >= 0
            && self.obstacles >= 0
            && self.options_varp >= 0
    }

    /// Rule-toggle component for duel-option bit `bit` (0–13), or `None` when absent.
    pub fn rule_button(self, bit: u8) -> Option<i32> {
        self.rule_buttons
            .get(usize::from(bit))
            .copied()
            .filter(|id| *id > 0)
    }
}

/// One inclusive duel-area rectangle on level 0.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct DuelAreaRect {
    /// Minimum x (west edge).
    pub x1: i32,
    /// Minimum z (south edge).
    pub z1: i32,
    /// Maximum x (east edge).
    pub x2: i32,
    /// Maximum z (north edge).
    pub z2: i32,
}

/// One duel pen: a fight or obstacle arena rectangle.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct DuelPenFact {
    /// Minimum x (west edge).
    pub x1: i32,
    /// Minimum z (south edge).
    pub z1: i32,
    /// Maximum x (east edge).
    pub x2: i32,
    /// Maximum z (north edge).
    pub z2: i32,
    /// True for the three `duel_arena_obstacle_fight_zones` pens.
    pub obstacles: bool,
}

/// Duel zone rectangles from `minigames/game_duelarena/configs/duelarena.dbrow:1-15`,
/// plus the lobby telejump target in `duel_arena_finish.rs2:75`.
#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct DuelZoneFacts {
    /// Six pens in dbrow order (fights first, then obstacles).
    pub pens: Vec<DuelPenFact>,
    /// Challenge area (not a pen).
    pub challenge: DuelAreaRect,
    /// Lobby area (post-fight telejump target).
    pub lobby: DuelAreaRect,
}
