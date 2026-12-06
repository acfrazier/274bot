//! Bank choice: which access route the banking opening takes next.

use super::access::{default_access, AccessOpen};
use super::banking::{AccessSpec, BankingOpen, BankingPhase, WorldTarget, WorldWalk};
use super::booth::{BoothMode, BoothOpen};
use super::log::LogCall;
use super::nearby::{nearest_eligible_bank, within_radius};
use super::scene::{nearest_scene_booth_distance, SceneBooth};
use super::selector::SelectorCore;
use super::timing::{bank_state, current_tile, TimeBound};
use super::*;
use crate::bank::compat::BANK_READY_MS;
use crate::bank::request::BankSeatDestination;
use api::snapshot::{QuestStatusView, StatView};

impl BankingOpen {
    pub(super) fn choose(
        &mut self,
        cx: &mut ActionContext<'_>,
        facts: &Arc<NamedBankFacts>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Poll<Result<(), ActionError>> {
        let (open, loaded, _) = bank_state(cx);
        if open {
            if loaded {
                self.phase = BankingPhase::Done(true);
                return Poll::Ready(Ok(()));
            }
            self.phase = BankingPhase::Ready(TimeBound::new(cx, BANK_READY_MS));
            return Poll::Pending;
        }
        let here = current_tile(cx);
        let scene_booth = nearest_scene_booth_distance(cx, &self.booth_name, &self.booth_op);
        let nearest =
            here.and_then(|here| nearest_eligible_bank(facts, self.preferences, cx, here));
        match self.route(here, nearest, scene_booth) {
            Route::Booth => self.choose_booth_within_radius(log, log_enabled),
            Route::Local(bank) => self.choose_local_bank(bank, log, log_enabled),
            Route::Stand(stand) => self.choose_stand(stand, facts, cx, log_enabled),
            Route::Visible(booth) => self.choose_visible_booth(booth, log, log_enabled),
            Route::Destination(destination) => {
                self.choose_destination(destination, facts, log, log_enabled)
            }
            Route::Selector(from) => self.choose_selector(from, facts, cx),
            Route::Default => {
                self.phase = BankingPhase::Access(self.default_access());
                Poll::Ready(Ok(()))
            }
        }
    }

    /// The first route whose condition holds, tried in the order the opening
    /// has always used. Taking the wire destination consumes it.
    fn route(
        &mut self,
        here: Option<WorldTile>,
        nearest: Option<NamedBank>,
        scene_booth: Option<SceneBooth>,
    ) -> Route {
        self.nearby_route(here, nearest, scene_booth)
            .or_else(|| self.fallback_route(here, scene_booth))
            .unwrap_or(Route::Default)
    }

    /// The routes for a booth or bank close enough to walk past the caller's stand.
    fn nearby_route(
        &self,
        here: Option<WorldTile>,
        nearest: Option<NamedBank>,
        scene_booth: Option<SceneBooth>,
    ) -> Option<Route> {
        if self.prefer_nearby
            && scene_booth.is_some_and(|booth| f64::from(booth.distance) <= self.nearby_radius)
        {
            return Some(Route::Booth);
        }
        nearest
            .filter(|bank| self.local_bank_in_reach(here, bank.tile))
            .map(Route::Local)
    }

    /// The routes that remain once no nearby booth or bank applies.
    fn fallback_route(
        &mut self,
        here: Option<WorldTile>,
        scene_booth: Option<SceneBooth>,
    ) -> Option<Route> {
        if let Some(stand) = self.stand {
            Some(Route::Stand(stand))
        } else if let Some(booth) = scene_booth {
            Some(Route::Visible(booth))
        } else if let Some(destination) = self.destination.take() {
            Some(Route::Destination(destination))
        } else {
            here.map(Route::Selector)
        }
    }

    /// A ranked bank is local when it is within the nearby radius and the
    /// player is not already within that radius of the caller's stand.
    fn local_bank_in_reach(&self, here: Option<WorldTile>, bank: WorldTile) -> bool {
        let Some(here) = here else {
            return false;
        };
        self.prefer_nearby
            && within_radius(here, bank, self.nearby_radius)
            && !self.stand_within(here)
    }

    fn stand_within(&self, here: WorldTile) -> bool {
        self.stand
            .is_some_and(|stand| within_radius(here, stand, self.nearby_radius))
    }

    fn choose_booth_within_radius(
        &mut self,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Poll<Result<(), ActionError>> {
        self.phase = BankingPhase::Access(self.default_access());
        log_choice(log, log_enabled, || {
            format!(
                "bank: booth within {} — opening here (skip long walk)",
                self.nearby_radius
            )
        })
    }

    fn choose_local_bank(
        &mut self,
        bank: NamedBank,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Poll<Result<(), ActionError>> {
        self.walk_to(
            Some(bank.tile),
            bank.tile,
            4,
            WorldTarget::Access(Some(AccessSpec::from_bank(bank))),
            None,
        );
        log_choice(log, log_enabled, || {
            format!(
                "bank: local {} bank — using it instead of distant preset",
                bank.name
            )
        })
    }

    fn choose_stand(
        &mut self,
        stand: WorldTile,
        facts: &Arc<NamedBankFacts>,
        cx: &ActionContext<'_>,
        log_enabled: bool,
    ) -> Poll<Result<(), ActionError>> {
        // Caller obstacles (`door`, `gate`) need no separate opener: the
        // native walk opens every door edge on its packed route
        // (`nav-executor/src/traveller.rs:974-1216`).
        let known = nearest_eligible_bank(facts, self.preferences, cx, stand)
            .filter(|bank| within_radius(stand, bank.tile, self.nearby_radius));
        let access = known.map(AccessSpec::from_bank);
        let access_kind = access_kind(access.as_ref());
        let target = if access_kind.is_some() {
            WorldTarget::Access(access)
        } else {
            WorldTarget::Preset(stand)
        };
        self.walk_to(known.map(|bank| bank.tile), stand, 2, target, None);
        if let (Some(access_kind), Some(bank)) = (access_kind, known) {
            if log_enabled {
                self.access_log_after_walk = Some((bank.name, access_kind));
            }
        }
        Poll::Ready(Ok(()))
    }

    fn choose_visible_booth(
        &mut self,
        scene_booth: SceneBooth,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Poll<Result<(), ActionError>> {
        self.phase = BankingPhase::Access(self.default_access());
        log_choice(log, log_enabled, || {
            format!(
                "bank: opening visible '{}' at ({}, {}, {})",
                self.booth_name, scene_booth.tile.x, scene_booth.tile.z, scene_booth.tile.level
            )
        })
    }

    fn choose_destination(
        &mut self,
        destination: BankSeatDestination,
        facts: &Arc<NamedBankFacts>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Poll<Result<(), ActionError>> {
        let tile = destination.tile;
        // The wire drops the upstream label, so log only a unique catalog match.
        let destination_name = if log_enabled {
            unique_bank_name_at(facts, tile)
        } else {
            None
        };
        self.walk_to(
            None,
            tile,
            4,
            WorldTarget::Access(Some(AccessSpec::from_wire(&destination))),
            None,
        );
        match destination_name {
            Some(destination_name) => {
                log.queue(
                    format!(
                        "no booth in scene — web-walking to the {destination_name} bank at ({}, {}, {})",
                        tile.x, tile.z, tile.level
                    ),
                    true,
                );
                Poll::Pending
            }
            None => Poll::Ready(Ok(())),
        }
    }

    fn choose_selector(
        &mut self,
        from: WorldTile,
        facts: &Arc<NamedBankFacts>,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<(), ActionError>> {
        match SelectorCore::begin(
            Arc::clone(facts),
            self.preferences,
            Some(from),
            Some(true),
            false,
            cx,
        ) {
            Ok(Some(select)) => self.phase = BankingPhase::Select(select),
            Ok(None) => self.phase = BankingPhase::Access(self.default_access()),
            Err(error) => return Poll::Ready(Err(error)),
        }
        Poll::Ready(Ok(()))
    }

    pub(super) fn default_access(&self) -> AccessOpen {
        AccessOpen::new(
            None,
            None,
            None,
            default_access(&self.booth_name, &self.booth_op),
        )
    }

    pub(super) fn queue_access_log_after_walk(
        &mut self,
        log: &mut LogCall,
        walk_arrived: bool,
    ) -> bool {
        let Some((bank_name, access_kind)) = self.access_log_after_walk.take() else {
            return false;
        };
        if walk_arrived || self.log_access_on_walk_failure {
            log.queue(format!("bank: {bank_name} uses {access_kind} access"), true);
            true
        } else {
            false
        }
    }

    pub(super) fn walk_to(
        &mut self,
        bank_tile: Option<WorldTile>,
        target: WorldTile,
        radius: i32,
        next: WorldTarget,
        assessment: Option<Arc<crate::combat::risk::RouteAssessment>>,
    ) {
        self.phase = BankingPhase::Walk(WorldWalk {
            follow: None,
            target,
            radius,
            bank_tile,
            assessment,
            alternative_selected: false,
            next,
        });
    }

    pub(super) fn alternate_bank(
        &self,
        cx: &ActionContext<'_>,
        facts: &Arc<NamedBankFacts>,
        failed: &WorldWalk,
    ) -> Option<NamedBank> {
        let from = current_tile(cx)?;
        let snapshot = cx.snapshot();
        let stats = snapshot.stats().map_or(&[][..], |rows| rows.value);
        let quests = snapshot.quest_statuses().map_or(&[][..], |rows| rows.value);
        let selector = BankSelector::new(Arc::clone(facts), self.preferences);
        select_nearest_eligible_bank(facts, from, |bank| {
            alternative_bank(bank, failed, &selector, stats, quests)
        })
    }

    pub(super) fn open_target(&mut self, target: WorldTarget) {
        self.phase = match target {
            WorldTarget::Access(access) => {
                let (npc, object) = access
                    .map(|access| (access.npc, access.object))
                    .unwrap_or((None, None));
                BankingPhase::Access(AccessOpen::new(
                    npc,
                    object,
                    None,
                    default_access(&self.booth_name, &self.booth_op),
                ))
            }
            WorldTarget::Preset(stand) => BankingPhase::Booth(BoothOpen::new(
                BoothMode::Booth,
                Some(stand),
                Some(default_access(&self.booth_name, &self.booth_op)),
            )),
        };
    }
}

/// Where the banking opening goes next, decided once per choice.
enum Route {
    Booth,
    Local(NamedBank),
    Stand(WorldTile),
    Visible(SceneBooth),
    Destination(BankSeatDestination),
    Selector(WorldTile),
    Default,
}

/// The log line that a choice writes when logging is on; the poll stays
/// pending while the line is queued.
fn log_choice(
    log: &mut LogCall,
    log_enabled: bool,
    line: impl FnOnce() -> String,
) -> Poll<Result<(), ActionError>> {
    if !log_enabled {
        return Poll::Ready(Ok(()));
    }
    log.queue(line(), true);
    Poll::Pending
}

/// Which access kind a walk to the known bank will log, when any.
fn access_kind(access: Option<&AccessSpec>) -> Option<&'static str> {
    match access {
        Some(access) if access.npc.is_some() => Some("npc"),
        Some(access) if access.object.is_some() => Some("object"),
        _ => None,
    }
}

fn unique_bank_name_at(facts: &NamedBankFacts, tile: WorldTile) -> Option<&'static str> {
    let mut matching = facts
        .banks()
        .iter()
        .filter(|bank| bank_anchor(bank) == tile);
    match (matching.next(), matching.next()) {
        (Some(bank), None) => Some(bank.name),
        _ => None,
    }
}

fn bank_anchor(bank: &NamedBank) -> WorldTile {
    bank.definition
        .map_or(bank.tile, |definition| definition.tile)
}

fn alternative_bank(
    bank: &NamedBank,
    failed: &WorldWalk,
    selector: &BankSelector,
    stats: &[StatView],
    quests: &[QuestStatusView],
) -> bool {
    Some(bank.tile) != failed.bank_tile
        && bank.tile != failed.target
        && bank
            .definition
            .is_none_or(|definition| definition.tile != failed.target)
        && selector.eligible(bank, stats, quests)
}
