//! Duel arena geometry, constants and the observed state of a duel pair.

/// Arena bounds decoded from pristine revision 289 fight-zone rows in
/// `content/scripts/minigames/game_duelarena/configs/duelarena.dbrow:1-11`.
/// The single-level bounds are the selected duel-arena pens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DuelArea {
    pub(super) min_x: i32,
    pub(super) max_x: i32,
    pub(super) min_z: i32,
    pub(super) max_z: i32,
}

impl DuelArea {
    pub(super) fn contains(self, tile: api::snapshot::WorldTile) -> bool {
        tile.level == 0
            && (self.min_x..=self.max_x).contains(&tile.x)
            && (self.min_z..=self.max_z).contains(&tile.z)
    }

    fn midpoint_z(self) -> i32 {
        (self.min_z + self.max_z) / 2
    }

    /// Arena placements put Trapdoor 3203 on the pen edge at its midpoint;
    /// the approach is the one-tile inward neighbor (`content/maps/m52_50.jm2:9918-12060`,
    /// `content/scripts/minigames/game_duelarena/configs/duelarena.dbrow:1-11`).
    pub(super) fn inner_approach(
        self,
        west: bool,
    ) -> (api::snapshot::WorldTile, api::snapshot::WorldTile) {
        let trapdoor_x = if west { self.min_x } else { self.max_x };
        let approach_x = if west { self.min_x + 1 } else { self.max_x - 1 };
        (
            api::snapshot::WorldTile {
                x: trapdoor_x,
                z: self.midpoint_z(),
                level: 0,
            },
            api::snapshot::WorldTile {
                x: approach_x,
                z: self.midpoint_z(),
                level: 0,
            },
        )
    }
}

const DUEL_ARENA_PENS: [DuelArea; 6] = [
    DuelArea {
        min_x: 3333,
        max_x: 3357,
        min_z: 3206,
        max_z: 3220,
    },
    DuelArea {
        min_x: 3333,
        max_x: 3357,
        min_z: 3225,
        max_z: 3239,
    },
    DuelArea {
        min_x: 3333,
        max_x: 3357,
        min_z: 3244,
        max_z: 3258,
    },
    DuelArea {
        min_x: 3364,
        max_x: 3388,
        min_z: 3206,
        max_z: 3220,
    },
    DuelArea {
        min_x: 3364,
        max_x: 3388,
        min_z: 3225,
        max_z: 3239,
    },
    DuelArea {
        min_x: 3364,
        max_x: 3388,
        min_z: 3244,
        max_z: 3258,
    },
];

/// Reset square from `content/scripts/minigames/game_duelarena/scripts/duel_arena_finish.rs2:75`.
const DUEL_ARENA_LOBBY: DuelArea = DuelArea {
    min_x: 3355,
    max_x: 3379,
    min_z: 3267,
    max_z: 3279,
};

pub(super) const DUEL_TRAPDOOR_ID: i32 = 3203; // `content/pack/loc.pack:3204` names `arena_trapdoor`.

pub(super) const DUEL_FORFEIT_PROMPT: &str = "Do you wish to forfeit?"; // `content/scripts/minigames/game_duelarena/scripts/duel_forfeit.rs2:11`.

pub(super) const DUEL_NO_FORFEIT_MESSAGE: &str = "This duel cannot be forfeited."; // `content/scripts/minigames/game_duelarena/scripts/duel_arena_settings.rs2:176-184`.

pub(super) const DUEL_NATURAL_WINNER_TEXT: &str = "You are victorious!"; // `content/scripts/minigames/game_duelarena/scripts/duel_arena_finish.rs2:30`.

pub(super) const DUEL_FORFEIT_WINNER_TEXT: &str = "You are victorious! Your opponent resigned!"; // `content/scripts/minigames/game_duelarena/scripts/duel_arena_finish.rs2:38`.

/// Largest configured pen: 25 × 15 cells (`content/scripts/minigames/game_duelarena/configs/duelarena.dbrow:1-11`).
pub(super) const MAX_DUEL_PEN_CELLS: usize = 375;

fn duel_arena_pen(tile: api::snapshot::WorldTile) -> Option<DuelArea> {
    DUEL_ARENA_PENS
        .iter()
        .copied()
        .find(|pen| pen.contains(tile))
}

pub(super) fn cell_duel_teardown_enabled(
    scenario: &str,
    pair_core_requested: bool,
    mode: &frontend_core::live::LiveCoreMode,
) -> bool {
    pair_core_requested
        && scenario == "duel_arena"
        && mode.eq(&frontend_core::live::LiveCoreMode::Pair)
}

pub(super) fn all_live_accounts_disconnected(mut connected: impl Iterator<Item = bool>) -> bool {
    connected.all(|is_connected| !is_connected)
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct DuelAccountObservation {
    pub(super) connected: bool,
    pub(super) loaded: bool,
    pub(super) tile: Option<api::snapshot::WorldTile>,
    pub(super) tick: Option<u32>,
    pub(super) forfeit_outcome: bool,
    pub(super) natural_outcome: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct DuelPairObservation {
    pub(super) primary: DuelAccountObservation,
    pub(super) peer: DuelAccountObservation,
}

impl DuelPairObservation {
    pub(super) fn connected_slots_known(self) -> bool {
        (!self.primary.connected || (self.primary.loaded && self.primary.tile.is_some()))
            && (!self.peer.connected || (self.peer.loaded && self.peer.tile.is_some()))
    }

    pub(super) fn both_connected(self) -> bool {
        self.primary.connected && self.peer.connected
    }

    pub(super) fn common_pen(self) -> Option<DuelArea> {
        if !self.both_connected() || !self.primary.loaded || !self.peer.loaded {
            return None;
        }
        let primary = duel_arena_pen(self.primary.tile?);
        (primary == duel_arena_pen(self.peer.tile?))
            .then_some(primary)
            .flatten()
    }

    pub(super) fn candidate_pen(self) -> Option<DuelArea> {
        self.primary
            .connected
            .then_some(self.primary.tile)
            .flatten()
            .filter(|_| self.primary.loaded)
            .and_then(duel_arena_pen)
            .or_else(|| {
                self.peer
                    .connected
                    .then_some(self.peer.tile)
                    .flatten()
                    .filter(|_| self.peer.loaded)
                    .and_then(duel_arena_pen)
            })
    }

    pub(super) fn initially_outside_pens(self) -> bool {
        self.connected_slots_known()
            && (!self.primary.connected
                || duel_arena_pen(self.primary.tile.expect("known connected tile")).is_none())
            && (!self.peer.connected
                || duel_arena_pen(self.peer.tile.expect("known connected tile")).is_none())
    }

    pub(super) fn both_in_lobby(self) -> bool {
        self.primary.loaded
            && self.peer.loaded
            && self
                .primary
                .tile
                .is_some_and(|tile| DUEL_ARENA_LOBBY.contains(tile))
            && self
                .peer
                .tile
                .is_some_and(|tile| DUEL_ARENA_LOBBY.contains(tile))
    }

    pub(super) fn any_connected_in_pen(self) -> bool {
        (self.primary.connected
            && self.primary.loaded
            && self
                .primary
                .tile
                .is_some_and(|tile| duel_arena_pen(tile).is_some()))
            || (self.peer.connected
                && self.peer.loaded
                && self
                    .peer
                    .tile
                    .is_some_and(|tile| duel_arena_pen(tile).is_some()))
    }

    pub(super) fn diagnostic(self) -> String {
        format!(
            "primary_tile={:?} primary_tick={:?} peer_tile={:?} peer_tick={:?}",
            self.primary.tile, self.primary.tick, self.peer.tile, self.peer.tick
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DuelLoc {
    pub(super) tile: api::snapshot::WorldTile,
    pub(super) layer: api::snapshot::LocLayer,
}

impl DuelLoc {
    pub(super) fn matches(self, loc: &api::snapshot::LocView) -> bool {
        loc.id == DUEL_TRAPDOOR_ID
            && loc.layer == self.layer
            && loc.tile == self.tile
            && loc
                .name
                .as_deref()
                .is_some_and(|name| name.eq_ignore_ascii_case("Trapdoor"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DuelAction {
    Walk(api::snapshot::WorldTile),
    Forfeit(DuelLoc),
    ConfirmYes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DuelLogoutPhase {
    AwaitStablePair,
    NeedApproach,
    Approaching,
    AwaitPrompt,
    AwaitReturns,
}

impl DuelLogoutPhase {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::AwaitStablePair => "stable-pair",
            Self::NeedApproach => "approach",
            Self::Approaching => "approaching",
            Self::AwaitPrompt => "forfeit-prompt",
            Self::AwaitReturns => "lobby-returns",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DuelOutcome {
    Forfeit,
    NaturalFinish,
}

impl DuelOutcome {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Forfeit => "forfeit",
            Self::NaturalFinish => "natural-finish",
        }
    }
}
